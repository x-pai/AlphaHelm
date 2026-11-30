//! C 端接入：WebSocket，Bearer 令牌鉴权。

use crate::auth::sha256;
use crate::ingest;
use crate::state::{AgentLive, AppState, QuoteLive};
use alphahelm_core::protocol::{AgentMsg, ServerMsg};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;

pub async fn handler(State(st): State<AppState>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|s| s.trim().to_string());
    let Some(token) = token else { return (StatusCode::UNAUTHORIZED, "缺少 C 端令牌").into_response() };
    let row: Option<(i64, String)> = sqlx::query_as("SELECT id, code FROM agent WHERE token_hash = $1")
        .bind(sha256(&token))
        .fetch_optional(&st.db)
        .await
        .ok()
        .flatten();
    let Some((agent_id, code)) = row else { return (StatusCode::UNAUTHORIZED, "C 端令牌无效").into_response() };
    ws.on_upgrade(move |socket| session(st, agent_id, code, socket))
}

async fn session(st: AppState, agent_id: i64, code: String, socket: WebSocket) {
    tracing::info!("C 端 {code} 已连接");
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<ServerMsg>(64);
    st.agent_tx.write().await.insert(agent_id, tx.clone());
    {
        let mut live = st.live.write().await;
        if let Some(a) = live.agents.get_mut(&agent_id) {
            a.connected = true;
            a.connected_at = Some(Utc::now());
            a.last_hb = Some(Utc::now());
        }
    }
    st.changed("agent");
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            let s = serde_json::to_string(&m).unwrap_or_default();
            if sink.send(Message::Text(s.into())).await.is_err() {
                break;
            }
        }
    });
    let _ = tx.send(ServerMsg::HelloAck { server_time: Utc::now().timestamp_millis(), report_ms: 3000, heartbeat_ms: 5000 }).await;

    while let Some(Ok(msg)) = stream.next().await {
        let Message::Text(t) = msg else {
            if matches!(msg, Message::Close(_)) {
                break;
            }
            continue;
        };
        match serde_json::from_str::<AgentMsg>(&t) {
            Ok(m) => {
                if let Err(e) = handle(&st, agent_id, m).await {
                    tracing::warn!("处理 {code} 的消息失败：{e:#}");
                }
            }
            Err(e) => tracing::warn!("{code} 发来无法解析的消息：{e}"),
        }
    }
    writer.abort();
    st.agent_tx.write().await.remove(&agent_id);
    if let Some(a) = st.live.write().await.agents.get_mut(&agent_id) {
        a.connected = false;
    }
    st.changed("agent");
    tracing::warn!("C 端 {code} 已断开");
}

fn mask(a: &str) -> String {
    let c: Vec<char> = a.chars().collect();
    if c.len() <= 6 { "****".into() } else { format!("{}****{}", c[..4].iter().collect::<String>(), c[c.len() - 2..].iter().collect::<String>()) }
}

async fn product_of(st: &AppState, agent_id: i64, account: &str) -> Option<i64> {
    let live = st.live.read().await;
    live.products.values().find(|p| p.fund_account == account && p.agent_id == Some(agent_id)).map(|p| p.id)
}

async fn handle(st: &AppState, agent_id: i64, m: AgentMsg) -> anyhow::Result<()> {
    let now = Utc::now();
    match m {
        AgentMsg::Hello { version, bridge_url, accounts, .. } => {
            let mut unknown = vec![];
            for a in &accounts {
                if product_of(st, agent_id, a).await.is_none() {
                    unknown.push(mask(a));
                }
            }
            sqlx::query("UPDATE agent SET version = $2, bridge_url = $3, last_heartbeat_at = now() WHERE id = $1")
                .bind(agent_id)
                .bind(&version)
                .bind(&bridge_url)
                .execute(&st.db)
                .await?;
            let mut live = st.live.write().await;
            if let Some(a) = live.agents.get_mut(&agent_id) {
                a.version = Some(version);
                a.bridge_url = Some(bridge_url);
                a.unknown_accounts = unknown;
            }
        }
        AgentMsg::Capability { items } => {
            for i in &items {
                sqlx::query(
                    "INSERT INTO agent_capability(agent_id, method, ok, required, error, checked_at) VALUES ($1,$2,$3,$4,$5,now())
                     ON CONFLICT (agent_id, method) DO UPDATE SET ok = EXCLUDED.ok, required = EXCLUDED.required, error = EXCLUDED.error, checked_at = now()",
                )
                .bind(agent_id)
                .bind(&i.method)
                .bind(i.ok)
                .bind(i.required)
                .bind(&i.error)
                .execute(&st.db)
                .await?;
            }
            if let Some(a) = st.live.write().await.agents.get_mut(&agent_id) {
                a.caps = items;
            }
        }
        AgentMsg::Heartbeat { bridge_ok, bridge_error, .. } => {
            {
                let mut live = st.live.write().await;
                if let Some(a) = live.agents.get_mut(&agent_id) {
                    a.last_hb = Some(now);
                    a.connected = true;
                    if !bridge_ok && a.bridge_ok {
                        a.bridge_down_since = Some(now);
                    }
                    if bridge_ok {
                        a.bridge_down_since = None;
                    }
                    a.bridge_ok = bridge_ok;
                    a.bridge_error = bridge_error.clone();
                }
            }
            sqlx::query("UPDATE agent SET last_heartbeat_at = now(), bridge_ok = $2, bridge_error = $3 WHERE id = $1")
                .bind(agent_id)
                .bind(bridge_ok)
                .bind(&bridge_error)
                .execute(&st.db)
                .await?;
        }
        AgentMsg::AccountStatus { account, handle, ok, error } => {
            let Some(pid) = product_of(st, agent_id, &account).await else { return Ok(()) };
            {
                let mut live = st.live.write().await;
                let a = live.accounts.entry(pid).or_default();
                a.ok = ok;
                a.handle = handle;
                a.error = error.clone();
            }
            sqlx::query(
                "INSERT INTO account_state(product_id, handle, ok, error, updated_at) VALUES ($1,$2,$3,$4,now())
                 ON CONFLICT (product_id) DO UPDATE SET handle = $2, ok = $3, error = $4, updated_at = now()",
            )
            .bind(pid)
            .bind(handle)
            .bind(ok)
            .bind(&error)
            .execute(&st.db)
            .await?;
            st.changed("account");
        }
        AgentMsg::Report { account, asset, positions, orders, .. } => {
            let Some(pid) = product_of(st, agent_id, &account).await else { return Ok(()) };
            ingest::report(st, agent_id, pid, asset, positions, orders).await?;
        }
        AgentMsg::Quotes { quotes } => {
            let mut live = st.live.write().await;
            for q in quotes {
                live.quotes.insert(q.code, QuoteLive { price: q.price, prev_close: q.prev_close, at: now, source: "通达信" });
            }
        }
        AgentMsg::OrderAck { cmd_id, ok, value, wtbh, msg } => {
            crate::trade::on_ack(st, &cmd_id, ok, value, wtbh, &msg).await?;
        }
        AgentMsg::SecInfo { items } => {
            crate::ingest::sec_info(st, &items).await?;
        }
    }
    Ok(())
}

/// 第一次见到的 C 端（数据库里有，但还没连过）也要出现在状态里。
pub fn blank(id: i64, code: String, name: String) -> AgentLive {
    AgentLive {
        id,
        code,
        name,
        connected: false,
        connected_at: None,
        last_hb: None,
        bridge_ok: true,
        bridge_down_since: None,
        bridge_error: None,
        bridge_url: None,
        version: None,
        caps: vec![],
        unknown_accounts: vec![],
    }
}
