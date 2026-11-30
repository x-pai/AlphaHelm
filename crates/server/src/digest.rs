//! 晨报、收盘报（钉钉）：按角色汇总需要处理的事。每个交易日 9:00、15:30 各一次（可配置），节假日不发；
//! 服务端重启不重复发。内容全部来自系统数据，确定性生成，不依赖 AI。

use crate::auth::{ApiError, User};
use crate::contract::today;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type R<T> = Result<T, ApiError>;

const ROLES: [&str; 4] = ["经理", "风控", "交易员", "运营"];

fn link(st: &AppState, path: &str) -> String {
    st.cfg.public_url.as_deref().map(|u| format!("{}/{path}", u.trim_end_matches('/'))).unwrap_or_default()
}

/// 生成正文（markdown）
pub async fn build(st: &AppState, kind: &str) -> anyhow::Result<String> {
    let t = today();
    let alerts: Vec<(String, String, String, Vec<String>, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT level, category, title, roles, rule, opened_at FROM alert WHERE status <> '已关闭' AND (muted_until IS NULL OR muted_until < now()) ORDER BY opened_at",
    )
    .fetch_all(&st.db)
    .await?;
    let rank = |l: &str| ["紧急", "需处理", "关注", "知会"].iter().position(|x| *x == l).unwrap_or(9);
    let mut text = String::new();
    // 1. 运行状态
    let (online, total) = {
        let live = st.live.read().await;
        let now = Utc::now();
        (live.agents.values().filter(|a| crate::monitor::agent_online(&st.cfg.t, now, a.last_hb)).count(), live.agents.len())
    };
    text += &format!("**运行**：C 端在线 {online} / {total}；打开的预警 {} 条\n\n", alerts.len());
    // 2. 收盘报：今天的决策与执行
    if kind == "收盘报" {
        let ds: Vec<(String, String, String, i64, i64, i64)> = sqlx::query_as(
            "SELECT d.code, d.instruction, d.status, COALESCE(sum(o.qty) FILTER (WHERE o.status NOT IN ('已作废','被拒')), 0)::bigint, COALESCE(sum(o.filled), 0)::bigint,
                    count(*) FILTER (WHERE o.status IN ('待审批','待下发','暂存','已下发','已报','部分成交'))
             FROM decision d LEFT JOIN product_order o ON o.decision_id = d.id
             WHERE (d.created_at AT TIME ZONE 'Asia/Shanghai')::date = $1 GROUP BY d.id ORDER BY d.id",
        )
        .bind(t)
        .fetch_all(&st.db)
        .await?;
        text += &format!("**今日决策** {} 个\n\n", ds.len());
        for (code, ins, status, q, f, open) in ds.iter().take(10) {
            let pct = if *q > 0 { f * 100 / q } else { 0 };
            text += &format!("- {code} {ins}：完成 {pct}%{}（{status}）\n", if *open > 0 { format!("，{open} 笔未完成") } else { String::new() });
        }
        let unreviewed: i64 = sqlx::query_scalar("SELECT count(*) FROM decision WHERE reduces_risk AND reviewed_at IS NULL AND status = '已批准'").fetch_one(&st.db).await?;
        if unreviewed > 0 {
            text += &format!("\n降风险决策待风控复核 {unreviewed} 个\n");
        }
        text += "\n";
    }
    // 3. 按角色：紧急、需处理的数量和前几条
    for role in ROLES {
        let mine: Vec<&(String, String, String, Vec<String>, String, DateTime<Utc>)> = alerts.iter().filter(|a| a.3.iter().any(|r| r == role)).collect();
        let mut by: BTreeMap<usize, usize> = BTreeMap::new();
        for a in &mine {
            *by.entry(rank(&a.0)).or_default() += 1;
        }
        let urgent = by.get(&0).copied().unwrap_or(0);
        let todo = by.get(&1).copied().unwrap_or(0);
        if urgent + todo == 0 {
            text += &format!("**{role}**：没有紧急、需处理的事\n\n");
            continue;
        }
        text += &format!("**{role}**：紧急 {urgent} · 需处理 {todo}\n\n");
        let mut top: Vec<_> = mine.iter().filter(|a| rank(&a.0) <= 1).collect();
        top.sort_by_key(|a| (rank(&a.0), a.5));
        for a in top.iter().take(5) {
            text += &format!("- {} {}（{}）\n", if a.0 == "紧急" { "🔴" } else { "🟠" }, a.2, a.1);
        }
        if top.len() > 5 {
            text += &format!("- ……另有 {} 条\n", top.len() - 5);
        }
        text += "\n";
    }
    // 4. 晨报：今天到期的事
    if kind == "晨报" {
        let reviews: i64 = sqlx::query_scalar("SELECT count(*) FROM decision d WHERE d.status = '已批准' AND d.review_due <= $1 AND NOT EXISTS (SELECT 1 FROM decision_review r WHERE r.decision_id = d.id)").bind(t).fetch_one(&st.db).await?;
        let cash: Vec<String> = alerts.iter().filter(|a| a.4 == "cash.gap").map(|a| a.2.clone()).collect();
        if reviews > 0 || !cash.is_empty() {
            text += "**今天要留意**\n\n";
            if reviews > 0 {
                text += &format!("- {reviews} 个决策到了复盘时间\n");
            }
            for c in cash.iter().take(5) {
                text += &format!("- {c}\n");
            }
            text += "\n";
        }
    }
    let l = link(st, "");
    if !l.is_empty() {
        text += &format!("[打开系统]({l})");
    }
    Ok(text)
}

