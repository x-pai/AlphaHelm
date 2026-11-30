//! C 端主循环：连接服务端（断线自动重连）、启动自检、心跳、定时上报。

use crate::bridge::Bridge;
use alphahelm_core::protocol::{AgentMsg, CapabilityItem, Quote, ServerMsg, PROTOCOL_VERSION};
use alphahelm_core::tdx::{self, TdxError};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// C 端编号，如 TRD-01
    pub agent: String,
    /// 服务端 WebSocket 地址，如 ws://127.0.0.1:8080/agent/ws
    pub server: String,
    /// 通达信接口桥地址，如 http://127.0.0.1:17710/
    pub bridge: String,
    /// 这台交易机上登录的资金账号
    pub accounts: Vec<String>,
    /// 调用 stock_account 时用的账号（键为资金账号）。不写时就用资金账号本身。
    /// 实测：接口桥传空字符串返回当前登录的默认账户，可写成 "资金账号" = ""。
    #[serde(default)]
    pub login: std::collections::HashMap<String, String>,
    #[serde(default = "d_report")]
    pub report_ms: u64,
    #[serde(default = "d_heartbeat")]
    pub heartbeat_ms: u64,
    #[serde(default = "d_timeout")]
    pub bridge_timeout_ms: u64,
}
fn d_report() -> u64 { 3000 }
fn d_heartbeat() -> u64 { 5000 }
fn d_timeout() -> u64 { 5000 }

impl Config {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("读取配置 {path} 失败：{e}"))?;
        let c: Config = toml::from_str(&s)?;
        anyhow::ensure!(!c.accounts.is_empty(), "配置里没有资金账号");
        Ok(c)
    }

    pub fn login_of<'a>(&'a self, account: &'a str) -> &'a str {
        self.login.get(account).map_or(account, |s| s.as_str())
    }
}

