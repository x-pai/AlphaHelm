//! 监控与预警：每秒按规则算出「应该存在的预警」，与库里打开的预警对比：
//! 新出现的触发并通知；消失的核验关闭；紧急预警无人认领按时升级。规则本身是纯函数，便于测试。

use crate::config::Thresholds;
use crate::notify;
use crate::state::AppState;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct AgentIn {
    pub code: String,
    pub name: String,
    pub last_hb: Option<DateTime<Utc>>,
    pub bridge_ok: bool,
    pub bridge_down_since: Option<DateTime<Utc>>,
    pub bridge_error: Option<String>,
    pub caps_failed: Vec<String>,
    pub accounts: Vec<String>,
    pub open_orders: usize,
}

#[derive(Debug, Clone)]
pub struct AccountIn {
    pub code: String,
    pub name: String,
    pub agent: Option<String>,
    pub agent_online: bool,
    pub ok: bool,
    pub error: Option<String>,
    pub last_report: Option<DateTime<Utc>>,
    pub open_orders: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Desired {
    pub rule: &'static str,
    pub object_kind: &'static str,
    pub object_ref: String,
    /// 同一对象上的不同主体（例如同一产品的两只证券各自越界）；没有就为空
    pub subject: String,
    pub level: &'static str,
    pub category: &'static str,
    pub title: String,
    pub detail: Value,
    pub roles: Vec<&'static str>,
}

pub fn sh_time(t: DateTime<Utc>) -> String {
    t.with_timezone(&chrono_tz::Asia::Shanghai).format("%H:%M:%S").to_string()
}

fn secs(now: DateTime<Utc>, t: Option<DateTime<Utc>>) -> Option<i64> {
    t.map(|t| (now - t).num_seconds())
}

fn diag(what: impl Into<String>, cause: impl Into<String>, steps: &[&str], rule: &str) -> Value {
    json!({ "what": what.into(), "cause": cause.into(), "steps": steps, "rule": rule })
}

/// C 端是否在线（60 秒内有心跳）
pub fn agent_online(t: &Thresholds, now: DateTime<Utc>, last_hb: Option<DateTime<Utc>>) -> bool {
    secs(now, last_hb).is_some_and(|s| s <= t.offline)
}

/// 规则（纯函数）。阈值见 docs/10-第1阶段实施.md 第 5 节。
pub fn evaluate(t: &Thresholds, now: DateTime<Utc>, agents: &[AgentIn], accounts: &[AccountIn], feed_fails: Option<(u32, Option<String>)>) -> Vec<Desired> {
    let mut out = vec![];
    for a in agents {
        let age = secs(now, a.last_hb);
        let urgent = a.open_orders > 0;
        let roles = if urgent { vec!["交易员", "经理", "风控"] } else { vec!["交易员"] };
        let level = if urgent { "紧急" } else { "需处理" };
        let accs = if a.accounts.is_empty() { "（没有绑定产品）".to_string() } else { a.accounts.join("、") };
        if age.is_none_or(|s| s > t.offline) {
            let trig = match a.last_hb {
                Some(hb) => format!("最后心跳 {}，已断开 {} 秒（阈值 {} 秒）", sh_time(hb), age.unwrap_or(0), t.offline),
                None => "从未连接".to_string(),
            };
            out.push(Desired {
                subject: String::new(),
                rule: "conn.agent_offline",
                object_kind: "agent",
                object_ref: a.code.clone(),
                level,
                category: "连接",
                title: format!("{}（{}）断线{}", a.code, a.name, if urgent { format!("，{} 笔委托未完成", a.open_orders) } else { String::new() }),
                detail: json!({
                    "trigger": trig, "accounts": accs,
                    "diag": diag(
                        format!("{} 没有心跳；下挂 {}，数据已标为过期。", a.code, accs),
                        "交易机上的 C 端程序或通达信无响应，或者这台机器的网络中断。",
                        &["远程检查交易机：C 端程序和通达信是否在运行", "有未完成委托时，5 分钟内不能恢复就在通达信里手工查询并处理", "恢复后系统自动补报持仓和委托，并核验关闭本预警"],
                        "连接 · C 端断线（60 秒无心跳；有未完成委托时为紧急）",
                    )
                }),
                roles,
            });
            continue;
        }
        if !a.bridge_ok && secs(now, a.bridge_down_since).is_some_and(|s| s >= t.bridge_down) {
            out.push(Desired {
                subject: String::new(),
                rule: "conn.bridge_down",
                object_kind: "agent",
                object_ref: a.code.clone(),
                level,
                category: "连接",
                title: format!("{} 的通达信接口桥不可用", a.code),
                detail: json!({
                    "trigger": format!("{} 起不可用：{}", a.bridge_down_since.map(sh_time).unwrap_or_default(), a.bridge_error.clone().unwrap_or_default()),
                    "accounts": accs,
                    "diag": diag(
                        format!("C 端在线，但调用通达信接口桥失败（{}）。", a.bridge_error.clone().unwrap_or_default()),
                        "通达信客户端无响应或已退出（接口桥前的 Caddy 会返回 502）。曾有调用 query_history_trade 后卡住的实测记录。",
                        &["在交易机上检查通达信客户端是否在运行、是否需要重新登录", "恢复后 C 端会自动重新取句柄并上报"],
                        "连接 · 接口桥不可用（持续 15 秒）",
                    )
                }),
                roles,
            });
            continue;
        }
        if !a.caps_failed.is_empty() {
            out.push(Desired {
                subject: String::new(),
                rule: "conn.capability",
                object_kind: "agent",
                object_ref: a.code.clone(),
                level: "需处理",
                category: "连接",
                title: format!("{} 自检未通过：{}", a.code, a.caps_failed.join("、")),
                detail: json!({
                    "trigger": format!("必需方法不可用：{}", a.caps_failed.join("、")),
                    "diag": diag("接口桥拒绝了上报需要的方法。", "接口桥只放行部分 tqcenter 方法，可能是接口桥版本或配置变化。", &["检查接口桥的方法白名单", "修复后重启 C 端，重新自检"], "连接 · 能力自检")
                }),
                roles: vec!["交易员"],
            });
        }
    }
    for a in accounts {
        let Some(agent) = &a.agent else {
            out.push(Desired {
                subject: String::new(),
                rule: "conn.unbound",
                object_kind: "product",
                object_ref: a.code.clone(),
                level: "需处理",
                category: "连接",
                title: format!("{} {} 没有绑定 C 端", a.code, a.name),
                detail: json!({ "trigger": "产品没有指定所在 C 端，无法上报", "diag": diag("这只产品没有指定交易机。", "新建产品时没有选择 C 端。", &["在设置里为产品选择 C 端，并确认该 C 端的配置里有这个资金账号"], "连接 · 产品未绑定") }),
                roles: vec!["运营", "经理"],
            });
            continue;
        };
        if !a.agent_online {
            continue; // 由 C 端断线预警统一覆盖，不为每个账户重复推送
        }
        let urgent = a.open_orders > 0;
        if !a.ok && a.error.is_some() {
            out.push(Desired {
                subject: String::new(),
                rule: "conn.account_down",
                object_kind: "product",
                object_ref: a.code.clone(),
                level: if urgent { "紧急" } else { "需处理" },
                category: "连接",
                title: format!("{} {} 的资金账户掉线", a.code, a.name),
                detail: json!({
                    "trigger": a.error.clone().unwrap_or_default(), "agent": agent,
                    "diag": diag(format!("{agent} 在线，但这个资金账户取不到句柄或查询失败。"), "账户在通达信里被登出，或者 C 端配置的资金账号有误。", &["在交易机的通达信里重新登录这个资金账户", "确认 C 端配置里的资金账号与产品设置一致"], "连接 · 账户掉线")
                }),
                roles: if urgent { vec!["交易员", "经理"] } else { vec!["交易员"] },
            });
            continue;
        }
        let age = secs(now, a.last_report);
        if age.is_none_or(|s| s > t.report_delay) {
            let hard = age.is_none_or(|s| s > t.report_delay_hard);
            out.push(Desired {
                subject: String::new(),
                rule: "conn.report_delay",
                object_kind: "product",
                object_ref: a.code.clone(),
                level: if hard { "需处理" } else { "关注" },
                category: "连接",
                title: format!("{} {} 上报延迟", a.code, a.name),
                detail: json!({
                    "trigger": match a.last_report { Some(r) => format!("最后上报 {}，已 {} 秒（阈值 {} / {} 秒）", sh_time(r), age.unwrap_or(0), t.report_delay, t.report_delay_hard), None => "C 端在线，但从未收到这个账户的上报".into() },
                    "agent": agent,
                    "diag": diag(format!("{agent} 在线，但这个账户的数据没有更新。"), "C 端配置里没有这个资金账号，或者查询很慢。", &["确认 C 端配置包含这个资金账号", "查看 C 端日志"], "连接 · 上报延迟（30 秒关注，2 分钟需处理）")
                }),
                roles: vec!["交易员"],
            });
        }
    }
    if let Some((fails, err)) = feed_fails {
        if fails >= t.feed_fails {
            out.push(Desired {
                subject: String::new(),
                rule: "conn.feed_down",
                object_kind: "feed",
                object_ref: "fuyao".into(),
                level: "需处理",
                category: "连接",
                title: "扶摇行情中断，已切换到通达信快照兜底".into(),
                detail: json!({
                    "trigger": format!("连续 {fails} 轮失败：{}", err.unwrap_or_default()),
                    "diag": diag("扶摇快照接口连续失败。", "网络、限流（HTTP 429 / code 4001）或 API Key 失效。", &["检查服务器网络和 FUYAO_API_KEY", "兜底期间估值来自通达信快照，界面会标注来源"], "连接 · 行情中断（连续 3 轮）")
                }),
                roles: vec!["交易员", "风控"],
            });
        }
    }
    out
}

/// 后台任务：每秒评估一次
pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        loop {
            if let Err(e) = tick(&st).await {
                tracing::error!("监控出错：{e:#}");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

/// 监控循环最后一次完成的时间（毫秒），健康检查用
pub static LAST_TICK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

async fn tick(st: &AppState) -> anyhow::Result<()> {
    let now = Utc::now();
    let r = tick_inner(st, now).await;
    LAST_TICK.store(Utc::now().timestamp_millis(), std::sync::atomic::Ordering::Relaxed);
    r
}

async fn tick_inner(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    maybe_end_of_day(st, now).await?;
    if let Err(e) = crate::digest::maybe_send(st, now).await {
        tracing::warn!("晨报、收盘报出错：{e:#}");
    }
    let t = &st.cfg.t;
    // 启动宽限期：C 端还没来得及重连，依赖「收到心跳和上报」的规则先不判定（既不触发也不关闭）；
    // 接口桥不可用、自检失败这类由 C 端主动报告的规则照常判定。
    let frozen: &[&str] = if (now - st.started_at).num_seconds() < t.offline { &GRACE_FROZEN } else { &[] };
    let (agents, accounts, feed) = {
        let live = st.live.read().await;
        let open_of = |pid: &i64| live.accounts.get(pid).map(|a| a.orders.iter().filter(|o| o.is_open()).count()).unwrap_or(0);
        let agents: Vec<AgentIn> = live
            .agents
            .values()
            .map(|a| {
                let ps: Vec<_> = live.products.values().filter(|p| p.agent_id == Some(a.id) && p.status == "存续").collect();
                AgentIn {
                    code: a.code.clone(),
                    name: a.name.clone(),
                    last_hb: a.last_hb,
                    bridge_ok: a.bridge_ok,
                    bridge_down_since: a.bridge_down_since,
                    bridge_error: a.bridge_error.clone(),
                    caps_failed: a.caps.iter().filter(|c| c.required && !c.ok).map(|c| c.method.clone()).collect(),
                    accounts: ps.iter().map(|p| format!("{} {}", p.code, p.name)).collect(),
                    open_orders: ps.iter().map(|p| open_of(&p.id)).sum(),
                }
            })
            .collect();
        let accounts: Vec<AccountIn> = live
            .products
            .values()
            .filter(|p| p.status == "存续")
            .map(|p| {
                let ag = p.agent_id.and_then(|id| live.agents.get(&id));
                let acc = live.accounts.get(&p.id);
                AccountIn {
                    code: p.code.clone(),
                    name: p.name.clone(),
                    agent: ag.map(|a| a.code.clone()),
                    agent_online: ag.is_some_and(|a| agent_online(t, now, a.last_hb) && a.bridge_ok),
                    ok: acc.is_some_and(|a| a.ok),
                    error: acc.and_then(|a| a.error.clone()),
                    // 重连后从连上的时刻起算上报延迟
                    last_report: match (acc.and_then(|a| a.last_report), ag.and_then(|a| a.connected_at)) {
                        (Some(r), Some(c)) => Some(r.max(c)),
                        (r, c) => r.or(c),
                    },
                    open_orders: open_of(&p.id),
                }
            })
            .collect();
        let feed = live.feed.enabled.then(|| (live.feed.fails, live.feed.last_error.clone()));
        (agents, accounts, feed)
    };
    let mut desired: Vec<Desired> = evaluate(t, now, &agents, &accounts, feed).into_iter().filter(|d| !frozen.contains(&d.rule)).collect();
    // 约定数据（含证券资料）每 30 秒重新加载一次；写入接口会立即重新加载
    if now.timestamp() % 30 == 0 {
        crate::contract::reload(st).await?;
    }
    let (more, frozen_objs) = {
        let live = st.live.read().await;
        let c = st.contracts.read().await;
        crate::contract::desired(&live, &c, crate::contract::today())
    };
    desired.extend(more);
    desired.extend(crate::trade::step(st, now).await?);
    desired.extend(crate::trade::unattributed(st).await?);
    desired.extend(crate::account::alerts_cached(st, now).await?);
    desired.extend(crate::trade::review_due_alerts(st).await?);
    desired.extend(crate::trade::quality_alerts(st, now).await?);
    {
        // 月报提醒每分钟算一次；还没算过时立即算（否则会把已有预警当成消失而关闭）
        let mut g = report_due().lock().await;
        if g.as_ref().is_none_or(|(at, _)| (now - *at).num_seconds() >= 60) {
            *g = Some((now, crate::report::due_alerts(st).await?));
        }
        desired.extend(g.as_ref().map(|x| x.1.clone()).unwrap_or_default());
    }
    apply(st, now, desired, frozen, &frozen_objs).await
}

const GRACE_FROZEN: [&str; 3] = ["conn.agent_offline", "conn.account_down", "conn.report_delay"];

#[derive(sqlx::FromRow)]
struct OpenAlert {
    id: i64,
    rule: String,
    object_ref: String,
    subject: String,
    level: String,
    title: String,
    status: String,
    escalation: i32,
    opened_at: DateTime<Utc>,
    roles: Vec<String>,
}

async fn log(st: &AppState, id: i64, action: &str, note: &str) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO alert_log(alert_id, action, note) VALUES ($1,$2,$3)").bind(id).bind(action).bind(note).execute(&st.db).await?;
    Ok(())
}

/// 由系统按规则判定、问题消失后核验关闭的规则前缀（这些预警不能人工关闭）
pub const SYSTEM_RULES: [&str; 12] = ["conn.", "risk.", "cash.", "kyc.", "mandate.", "exec.", "valuation.", "recon.", "fee.", "goal.", "review.", "report."];

pub fn is_system_rule(rule: &str) -> bool {
    SYSTEM_RULES.iter().any(|p| rule.starts_with(p))
}

async fn apply(st: &AppState, now: DateTime<Utc>, desired: Vec<Desired>, frozen: &[&str], frozen_objs: &std::collections::HashSet<String>) -> anyhow::Result<()> {
    let open: Vec<OpenAlert> = sqlx::query_as("SELECT id, rule, object_ref, subject, level, title, status, escalation, opened_at, roles FROM alert WHERE status <> '已关闭'")
        .fetch_all(&st.db)
        .await?;
    // 宽限期内的规则、没有上报数据的产品的风控和现金预警：保持原状，既不触发也不关闭
    let keep_as_is = |a: &OpenAlert| frozen.contains(&a.rule.as_str()) || ((a.rule.starts_with("risk.") || a.rule.starts_with("cash.")) && frozen_objs.contains(&a.object_ref));
    let mut by_key: HashMap<(String, String, String), &OpenAlert> =
        open.iter().filter(|a| !keep_as_is(a)).map(|a| ((a.rule.clone(), a.object_ref.clone(), a.subject.clone()), a)).collect();
    let mut changed = false;
    for d in &desired {
        let roles: Vec<String> = d.roles.iter().map(|s| s.to_string()).collect();
        match by_key.remove(&(d.rule.to_string(), d.object_ref.clone(), d.subject.clone())) {
            None => {
                let id: i64 = sqlx::query_scalar(
                    "INSERT INTO alert(rule, object_kind, object_ref, subject, level, category, title, detail, roles) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
                )
                .bind(d.rule)
                .bind(d.object_kind)
                .bind(&d.object_ref)
                .bind(&d.subject)
                .bind(d.level)
                .bind(d.category)
                .bind(&d.title)
                .bind(&d.detail)
                .bind(&roles)
                .fetch_one(&st.db)
                .await?;
                log(st, id, "触发", d.detail["trigger"].as_str().unwrap_or("")).await?;
                let sent = notify::send(st, Some(id), d.level, &roles, &d.title, d.detail["trigger"].as_str().unwrap_or("")).await;
                log(st, id, "通知", &sent).await?;
                changed = true;
            }
            Some(a) => {
                if a.level != d.level || a.title != d.title || a.roles != roles {
                    sqlx::query("UPDATE alert SET level = $2, title = $3, detail = $4, roles = $5 WHERE id = $1")
                        .bind(a.id)
                        .bind(d.level)
                        .bind(&d.title)
                        .bind(&d.detail)
                        .bind(&roles)
                        .execute(&st.db)
                        .await?;
                    if a.level != d.level {
                        log(st, a.id, "级别变化", &format!("{} → {}", a.level, d.level)).await?;
                        if d.level == "紧急" {
                            let sent = notify::send(st, Some(a.id), d.level, &roles, &d.title, d.detail["trigger"].as_str().unwrap_or("")).await;
                            log(st, a.id, "通知", &sent).await?;
                        }
                    }
                    changed = true;
                } else {
                    sqlx::query("UPDATE alert SET detail = $2 WHERE id = $1").bind(a.id).bind(&d.detail).execute(&st.db).await?;
                }
            }
        }
    }
    // 规则不再成立：核验关闭
    for a in by_key.values() {
        if !is_system_rule(&a.rule) {
            continue;
        }
        sqlx::query("UPDATE alert SET status = '已关闭', closed_at = now(), close_reason = '核验：问题已消失' WHERE id = $1").bind(a.id).execute(&st.db).await?;
        log(st, a.id, "核验关闭", "规则重新检查：问题已消失").await?;
        if a.level == "紧急" || a.level == "需处理" {
            let roles: Vec<String> = a.roles.clone();
            let sent = notify::send(st, Some(a.id), "知会", &roles, &format!("已恢复：{}", a.title), "系统核验：问题已消失").await;
            log(st, a.id, "通知", &sent).await?;
        }
        changed = true;
    }
    // 紧急预警无人认领：升级
    for a in open.iter().filter(|a| a.level == "紧急" && a.status == "打开") {
        let age = (now - a.opened_at).num_seconds();
        let t = &st.cfg.t;
        if age >= t.escalate_2 && a.escalation < 2 {
            sqlx::query("UPDATE alert SET escalation = 2 WHERE id = $1").bind(a.id).execute(&st.db).await?;
            log(st, a.id, "升级", "15 分钟无人认领：请电话联系值班人员").await?;
            let sent = notify::send(st, Some(a.id), "紧急", &["风控".to_string(), "经理".to_string()], &format!("【仍未处理，请电话联系】{}", a.title), "").await;
            log(st, a.id, "通知", &sent).await?;
            changed = true;
        } else if age >= t.escalate_1 && a.escalation < 1 {
            sqlx::query("UPDATE alert SET escalation = 1 WHERE id = $1").bind(a.id).execute(&st.db).await?;
            log(st, a.id, "升级", "5 分钟无人认领：升级给风控负责人").await?;
            let sent = notify::send(st, Some(a.id), "紧急", &["风控".to_string()], &format!("【升级】{}", a.title), "").await;
            log(st, a.id, "通知", &sent).await?;
            changed = true;
        }
    }
    if changed {
        st.changed("alert");
    }
    Ok(())
}

#[allow(clippy::type_complexity)]
fn report_due() -> &'static tokio::sync::Mutex<Option<(DateTime<Utc>, Vec<Desired>)>> {
    static S: std::sync::OnceLock<tokio::sync::Mutex<Option<(DateTime<Utc>, Vec<Desired>)>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// 收盘后（上海时间 15:10 起，工作日）每个产品存一份日终快照，每天一次。
async fn maybe_end_of_day(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<()> {
    let local = now.with_timezone(&chrono_tz::Asia::Shanghai);
    let day = local.date_naive();
    let due = local.format("%H:%M").to_string().as_str() >= "15:10" && crate::tradingcal::is_trading(day);
    if !due || st.live.read().await.eod_day == Some(day) {
        return Ok(());
    }
    // 服务端刚启动时 C 端还没重新上报，等宽限期过了再做日终，否则快照和自算估值都是空的
    if (now - st.started_at).num_seconds() < st.cfg.t.offline + 10 {
        return Ok(());
    }
    let n = crate::ingest::end_of_day(st).await?;
    let m = crate::account::end_of_day(st).await?;
    crate::contract::record_drift(st).await?;
    tracing::info!("日终快照：{n} 个产品；自算估值：{m} 个产品");
    st.live.write().await.eod_day = Some(day);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(code: &str, hb_ago: Option<i64>, open: usize, now: DateTime<Utc>) -> AgentIn {
        AgentIn {
            code: code.into(),
            name: "交易机".into(),
            last_hb: hb_ago.map(|s| now - chrono::Duration::seconds(s)),
            bridge_ok: true,
            bridge_down_since: None,
            bridge_error: None,
            caps_failed: vec![],
            accounts: vec!["P01 示例".into()],
            open_orders: open,
        }
    }

    #[test]
    fn offline_after_60s_urgent_with_open_orders() {
        let t = Thresholds::default();
        let now = Utc::now();
        assert!(evaluate(&t, now, &[agent("TRD-01", Some(59), 0, now)], &[], None).is_empty());
        let d = evaluate(&t, now, &[agent("TRD-01", Some(61), 0, now)], &[], None);
        assert_eq!(d[0].rule, "conn.agent_offline");
        assert_eq!(d[0].level, "需处理");
        assert_eq!(d[0].roles, vec!["交易员"]);
        let d = evaluate(&t, now, &[agent("TRD-01", Some(61), 2, now)], &[], None);
        assert_eq!(d[0].level, "紧急");
        assert!(d[0].roles.contains(&"风控"));
        let d = evaluate(&t, now, &[agent("TRD-01", None, 0, now)], &[], None);
        assert_eq!(d[0].detail["trigger"], "从未连接");
    }

    #[test]
    fn bridge_down_needs_15s() {
        let t = Thresholds::default();
        let now = Utc::now();
        let mut a = agent("TRD-01", Some(2), 0, now);
        a.bridge_ok = false;
        a.bridge_down_since = Some(now - chrono::Duration::seconds(10));
        assert!(evaluate(&t, now, &[a.clone()], &[], None).is_empty());
        a.bridge_down_since = Some(now - chrono::Duration::seconds(16));
        assert_eq!(evaluate(&t, now, &[a], &[], None)[0].rule, "conn.bridge_down");
    }

    fn acc(now: DateTime<Utc>, online: bool, ok: bool, rep_ago: Option<i64>) -> AccountIn {
        AccountIn {
            code: "P01".into(),
            name: "示例".into(),
            agent: Some("TRD-01".into()),
            agent_online: online,
            ok,
            error: (!ok).then(|| "资金账户未登录或句柄无效".into()),
            last_report: rep_ago.map(|s| now - chrono::Duration::seconds(s)),
            open_orders: 0,
        }
    }

    #[test]
    fn account_rules_are_suppressed_when_agent_offline() {
        let t = Thresholds::default();
        let now = Utc::now();
        assert!(evaluate(&t, now, &[], &[acc(now, false, false, None)], None).is_empty());
        assert_eq!(evaluate(&t, now, &[], &[acc(now, true, false, Some(1))], None)[0].rule, "conn.account_down");
    }

    #[test]
    fn report_delay_levels() {
        let t = Thresholds::default();
        let now = Utc::now();
        assert!(evaluate(&t, now, &[], &[acc(now, true, true, Some(10))], None).is_empty());
        assert_eq!(evaluate(&t, now, &[], &[acc(now, true, true, Some(40))], None)[0].level, "关注");
        assert_eq!(evaluate(&t, now, &[], &[acc(now, true, true, Some(130))], None)[0].level, "需处理");
    }

    #[test]
    fn feed_down() {
        let t = Thresholds::default();
        let now = Utc::now();
        assert!(evaluate(&t, now, &[], &[], Some((2, None))).is_empty());
        assert_eq!(evaluate(&t, now, &[], &[], Some((3, Some("HTTP 429".into()))))[0].rule, "conn.feed_down");
    }
}