/// 到点发送（监控每秒调用；当天已发过就跳过）
pub async fn maybe_send(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    if st.cfg.dingtalk_webhook.is_none() {
        return Ok(());
    }
    let t = today();
    if !crate::tradingcal::is_trading(t) {
        return Ok(());
    }
    let hm = now.with_timezone(&chrono_tz::Asia::Shanghai).format("%H:%M").to_string();
    for (kind, at) in [("晨报", st.cfg.digest_morning.as_str()), ("收盘报", st.cfg.digest_close.as_str())] {
        // 到点后 30 分钟内补发（服务端那时刚好重启也不会漏）
        if hm.as_str() < at || hm.as_str() > add_min(at, 30).as_str() {
            continue;
        }
        let sent: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM digest_log WHERE biz_date = $1 AND kind = $2)").bind(t).bind(kind).fetch_one(&st.db).await?;
        if sent {
            continue;
        }
        // 服务端刚启动时等 C 端上报，避免把「C 端在线 0」写进晨报
        if (now - st.started_at).num_seconds() < st.cfg.t.offline + 10 {
            continue;
        }
        let text = build(st, kind).await?;
        let r = crate::notify::send_markdown(st, &format!("{kind} {}", t.format("%m-%d")), &text).await;
        sqlx::query("INSERT INTO digest_log(biz_date, kind, result) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING").bind(t).bind(kind).bind(r.as_ref().map_or_else(|e| e.clone(), |_| "已送达".into())).execute(&st.db).await?;
        if let Err(e) = r {
            tracing::warn!("{kind}发送失败：{e}");
        }
    }
    Ok(())
}

fn add_min(hm: &str, m: u32) -> String {
    let (h, mm) = hm.split_once(':').and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?))).unwrap_or((0, 0));
    let total = (h * 60 + mm + m).min(23 * 60 + 59);
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[derive(Deserialize)]
pub struct KindQ {
    kind: String,
}

/// 预览（经理、风控、运营）
pub async fn preview(State(st): State<AppState>, u: User, Query(q): Query<KindQ>) -> R<Json<Value>> {
    u.require(&["经理", "风控", "运营"])?;
    if q.kind != "晨报" && q.kind != "收盘报" {
        return Err(crate::auth::bad("只有晨报、收盘报"));
    }
    Ok(Json(json!({"kind": q.kind, "text": build(&st, &q.kind).await?})))
}

/// 立即发送一份（经理），不影响定时发送
pub async fn send_now(State(st): State<AppState>, u: User, Json(q): Json<KindQ>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let text = build(&st, &q.kind).await?;
    crate::notify::send_markdown(&st, &format!("{}（手动）", q.kind), &text).await.map_err(crate::auth::bad)?;
    crate::auth::audit(&st, Some(u.id), "digest", "手动发送", None, Some(json!({"kind": q.kind}))).await;
    Ok(Json(json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    #[test]
    fn add_minutes() {
        assert_eq!(super::add_min("09:00", 30), "09:30");
        assert_eq!(super::add_min("15:45", 30), "16:15");
        assert_eq!(super::add_min("23:50", 30), "23:59");
    }
}