/// 日志里只显示资金账号的前 4 位和后 2 位。
pub fn mask(account: &str) -> String {
    let n = account.chars().count();
    if n <= 6 {
        return "****".into();
    }
    let head: String = account.chars().take(4).collect();
    let tail: String = account.chars().skip(n - 2).collect();
    format!("{head}****{tail}")
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub async fn run(cfg: Config, token: String) -> anyhow::Result<()> {
    let bridge = Bridge::new(&cfg.bridge, Duration::from_millis(cfg.bridge_timeout_ms))?;
    let mut backoff = 1u64;
    loop {
        match session(&cfg, &token, &bridge).await {
            Ok(()) => tracing::warn!("服务端连接结束，准备重连"),
            Err(e) => tracing::warn!("服务端连接失败：{e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

struct State {
    handles: HashMap<String, Option<i64>>,
    account_ok: HashMap<String, (bool, Option<String>)>,
    bridge_ok: bool,
    bridge_error: Option<String>,
    /// 本轮上报里出现的证券
    held: std::collections::BTreeSet<String>,
    /// 已上报过资料的证券和时间
    sec_sent: std::collections::BTreeSet<String>,
    sec_at: Option<std::time::Instant>,
    /// 接口桥不支持证券资料方法时不再重试
    sec_unsupported: bool,
}

async fn session(cfg: &Config, token: &str, bridge: &Bridge) -> anyhow::Result<()> {
    // 指令签名的密钥：令牌的 SHA-256（服务端只存这个哈希）
    let key = alphahelm_core::protocol::token_hash(token);
    let mut req = cfg.server.as_str().into_client_request()?;
    req.headers_mut().insert("Authorization", format!("Bearer {token}").parse()?);
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    tracing::info!("已连接服务端 {}", cfg.server);
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = mpsc::channel::<AgentMsg>(256);
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            let s = serde_json::to_string(&m).expect("消息可序列化");
            if sink.send(Message::Text(s.into())).await.is_err() {
                break;
            }
        }
    });

    tx.send(AgentMsg::Hello {
        agent: cfg.agent.clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: PROTOCOL_VERSION,
        bridge_url: cfg.bridge.clone(),
        accounts: cfg.accounts.clone(),
    })
    .await?;

    let mut st = State { handles: HashMap::new(), account_ok: HashMap::new(), bridge_ok: true, bridge_error: None, held: Default::default(), sec_sent: Default::default(), sec_at: None, sec_unsupported: false };
    let caps = self_check(cfg, bridge, &mut st).await;
    tx.send(AgentMsg::Capability { items: caps }).await?;

    let mut hb = tokio::time::interval(Duration::from_millis(cfg.heartbeat_ms));
    let mut rp = tokio::time::interval(Duration::from_millis(cfg.report_ms));
    let result: anyhow::Result<()> = loop {
        tokio::select! {
            _ = hb.tick() => {
                if !st.bridge_ok {
                    probe(cfg, bridge, &mut st).await;
                    if st.bridge_ok {
                        // 接口桥恢复：重新自检，否则失联期间的自检失败会一直留着
                        let caps = self_check(cfg, bridge, &mut st).await;
                        if tx.send(AgentMsg::Capability { items: caps }).await.is_err() {
                            break Ok(());
                        }
                    }
                }
                if tx.send(AgentMsg::Heartbeat { ts: now_ms(), bridge_ok: st.bridge_ok, bridge_error: st.bridge_error.clone() }).await.is_err() {
                    break Ok(());
                }
            }
            _ = rp.tick() => {
                if st.bridge_ok { report_all(cfg, bridge, &mut st, &tx).await; }
            }
            msg = stream.next() => {
                match msg {
                    Some(Ok(Message::Text(t))) => match serde_json::from_str::<ServerMsg>(&t) {
                        Ok(ServerMsg::Resync) => { if st.bridge_ok { report_all(cfg, bridge, &mut st, &tx).await; } }
                        Ok(ServerMsg::QuoteReq { codes }) => {
                            let quotes = quotes(bridge, &codes).await;
                            let _ = tx.send(AgentMsg::Quotes { quotes }).await;
                        }
                        Ok(ServerMsg::Order { cmd, sig }) => {
                            let ack = place(cfg, bridge, &mut st, &key, cmd, &sig).await;
                            let _ = tx.send(ack).await;
                        }
                        Ok(ServerMsg::Cancel { cmd, sig }) => {
                            let ack = cancel(cfg, bridge, &mut st, &key, cmd, &sig).await;
                            let _ = tx.send(ack).await;
                        }
                        Ok(ServerMsg::HelloAck { .. }) => {}
                        Ok(ServerMsg::Error { message }) => { break Err(anyhow::anyhow!("服务端拒绝：{message}")); }
                        Err(e) => tracing::warn!("无法解析服务端消息：{e}"),
                    },
                    Some(Ok(Message::Close(_))) | None => break Ok(()),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => break Err(e.into()),
                }
            }
        }
    };
    writer.abort();
    result
}

async fn handle_of(cfg: &Config, bridge: &Bridge, st: &mut State, account: &str) -> Result<i64, String> {
    if let Some(Some(h)) = st.handles.get(account) {
        return Ok(*h);
    }
    match bridge.account_handle(cfg.login_of(account)).await {
        Ok(Some(h)) => {
            st.handles.insert(account.to_string(), Some(h));
            Ok(h)
        }
        Ok(None) => Err("资金账户未登录".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// 执行下单指令：校验签名、有效期、账户、数量和价格，再调用 order_stock(notify=1)
async fn place(cfg: &Config, bridge: &Bridge, st: &mut State, key: &str, cmd: alphahelm_core::protocol::OrderCmd, sig: &str) -> AgentMsg {
    let fail = |msg: String| AgentMsg::OrderAck { cmd_id: cmd.cmd_id.clone(), ok: false, value: None, wtbh: None, msg };
    if !alphahelm_core::protocol::verify(key, &cmd, sig) {
        tracing::warn!("拒绝下单指令 {}：签名无效", cmd.cmd_id);
        return fail("签名无效，拒绝执行".into());
    }
    if now_ms() > cmd.expires_at {
        return fail("指令已过期，拒绝执行".into());
    }
    if !cfg.accounts.contains(&cmd.account) {
        return fail("这台 C 端没有配置该资金账号".into());
    }
    let sell = match cmd.side.as_str() {
        "buy" => false,
        "sell" => true,
        _ => return fail(format!("方向无效：{}", cmd.side)),
    };
    if cmd.qty <= 0 || cmd.price <= rust_decimal::Decimal::ZERO || (!sell && cmd.qty % 100 != 0) {
        return fail("数量或价格无效".into());
    }
    if !st.bridge_ok {
        return fail("接口桥不可用".into());
    }
    let h = match handle_of(cfg, bridge, st, &cmd.account).await {
        Ok(h) => h,
        Err(e) => return fail(e),
    };
    match bridge.order_stock(h, &cmd.code, sell, cmd.qty, cmd.price).await {
        Ok((value, wtbh, msg)) => {
            tracing::info!("下单 {} {} {} {} 股 @ {}：Value={value} {msg}", mask(&cmd.account), cmd.code, cmd.side, cmd.qty, cmd.price);
            AgentMsg::OrderAck { cmd_id: cmd.cmd_id.clone(), ok: value >= 1, value: Some(value), wtbh, msg }
        }
        Err(e) => {
            if let TdxError::BridgeDown(_) = e {
                set_bridge_down(st, &e);
            }
            fail(e.to_string())
        }
    }
}

async fn cancel(cfg: &Config, bridge: &Bridge, st: &mut State, key: &str, cmd: alphahelm_core::protocol::CancelCmd, sig: &str) -> AgentMsg {
    let fail = |msg: String| AgentMsg::OrderAck { cmd_id: cmd.cmd_id.clone(), ok: false, value: None, wtbh: None, msg };
    if !alphahelm_core::protocol::verify(key, &cmd, sig) {
        return fail("签名无效，拒绝执行".into());
    }
    if now_ms() > cmd.expires_at {
        return fail("指令已过期，拒绝执行".into());
    }
    if !cfg.accounts.contains(&cmd.account) {
        return fail("这台 C 端没有配置该资金账号".into());
    }
    let h = match handle_of(cfg, bridge, st, &cmd.account).await {
        Ok(h) => h,
        Err(e) => return fail(e),
    };
    match bridge.cancel(h, &cmd.code, &cmd.wtbh).await {
        Ok((value, msg)) => AgentMsg::OrderAck { cmd_id: cmd.cmd_id.clone(), ok: value >= 1, value: Some(value), wtbh: Some(cmd.wtbh.clone()), msg },
        Err(e) => fail(e.to_string()),
    }
}

fn set_bridge_down(st: &mut State, e: &TdxError) {
    if st.bridge_ok {
        tracing::warn!("{e}");
    }
    st.bridge_ok = false;
    st.bridge_error = Some(e.to_string());
    st.handles.clear();
}

async fn probe(cfg: &Config, bridge: &Bridge, st: &mut State) {
    match bridge.account_handle(cfg.login_of(&cfg.accounts[0])).await {
        Err(e @ TdxError::BridgeDown(_)) => set_bridge_down(st, &e),
        _ => {
            tracing::info!("接口桥已恢复");
            st.bridge_ok = true;
            st.bridge_error = None;
        }
    }
}

/// 启动自检：逐个试调必需方法。方法被接口桥拒绝（-32601）才算不通过；
/// 账户未登录等业务错误说明方法本身可用。
async fn self_check(cfg: &Config, bridge: &Bridge, st: &mut State) -> Vec<CapabilityItem> {
    let acc = &cfg.accounts[0];
    let handle = match bridge.account_handle(cfg.login_of(acc)).await {
        Ok(h) => h.unwrap_or(0),
        Err(_) => 0,
    };
    let mut items = vec![];
    let mut down: Option<TdxError> = None;
    let mut check = |method: &str, required: bool, r: Result<(), TdxError>| {
        let (ok, error) = match r {
            Ok(()) | Err(TdxError::Tdx { .. }) => (true, None),
            Err(e) => {
                // 只有必需方法连不上才判定接口桥不可用；可选方法（如快照）慢或超时不影响上报
                if required && down.is_none() && matches!(e, TdxError::BridgeDown(_)) {
                    down = Some(e.clone());
                }
                (false, Some(e.to_string()))
            }
        };
        items.push(CapabilityItem { method: method.into(), ok, required, error });
    };
    check("stock_account", true, bridge.account_handle(cfg.login_of(acc)).await.map(|_| ()));
    check("query_stock_asset", true, bridge.asset(handle).await.map(|_| ()));
    check("query_stock_positions", true, bridge.positions(handle).await.map(|_| ()));
    check("query_stock_orders", true, bridge.orders(handle).await.map(|_| ()));
    check("get_market_snapshot", false, bridge.snapshot("000001.SZ").await.map(|_| ()));
    if let Some(e) = down {
        set_bridge_down(st, &e);
    }
    for i in &items {
        if !i.ok {
            tracing::warn!("自检未通过：{} {}", i.method, i.error.as_deref().unwrap_or(""));
        }
    }
    let _ = tdx::REQUIRED_METHODS; // 必需方法清单见 core
    items
}

async fn report_all(cfg: &Config, bridge: &Bridge, st: &mut State, tx: &mpsc::Sender<AgentMsg>) {
    report_accounts(cfg, bridge, st, tx).await;
    report_sec_info(bridge, st, tx).await;
}

/// 持仓证券的资料：出现新证券时立即上报，另外每 5 分钟刷新一次（涨跌停价每天变、停牌随时可能变）
async fn report_sec_info(bridge: &Bridge, st: &mut State, tx: &mpsc::Sender<AgentMsg>) {
    if st.sec_unsupported || !st.bridge_ok || st.held.is_empty() {
        return;
    }
    let stale = st.sec_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(300));
    let new: Vec<String> = st.held.difference(&st.sec_sent).cloned().collect();
    let codes: Vec<String> = if stale { st.held.iter().cloned().collect() } else { new };
    if codes.is_empty() {
        return;
    }
    match bridge.sec_info(&codes).await {
        Ok(items) => {
            st.sec_sent.extend(codes);
            if stale {
                st.sec_at = Some(std::time::Instant::now());
            }
            let _ = tx.send(AgentMsg::SecInfo { items }).await;
        }
        Err(TdxError::MethodNotAllowed(m)) => {
            tracing::warn!("接口桥不支持 {m}：不上报证券资料");
            st.sec_unsupported = true;
        }
        Err(e @ TdxError::BridgeDown(_)) => set_bridge_down(st, &e),
        Err(e) => tracing::warn!("证券资料查询失败：{e}"),
    }
}

async fn report_accounts(cfg: &Config, bridge: &Bridge, st: &mut State, tx: &mpsc::Sender<AgentMsg>) {
    st.held.clear();
    for acc in &cfg.accounts {
        if !st.bridge_ok {
            return;
        }
        let handle = match st.handles.get(acc).copied().flatten() {
            Some(h) => Some(h),
            None => match bridge.account_handle(cfg.login_of(acc)).await {
                Ok(h) => {
                    st.handles.insert(acc.clone(), h);
                    h
                }
                Err(e @ TdxError::BridgeDown(_)) => {
                    set_bridge_down(st, &e);
                    return;
                }
                Err(e) => {
                    account_status(st, tx, acc, None, false, Some(e.to_string())).await;
                    continue;
                }
            },
        };
        let Some(h) = handle else {
            account_status(st, tx, acc, None, false, Some("资金账户未登录或句柄无效".into())).await;
            continue;
        };
        let r = async { Ok::<_, TdxError>((bridge.asset(h).await?, bridge.positions(h).await?, bridge.orders(h).await?)) }.await;
        match r {
            Ok((asset, positions, orders)) => {
                account_status(st, tx, acc, Some(h), true, None).await;
                st.held.extend(positions.iter().filter(|p| p.total_vol > 0).map(|p| p.code.clone()));
                st.held.extend(orders.iter().filter(|o| o.is_open()).map(|o| o.code.clone()));
                let _ = tx.send(AgentMsg::Report { account: acc.clone(), ts: now_ms(), asset, positions, orders }).await;
            }
            Err(e @ TdxError::BridgeDown(_)) => {
                set_bridge_down(st, &e);
                return;
            }
            Err(e) => {
                st.handles.insert(acc.clone(), None);
                account_status(st, tx, acc, None, false, Some(e.to_string())).await;
            }
        }
    }
}

/// 账户状态只在变化时发送。
async fn account_status(st: &mut State, tx: &mpsc::Sender<AgentMsg>, acc: &str, handle: Option<i64>, ok: bool, error: Option<String>) {
    let cur = (ok, error.clone());
    if st.account_ok.get(acc) == Some(&cur) {
        return;
    }
    if !ok {
        tracing::warn!("账户 {} 不可用：{}", mask(acc), error.as_deref().unwrap_or(""));
    }
    st.account_ok.insert(acc.to_string(), cur);
    let _ = tx.send(AgentMsg::AccountStatus { account: acc.to_string(), handle, ok, error }).await;
}

/// 通达信快照兜底：成交量从「手」换算成股。
/// 一次兜底请求最多取几只（接口桥串行处理，快照慢时会拖住同一实例所有账户的上报）
const QUOTE_MAX: usize = 10;

async fn quotes(bridge: &Bridge, codes: &[String]) -> Vec<Quote> {
    let mut out = vec![];
    for c in codes.iter().take(QUOTE_MAX) {
        let Ok(r) = bridge.snapshot(c).await else { continue };
        let v = r.get("Value").filter(|v| v.is_object()).unwrap_or(&r);
        let price = v.get("Now").and_then(alphahelm_core::money::parse_decimal);
        let prev = v.get("LastClose").and_then(alphahelm_core::money::parse_decimal);
        let vol = v.get("Volume").and_then(alphahelm_core::money::parse_decimal).map(tdx::hands_to_shares).unwrap_or(0);
        if let (Some(price), Some(prev_close)) = (price, prev) {
            out.push(Quote { code: c.clone(), price, prev_close, volume: vol });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::mask;

    #[test]
    fn masks_account_numbers() {
        assert_eq!(mask("880012345678"), "8800****78");
        assert_eq!(mask("1234"), "****");
    }
}
