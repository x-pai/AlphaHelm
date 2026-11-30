//! 浏览器用的 JSON API。所有写操作记审计日志；金额以字符串返回，避免浏览器端浮点误差。

use crate::auth::{audit, bad, hash_password, new_token, sha256, verify_password, ApiError, User, COOKIE, ROLES};
use crate::monitor::{agent_online, sh_time};
use crate::state::{AppState, ProductRow};
use alphahelm_core::money::round_amount;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use futures_util::Stream;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

type R<T> = Result<T, ApiError>;
const LEVELS: [&str; 5] = ["紧急", "需处理", "待审批", "关注", "知会"];
fn rank(l: &str) -> usize {
    LEVELS.iter().position(|x| *x == l).unwrap_or(9)
}

// ---------- 健康检查（不需要登录；只返回运行状态，不含业务数据） ----------

/// 不需要登录：开源协议与源代码地址（登录页显示）
pub async fn about(State(st): State<AppState>) -> Json<Value> {
    Json(json!({"name": "私募多产品投资管理系统", "license": "AGPL-3.0", "source": st.cfg.source_url, "version": env!("CARGO_PKG_VERSION")}))
}

pub async fn health(State(st): State<AppState>) -> Response {
    let db = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&st.db).await.is_ok();
    let last = crate::monitor::LAST_TICK.load(std::sync::atomic::Ordering::Relaxed);
    let age = (Utc::now().timestamp_millis() - last) / 1000;
    let up = (Utc::now() - st.started_at).num_seconds();
    // 刚启动时监控还没跑过，给 30 秒
    let monitor_ok = age <= 30 || (last == 0 && up < 30);
    let (online, total) = {
        let live = st.live.read().await;
        let now = Utc::now();
        (live.agents.values().filter(|a| agent_online(&st.cfg.t, now, a.last_hb)).count(), live.agents.len())
    };
    let ok = db && monitor_ok;
    let body = json!({"ok": ok, "db": db, "monitor_age_s": if last == 0 { Value::Null } else { json!(age) }, "agents_online": online, "agents_total": total, "uptime_s": up, "version": env!("CARGO_PKG_VERSION")});
    ((if ok { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }), Json(body)).into_response()
}

// ---------- 登录 ----------

#[derive(Deserialize)]
pub struct LoginReq {
    username: String,
    password: String,
}

/// 连续输错 5 次锁定 15 分钟；账号不存在与密码错误给同样的提示
const MAX_FAILS: i32 = 5;
const LOCK_MIN: i64 = 15;

pub async fn login(State(st): State<AppState>, Json(r): Json<LoginReq>) -> R<Response> {
    let row: Option<(i64, String, bool, i32, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT id, password_hash, active, failed_logins, locked_until FROM app_user WHERE username = $1").bind(&r.username).fetch_optional(&st.db).await?;
    let denied = || ApiError(StatusCode::UNAUTHORIZED, "用户名或密码不正确".into());
    let Some((uid, hash, active, fails, locked)) = row else { return Err(denied()) };
    if let Some(until) = locked.filter(|t| *t > Utc::now()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, format!("密码连续输错 {MAX_FAILS} 次，账号锁定到 {}；可请经理解锁", sh_time(until))));
    }
    if !active || !verify_password(&r.password, &hash) {
        let n = fails + 1;
        let lock = (n >= MAX_FAILS).then(|| Utc::now() + chrono::Duration::minutes(LOCK_MIN));
        sqlx::query("UPDATE app_user SET failed_logins = $2, locked_until = COALESCE($3, locked_until) WHERE id = $1").bind(uid).bind(if lock.is_some() { 0 } else { n }).bind(lock).execute(&st.db).await?;
        audit(&st, Some(uid), "session", if lock.is_some() { "登录失败并锁定" } else { "登录失败" }, None, Some(json!({"fails": n}))).await;
        return Err(match lock {
            Some(t) => ApiError(StatusCode::UNAUTHORIZED, format!("密码连续输错 {MAX_FAILS} 次，账号锁定到 {}；可请经理解锁", sh_time(t))),
            None => denied(),
        });
    }
    sqlx::query("UPDATE app_user SET failed_logins = 0, locked_until = NULL WHERE id = $1").bind(uid).execute(&st.db).await?;
    let token = new_token();
    sqlx::query("INSERT INTO session(token_hash, user_id, expires_at) VALUES ($1,$2, now() + interval '12 hours')").bind(sha256(&token)).bind(uid).execute(&st.db).await?;
    audit(&st, Some(uid), "session", "登录", None, None).await;
    let cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=43200");
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true}))).into_response())
}

#[derive(Deserialize)]
pub struct PasswordReq {
    old: String,
    new: String,
}

/// 修改自己的密码：要原密码；新密码至少 10 位；改完其他会话失效
pub async fn change_password(State(st): State<AppState>, u: User, Json(r): Json<PasswordReq>) -> R<Response> {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM app_user WHERE id = $1").bind(u.id).fetch_one(&st.db).await?;
    if !verify_password(&r.old, &hash) {
        return Err(bad("原密码不正确"));
    }
    if r.new.chars().count() < 10 || r.new == r.old {
        return Err(bad("新密码至少 10 位，且不能与原密码相同"));
    }
    sqlx::query("UPDATE app_user SET password_hash = $2, password_changed_at = now() WHERE id = $1").bind(u.id).bind(hash_password(&r.new)?).execute(&st.db).await?;
    sqlx::query("DELETE FROM session WHERE user_id = $1").bind(u.id).execute(&st.db).await?;
    audit(&st, Some(u.id), &format!("user:{}", u.id), "修改密码", None, None).await;
    let token = new_token();
    sqlx::query("INSERT INTO session(token_hash, user_id, expires_at) VALUES ($1,$2, now() + interval '12 hours')").bind(sha256(&token)).bind(u.id).execute(&st.db).await?;
    // 当前浏览器换发新的会话，其他设备上的登录失效
    let cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age=43200");
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"ok": true, "note": "其他设备上的登录已失效"}))).into_response())
}

pub async fn logout(State(st): State<AppState>, u: User) -> R<Response> {
    sqlx::query("DELETE FROM session WHERE user_id = $1").bind(u.id).execute(&st.db).await?;
    Ok(([(header::SET_COOKIE, format!("{COOKIE}=; Path=/; Max-Age=0"))], Json(json!({"ok": true}))).into_response())
}

pub async fn me(u: User) -> Json<User> {
    Json(u)
}

// ---------- 概览 ----------

struct Ctx {
    now: DateTime<Utc>,
    alerts: Vec<AlertRow>,
}

#[derive(sqlx::FromRow, Clone)]
struct AlertRow {
    id: i64,
    rule: String,
    object_kind: String,
    object_ref: String,
    level: String,
    category: String,
    title: String,
    detail: Value,
    roles: Vec<String>,
    status: String,
    claimed_by: Option<i64>,
    claimer: Option<String>,
    escalation: i32,
    opened_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
    close_reason: Option<String>,
    subject: String,
    muted_until: Option<DateTime<Utc>>,
    mute_reason: Option<String>,
}

const ALERT_SQL: &str = "SELECT a.id, a.rule, a.object_kind, a.object_ref, a.level, a.category, a.title, a.detail, a.roles, a.status, a.claimed_by, u.display_name AS claimer, a.escalation, a.opened_at, a.closed_at, a.close_reason, a.subject, a.muted_until, a.mute_reason FROM alert a LEFT JOIN app_user u ON u.id = a.claimed_by";

fn alert_json(a: &AlertRow, st: &AppState) -> Value {
    let esc_due = (a.level == "紧急" && a.status == "打开").then(|| {
        let t = &st.cfg.t;
        if a.escalation < 1 {
            json!({"at": a.opened_at + chrono::Duration::seconds(t.escalate_1), "to": "风控负责人"})
        } else if a.escalation < 2 {
            json!({"at": a.opened_at + chrono::Duration::seconds(t.escalate_2), "to": "电话联系"})
        } else {
            Value::Null
        }
    });
    json!({
        "id": a.id, "rule": a.rule, "object_kind": a.object_kind, "object_ref": a.object_ref, "level": a.level, "category": a.category,
        "title": a.title, "detail": a.detail, "roles": a.roles, "status": a.status, "claimer": a.claimer, "claimed": a.claimed_by.is_some(),
        "escalation": a.escalation, "escalate_due": esc_due, "opened_at": a.opened_at, "closed_at": a.closed_at, "close_reason": a.close_reason,
        "subject": a.subject, "muted_until": a.muted_until.filter(|t| *t > Utc::now()), "mute_reason": a.mute_reason,
    })
}

async fn ctx(st: &AppState) -> R<Ctx> {
    let alerts: Vec<AlertRow> = sqlx::query_as(&format!("{ALERT_SQL} WHERE a.status <> '已关闭' ORDER BY a.opened_at")).fetch_all(&st.db).await?;
    Ok(Ctx { now: Utc::now(), alerts })
}

fn product_summary(st: &AppState, live: &crate::state::Live, cs: &crate::contract::Contracts, c: &Ctx, p: &ProductRow) -> Value {
    let t = &st.cfg.t;
    let acc = live.accounts.get(&p.id);
    let ag = p.agent_id.and_then(|id| live.agents.get(&id));
    let ag_age = ag.and_then(|a| a.last_hb).map(|h| (c.now - h).num_seconds());
    let ag_online = ag.is_some_and(|a| agent_online(t, c.now, a.last_hb));
    let ag_stale = ag_age.is_none_or(|s| s > t.stale) || ag.is_some_and(|a| !a.bridge_ok);
    let rep_age = acc.and_then(|a| a.last_report).map(|r| (c.now - r).num_seconds());
    let data_state = if p.agent_id.is_none() {
        "未绑定 C 端"
    } else if acc.is_some_and(|a| !a.ok && a.error.is_some()) && !ag_stale {
        "账户掉线"
    } else if acc.and_then(|a| a.last_report).is_none() {
        "未上报"
    } else if ag_stale || rep_age.is_some_and(|s| s > t.report_delay) {
        "数据过期"
    } else {
        "实时"
    };
    let (mut cash, mut mv, mut pnl) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let mut priced = true;
    let mut open = 0;
    if let Some(a) = acc {
        if let Some(asset) = &a.asset {
            cash = asset.cash;
        }
        for pos in &a.positions {
            let q = live.quotes.get(&pos.code);
            let px = q.map(|q| q.price).unwrap_or_else(|| {
                priced = false;
                pos.cost
            });
            mv += px * Decimal::from(pos.total_vol);
            if let Some(q) = q {
                pnl += (q.price - q.prev_close) * Decimal::from(pos.total_vol);
            }
        }
        open = a.orders.iter().filter(|o| o.is_open()).count();
    }
    let asset = cash + mv;
    let mine: Vec<&AlertRow> = c.alerts.iter().filter(|x| x.object_ref == p.code || ag.is_some_and(|g| x.object_ref == g.code)).collect();
    let status = mine.iter().map(|x| x.level.as_str()).min_by_key(|l| rank(l)).unwrap_or("正常");
    let k = crate::contract::keep_of(live, cs, p.id);
    let keep = json!({"level": k.level, "text": k.text, "nav": k.nav, "drawdown": k.drawdown});
    let exec_level = mine.iter().filter(|x| x.category == "连接").map(|x| x.level.as_str()).min_by_key(|l| rank(l)).unwrap_or("正常");
    let mut exec_txt = vec![data_state.to_string()];
    if open > 0 {
        exec_txt.push(format!("{open} 笔委托未完成"));
    }
    json!({
        "code": p.code, "name": p.name, "kind": p.kind, "holder": p.holder, "custodian": p.custodian, "account": p.masked_account(), "status_text": p.status,
        "agent": ag.map(|a| json!({"code": a.code, "name": a.name, "online": ag_online, "stale": ag_stale})),
        "data_state": data_state, "last_report": acc.and_then(|a| a.last_report), "report_age": rep_age,
        "cash": round_amount(cash), "market_value": round_amount(mv), "asset": round_amount(asset), "today_pnl": round_amount(pnl), "priced": priced,
        "units": p.units, "nav_est": p.units.filter(|u| !u.is_zero()).map(|u| (asset / u).round_dp(4)),
        "positions": acc.map(|a| a.positions.len()).unwrap_or(0), "open_orders": open,
        "keep": keep,
        "custody": cs.custody.get(&p.id).map(|(d, nav, units)| json!({"date": d, "nav": nav, "units": units})),
        "risk_level": p.risk_level,
        "exec": {"level": exec_level, "text": exec_txt.join(" · ")}, "status": status,
    })
}

pub async fn overview(State(st): State<AppState>, u: User) -> R<Json<Value>> {
    let c = ctx(&st).await?;
    let live = st.live.read().await;
    let cs = st.contracts.read().await;
    let t = &st.cfg.t;
    let mut products: Vec<&ProductRow> = live.products.values().collect();
    products.sort_by(|a, b| a.code.cmp(&b.code));
    let mut ps: Vec<Value> = products.iter().map(|p| product_summary(&st, &live, &cs, &c, p)).collect();
    ps.sort_by_key(|p| rank(p["status"].as_str().unwrap_or("")));
    let mut agents: Vec<Value> = live
        .agents
        .values()
        .map(|a| {
            let age = a.last_hb.map(|h| (c.now - h).num_seconds());
            json!({
                "code": a.code, "name": a.name, "online": agent_online(t, c.now, a.last_hb), "stale": age.is_none_or(|s| s > t.stale) || !a.bridge_ok,
                "bridge_ok": a.bridge_ok, "last_hb": a.last_hb, "accounts": live.products.values().filter(|p| p.agent_id == Some(a.id)).count(),
            })
        })
        .collect();
    agents.sort_by(|a, b| a["code"].as_str().cmp(&b["code"].as_str()));
    let mine: Vec<Value> = c
        .alerts
        .iter()
        .filter(|a| a.roles.contains(&u.role) || u.role == "只读")
        .filter(|a| a.muted_until.is_none_or(|t| t <= c.now))
        .map(|a| alert_json(a, &st))
        .collect();
    let muted = c.alerts.iter().filter(|a| a.muted_until.is_some_and(|t| t > c.now)).count();
    let mut mine = mine;
    mine.sort_by_key(|a| rank(a["level"].as_str().unwrap_or("")));
    // 托管估值的新鲜度：已开始导入估值表的产品里，最新估值日早于上一交易日的有几只
    let due = crate::tradingcal::prev(crate::contract::today());
    let custody_dates: Vec<chrono::NaiveDate> = cs.custody.values().map(|x| x.0).collect();
    let custody = json!({"latest": custody_dates.iter().max(), "products": custody_dates.len(), "behind": custody_dates.iter().filter(|d| **d < due).count(), "due": due});
    let total_asset: Decimal = ps.iter().filter_map(|p| p["asset"].as_str().and_then(|s| s.parse::<Decimal>().ok())).sum();
    Ok(Json(json!({
        "now": c.now, "me": u, "agents": agents, "feed": live.feed, "products": ps, "alerts": mine,
        "all_open": c.alerts.len(), "muted": muted, "custody": custody, "total_asset": round_amount(total_asset),
    })))
}

// ---------- 委托（产品） ----------

async fn product_by_code(st: &AppState, code: &str) -> R<ProductRow> {
    st.live.read().await.products.values().find(|p| p.code == code).cloned().ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有产品 {code}")))
}

pub async fn product(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let p = product_by_code(&st, &code).await?;
    let c = ctx(&st).await?;
    // 证券资料取内存缓存（扶摇的名称、行业；通达信的 ST）
    let secs: HashMap<String, (Option<String>, Option<String>, bool)> =
        st.contracts.read().await.securities.iter().map(|(c, s)| (c.clone(), (s.name.clone(), s.industry.clone(), s.is_st == Some(true)))).collect();
    // 日终快照（收盘后每天一份，券商数据原样留痕）
    let eod: Vec<(chrono::NaiveDate, DateTime<Utc>, Value)> =
        sqlx::query_as("SELECT biz_date, reported_at, content FROM snapshot WHERE product_id = $1 AND kind = 'eod' ORDER BY biz_date DESC LIMIT 30").bind(p.id).fetch_all(&st.db).await?;
    let today_snaps: i64 = sqlx::query_scalar("SELECT count(*) FROM snapshot WHERE product_id = $1 AND kind = 'change' AND reported_at >= date_trunc('day', now() AT TIME ZONE 'Asia/Shanghai') AT TIME ZONE 'Asia/Shanghai'")
        .bind(p.id)
        .fetch_one(&st.db)
        .await?;
    let history: Vec<AlertRow> = sqlx::query_as(&format!("{ALERT_SQL} WHERE a.object_ref = $1 OR a.object_ref = (SELECT code FROM agent WHERE id = $2) ORDER BY a.opened_at DESC LIMIT 30"))
        .bind(&p.code)
        .bind(p.agent_id)
        .fetch_all(&st.db)
        .await?;
    let trade_orders = crate::trade::product_orders(&st, p.id).await?;
    let live = st.live.read().await;
    let cs = st.contracts.read().await;
    let summary = product_summary(&st, &live, &cs, &c, &p);
    let acc = live.accounts.get(&p.id);
    let mv_total: Decimal = summary["market_value"].as_str().and_then(|s| s.parse().ok()).unwrap_or_default();
    let asset_total: Decimal = summary["asset"].as_str().and_then(|s| s.parse().ok()).unwrap_or_default();
    let holdings: Vec<Value> = acc
        .map(|a| {
            a.positions
                .iter()
                .map(|pos| {
                    let q = live.quotes.get(&pos.code);
                    let px = q.map(|q| q.price).unwrap_or(pos.cost);
                    let mv = px * Decimal::from(pos.total_vol);
                    let s = secs.get(&pos.code);
                    json!({
                        "code": pos.code, "name": s.and_then(|s| s.0.clone()), "industry": s.and_then(|s| s.1.clone()), "is_st": s.is_some_and(|s| s.2),
                        "qty": pos.total_vol, "can_use": pos.can_use_vol, "cost": pos.cost, "price": px, "prev_close": q.map(|q| q.prev_close),
                        "change_pct": q.filter(|q| !q.prev_close.is_zero()).map(|q| ((q.price / q.prev_close - Decimal::ONE) * Decimal::from(100)).round_dp(2)),
                        "price_source": q.map(|q| q.source).unwrap_or("成本价"), "market_value": round_amount(mv),
                        "pnl": round_amount((px - pos.cost) * Decimal::from(pos.total_vol)),
                        "weight": if asset_total.is_zero() { Decimal::ZERO } else { (mv / asset_total * Decimal::from(100)).round_dp(2) },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let _ = mv_total;
    let orders: Vec<Value> = acc
        .map(|a| a.orders.iter().map(|o| json!({"wtbh": o.wtbh, "code": o.code, "name": secs.get(&o.code).and_then(|s| s.0.clone()), "side": match o.side() { Some(alphahelm_core::tdx::Side::Buy) => "买入", Some(_) => "卖出", None => "?" }, "status": o.status, "price": o.price, "volume": o.volume, "filled_vol": o.filled_vol, "filled_price": o.filled_price, "time": o.time, "open": o.is_open()})).collect())
        .unwrap_or_default();
    let agent = p.agent_id.and_then(|id| live.agents.get(&id)).map(|a| json!({"code": a.code, "name": a.name}));
    Ok(Json(json!({
        "summary": summary, "agent": agent, "asset": acc.and_then(|a| a.asset.clone()), "holdings": holdings, "orders": orders,
        "handle_ok": acc.map(|a| a.ok), "account_error": acc.and_then(|a| a.error.clone()),
        "eod": eod.iter().map(|(d, at, c)| json!({"date": d, "at": at, "asset": c["asset"]["Asset"], "cash": c["asset"]["Cash"], "positions": c["positions"].as_array().map_or(0, |a| a.len())})).collect::<Vec<_>>(),
        "snapshots_today": today_snaps, "trade_orders": trade_orders, "alerts": history.iter().map(|a| alert_json(a, &st)).collect::<Vec<_>>(),
        "product": {"code": p.code, "name": p.name, "kind": p.kind, "holder": p.holder, "custodian": p.custodian, "account": p.masked_account(), "units": p.units, "status": p.status, "risk_level": p.risk_level},
    })))
}

#[derive(Deserialize)]
pub struct ProductReq {
    code: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    holder: Option<String>,
    custodian: Option<String>,
    fund_account: Option<String>,
    agent_code: Option<String>,
    units: Option<Decimal>,
    status: Option<String>,
    risk_level: Option<String>,
}

async fn agent_id_of(st: &AppState, code: &Option<String>) -> R<Option<i64>> {
    match code.as_deref().filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(c) => sqlx::query_scalar("SELECT id FROM agent WHERE code = $1").bind(c).fetch_optional(&st.db).await?.map(Some).ok_or_else(|| bad(format!("没有 C 端 {c}"))),
    }
}

fn product_audit(p: &ProductRow, agent: Option<i64>) -> Value {
    json!({"code": p.code, "name": p.name, "kind": p.kind, "holder": p.holder, "custodian": p.custodian, "account": p.masked_account(), "agent_id": agent.or(p.agent_id), "units": p.units, "status": p.status, "risk_level": p.risk_level})
}

pub async fn create_product(State(st): State<AppState>, u: User, Json(r): Json<ProductReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let code = r.code.filter(|s| !s.trim().is_empty()).ok_or_else(|| bad("请填写产品代码"))?;
    let name = r.name.filter(|s| !s.trim().is_empty()).ok_or_else(|| bad("请填写产品名称"))?;
    let kind = r.kind.unwrap_or_else(|| "一对一".into());
    if !["一对一", "多人"].contains(&kind.as_str()) {
        return Err(bad("类型只能是「一对一」或「多人」"));
    }
    let acct = r.fund_account.filter(|s| !s.trim().is_empty()).ok_or_else(|| bad("请填写资金账号"))?;
    let agent = agent_id_of(&st, &r.agent_code).await?;
    sqlx::query("INSERT INTO product(code, name, kind, holder, custodian, fund_account, agent_id, units, risk_level) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(code.trim())
        .bind(name.trim())
        .bind(&kind)
        .bind(r.holder.unwrap_or_default())
        .bind(r.custodian)
        .bind(acct.trim())
        .bind(agent)
        .bind(r.units)
        .bind(r.risk_level.clone().filter(|s| !s.is_empty()))
        .execute(&st.db)
        .await?;
    st.reload_products().await?;
    let p = product_by_code(&st, code.trim()).await?;
    audit(&st, Some(u.id), &format!("product:{}", p.code), "新建", None, Some(product_audit(&p, None))).await;
    st.changed("product");
    Ok(Json(json!({"ok": true})))
}

pub async fn update_product(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<ProductReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let p = product_by_code(&st, &code).await?;
    let agent = if r.agent_code.is_some() { agent_id_of(&st, &r.agent_code).await? } else { p.agent_id };
    if let Some(k) = &r.kind {
        if !["一对一", "多人"].contains(&k.as_str()) {
            return Err(bad("类型只能是「一对一」或「多人」"));
        }
    }
    sqlx::query(
        "UPDATE product SET name = COALESCE($2, name), kind = COALESCE($3, kind), holder = COALESCE($4, holder), custodian = COALESCE($5, custodian),
         fund_account = COALESCE($6, fund_account), agent_id = $7, units = COALESCE($8, units), status = COALESCE($9, status), risk_level = COALESCE($10, risk_level) WHERE id = $1",
    )
    .bind(p.id)
    .bind(r.name)
    .bind(r.kind)
    .bind(r.holder)
    .bind(r.custodian)
    .bind(r.fund_account.filter(|s| !s.trim().is_empty()))
    .bind(agent)
    .bind(r.units)
    .bind(r.status)
    .bind(r.risk_level.clone().filter(|s| !s.is_empty()))
    .execute(&st.db)
    .await?;
    st.reload_products().await?;
    let after = product_by_code(&st, &code).await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "修改", Some(product_audit(&p, None)), Some(product_audit(&after, None))).await;
    st.changed("product");
    Ok(Json(json!({"ok": true})))
}

// ---------- 通知 ----------

pub async fn notify_status(State(st): State<AppState>, _u: User) -> Json<Value> {
    let c = &st.cfg;
    Json(json!({"dingtalk": c.dingtalk_webhook.is_some(), "keyword": c.dingtalk_keyword, "signed": c.dingtalk_secret.is_some(), "apprise": c.apprise_url.is_some(), "public_url": c.public_url}))
}

pub async fn notify_test(State(st): State<AppState>, u: User) -> R<Json<Value>> {
    u.require(&["经理", "运营", "风控"])?;
    let r = crate::notify::test(&st, &u.display_name).await;
    audit(&st, Some(u.id), "notify", "测试通知", None, Some(json!({"result": r.clone().unwrap_or_else(|e| e)}))).await;
    r.map(|m| Json(json!({"ok": true, "result": m}))).map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))
}

// ---------- C 端 ----------

pub async fn agents(State(st): State<AppState>, _u: User) -> R<Json<Value>> {
    let live = st.live.read().await;
    let now = Utc::now();
    let mut v: Vec<Value> = live.agents.values().map(|a| json!({"code": a.code, "name": a.name, "online": agent_online(&st.cfg.t, now, a.last_hb), "last_hb": a.last_hb})).collect();
    v.sort_by(|a, b| a["code"].as_str().cmp(&b["code"].as_str()));
    Ok(Json(json!(v)))
}

pub async fn agent(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let history: Vec<AlertRow> = sqlx::query_as(&format!("{ALERT_SQL} WHERE a.object_ref = $1 ORDER BY a.opened_at DESC LIMIT 30")).bind(&code).fetch_all(&st.db).await?;
    let logs: Vec<(DateTime<Utc>, String, Option<String>, String)> = sqlx::query_as(
        "SELECT l.at, l.action, l.note, a.title FROM alert_log l JOIN alert a ON a.id = l.alert_id WHERE a.object_ref = $1 ORDER BY l.id DESC LIMIT 40",
    )
    .bind(&code)
    .fetch_all(&st.db)
    .await?;
    let live = st.live.read().await;
    let now = Utc::now();
    let t = &st.cfg.t;
    let a = live.agents.values().find(|a| a.code == code).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有 C 端 {code}")))?;
    let mut accs: Vec<Value> = live
        .products
        .values()
        .filter(|p| p.agent_id == Some(a.id))
        .map(|p| {
            let acc = live.accounts.get(&p.id);
            json!({
                "code": p.code, "name": p.name, "account": p.masked_account(), "ok": acc.map(|x| x.ok), "error": acc.and_then(|x| x.error.clone()),
                "handle": acc.and_then(|x| x.handle), "last_report": acc.and_then(|x| x.last_report),
                "open_orders": acc.map(|x| x.orders.iter().filter(|o| o.is_open()).count()).unwrap_or(0),
            })
        })
        .collect();
    accs.sort_by(|x, y| x["code"].as_str().cmp(&y["code"].as_str()));
    Ok(Json(json!({
        "code": a.code, "name": a.name, "connected": a.connected, "online": agent_online(t, now, a.last_hb), "last_hb": a.last_hb,
        "hb_age": a.last_hb.map(|h| (now - h).num_seconds()), "bridge_ok": a.bridge_ok, "bridge_error": a.bridge_error, "bridge_url": a.bridge_url,
        "version": a.version, "caps": a.caps, "unknown_accounts": a.unknown_accounts, "accounts": accs,
        "alerts": history.iter().map(|x| alert_json(x, &st)).collect::<Vec<_>>(),
        "log": logs.iter().map(|(at, act, note, title)| json!({"at": at, "time": sh_time(*at), "action": act, "note": note, "title": title})).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct AgentReq {
    code: String,
    name: String,
}

pub async fn create_agent(State(st): State<AppState>, u: User, Json(r): Json<AgentReq>) -> R<Json<Value>> {
    u.require(&["经理", "交易员"])?;
    if r.code.trim().is_empty() || r.name.trim().is_empty() {
        return Err(bad("请填写编号和名称"));
    }
    let token = new_token();
    let id: i64 = sqlx::query_scalar("INSERT INTO agent(code, name, token_hash) VALUES ($1,$2,$3) RETURNING id").bind(r.code.trim()).bind(r.name.trim()).bind(sha256(&token)).fetch_one(&st.db).await?;
    st.live.write().await.agents.insert(id, crate::agent_ws::blank(id, r.code.trim().into(), r.name.trim().into()));
    audit(&st, Some(u.id), &format!("agent:{}", r.code.trim()), "新建", None, Some(json!({"code": r.code, "name": r.name}))).await;
    st.changed("agent");
    Ok(Json(json!({"ok": true, "token": token, "note": "令牌只显示这一次，请配置到 C 端的环境变量 ALPHAHELM_AGENT_TOKEN"})))
}

pub async fn rotate_agent_token(State(st): State<AppState>, u: User, Path(code): Path<String>) -> R<Json<Value>> {
    u.require(&["经理", "交易员"])?;
    let token = new_token();
    let n = sqlx::query("UPDATE agent SET token_hash = $2 WHERE code = $1").bind(&code).bind(sha256(&token)).execute(&st.db).await?.rows_affected();
    if n == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, format!("没有 C 端 {code}")));
    }
    audit(&st, Some(u.id), &format!("agent:{code}"), "更换令牌", None, None).await;
    Ok(Json(json!({"ok": true, "token": token, "note": "旧令牌已失效；新令牌只显示这一次"})))
}

// ---------- 证券、搜索 ----------

pub async fn security(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let sec = st.contracts.read().await.securities.get(&code).cloned().unwrap_or_default();
    let live = st.live.read().await;
    let q = live.quotes.get(&code);
    let mut holders: Vec<Value> = vec![];
    let mut total = Decimal::ZERO;
    for p in live.products.values() {
        let Some(acc) = live.accounts.get(&p.id) else { continue };
        let Some(pos) = acc.positions.iter().find(|x| x.code == code) else { continue };
        let px = q.map(|q| q.price).unwrap_or(pos.cost);
        let mv = px * Decimal::from(pos.total_vol);
        total += mv;
        holders.push(json!({"product": p.code, "name": p.name, "qty": pos.total_vol, "market_value": round_amount(mv)}));
    }
    holders.sort_by(|a, b| a["product"].as_str().cmp(&b["product"].as_str()));
    let qty: i64 = holders.iter().filter_map(|h| h["qty"].as_i64()).sum();
    let today = crate::contract::today();
    Ok(Json(json!({
        "code": code, "name": sec.name, "industry": sec.industry, "is_st": sec.is_st == Some(true),
        "total_shares": sec.total_shares, "held_pct": sec.total_shares.filter(|t| *t > 0).map(|t| (Decimal::from(qty) * Decimal::from(100) / Decimal::from(t)).round_dp(3)),
        "held_qty": qty, "suspended": sec.suspended, "limits": sec.limits_today(today).map(|(z, d)| json!({"zt": z, "dt": d})), "min_price": sec.min_price,
        "price": q.map(|q| q.price), "prev_close": q.map(|q| q.prev_close), "source": q.map(|q| q.source), "at": q.map(|q| q.at),
        "holders": holders, "total_value": round_amount(total),
    })))
}

#[derive(Deserialize)]
pub struct SearchQ {
    q: String,
}

pub async fn search(State(st): State<AppState>, _u: User, Query(q): Query<SearchQ>) -> R<Json<Value>> {
    let k = q.q.trim().to_lowercase();
    if k.is_empty() {
        return Ok(Json(json!([])));
    }
    // 证券主数据量小（只补齐持有和查过的证券），取全部后在内存里做代码、名称和拼音首字母匹配
    let all: Vec<(String, Option<String>)> = sqlx::query_as("SELECT code, name FROM security ORDER BY code").fetch_all(&st.db).await?;
    let hit = |text: &str, name: &str| text.to_lowercase().contains(&k) || crate::py::matches(name, &k);
    let secs: Vec<(String, Option<String>)> = all.into_iter().filter(|(c, n)| hit(&format!("{c}{}", n.as_deref().unwrap_or("")), n.as_deref().unwrap_or(""))).take(8).collect();
    let live = st.live.read().await;
    let mut out = vec![];
    for p in live.products.values() {
        if hit(&format!("{}{}{}", p.code, p.name, p.holder), &format!("{} {}", p.name, p.holder)) {
            out.push(json!({"kind": "product", "ref": p.code, "label": format!("{} {}", p.code, p.name), "sub": format!("委托 · {}", p.holder)}));
        }
    }
    {
        let cs = st.contracts.read().await;
        let mut cl: Vec<&crate::contract::ClientLive> = cs.clients.values().filter(|c| hit(&format!("{}{}", c.code, c.name), &c.name)).collect();
        cl.sort_by(|a, b| a.code.cmp(&b.code));
        for c in cl {
            out.push(json!({"kind": "client", "ref": c.code, "label": format!("{} {}", c.code, c.name), "sub": format!("客户 · {}", c.risk_level.as_deref().unwrap_or("未测评"))}));
        }
    }
    for a in live.agents.values() {
        if hit(&format!("{}{}", a.code, a.name), &a.name) {
            out.push(json!({"kind": "agent", "ref": a.code, "label": format!("{} {}", a.code, a.name), "sub": "C 端"}));
        }
    }
    for (c, n) in secs {
        out.push(json!({"kind": "security", "ref": c, "label": format!("{} {}", n.clone().unwrap_or_default(), c), "sub": "证券"}));
    }
    out.truncate(12);
    Ok(Json(json!(out)))
}

// ---------- 预警 ----------

pub async fn alert_detail(State(st): State<AppState>, _u: User, Path(id): Path<i64>) -> R<Json<Value>> {
    let a: AlertRow = sqlx::query_as(&format!("{ALERT_SQL} WHERE a.id = $1")).bind(id).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "没有这条预警".into()))?;
    let logs: Vec<(DateTime<Utc>, String, Option<String>, Option<String>)> =
        sqlx::query_as("SELECT l.at, l.action, l.note, u.display_name FROM alert_log l LEFT JOIN app_user u ON u.id = l.user_id WHERE l.alert_id = $1 ORDER BY l.id").bind(id).fetch_all(&st.db).await?;
    let mut v = alert_json(&a, &st);
    v["log"] = json!(logs.iter().map(|(at, act, note, by)| json!({"at": at, "time": sh_time(*at), "action": act, "note": note, "by": by})).collect::<Vec<_>>());
    Ok(Json(v))
}

pub async fn claim_alert(State(st): State<AppState>, u: User, Path(id): Path<i64>) -> R<Json<Value>> {
    if u.role == "只读" {
        return Err(ApiError(StatusCode::FORBIDDEN, "只读角色不能认领".into()));
    }
    let n = sqlx::query("UPDATE alert SET status = '已认领', claimed_by = $2, claimed_at = now() WHERE id = $1 AND status = '打开'").bind(id).bind(u.id).execute(&st.db).await?.rows_affected();
    if n == 0 {
        return Err(bad("这条预警已被认领或已关闭"));
    }
    sqlx::query("INSERT INTO alert_log(alert_id, action, note, user_id) VALUES ($1,'认领','升级计时停止',$2)").bind(id).bind(u.id).execute(&st.db).await?;
    st.changed("alert");
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct CloseReq {
    note: String,
}

pub async fn close_alert(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<CloseReq>) -> R<Json<Value>> {
    if u.role == "只读" {
        return Err(ApiError(StatusCode::FORBIDDEN, "只读角色不能关闭预警".into()));
    }
    let a: Option<(String, String)> = sqlx::query_as("SELECT rule, level FROM alert WHERE id = $1 AND status <> '已关闭'").bind(id).fetch_optional(&st.db).await?;
    let Some((rule, _level)) = a else { return Err(bad("这条预警已关闭")) };
    if crate::monitor::is_system_rule(&rule) {
        return Err(bad("这类预警由系统核验关闭：问题消失后会自动关闭"));
    }
    if r.note.trim().is_empty() {
        return Err(bad("请写明关闭原因"));
    }
    sqlx::query("UPDATE alert SET status = '已关闭', closed_at = now(), close_reason = $2 WHERE id = $1").bind(id).bind(r.note.trim()).execute(&st.db).await?;
    sqlx::query("INSERT INTO alert_log(alert_id, action, note, user_id) VALUES ($1,'人工关闭',$2,$3)").bind(id).bind(r.note.trim()).bind(u.id).execute(&st.db).await?;
    st.changed("alert");
    Ok(Json(json!({"ok": true})))
}

// ---------- 用户 ----------

pub async fn users(State(st): State<AppState>, u: User) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let rows: Vec<(i64, String, String, String, bool, Option<DateTime<Utc>>)> = sqlx::query_as("SELECT id, username, display_name, role, active, locked_until FROM app_user ORDER BY id").fetch_all(&st.db).await?;
    Ok(Json(json!(rows.iter().map(|r| json!({"id": r.0, "username": r.1, "display_name": r.2, "role": r.3, "active": r.4, "locked_until": r.5.filter(|t| *t > Utc::now())})).collect::<Vec<_>>())))
}

#[derive(Deserialize)]
pub struct UserReq {
    username: Option<String>,
    display_name: Option<String>,
    role: Option<String>,
    password: Option<String>,
    active: Option<bool>,
    unlock: Option<bool>,
}

pub async fn create_user(State(st): State<AppState>, u: User, Json(r): Json<UserReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let (Some(un), Some(dn), Some(role), Some(pw)) = (r.username, r.display_name, r.role, r.password) else { return Err(bad("请填写用户名、显示名、角色和初始密码")) };
    if !ROLES.contains(&role.as_str()) {
        return Err(bad("角色只能是经理、风控、交易员、运营或只读"));
    }
    if pw.chars().count() < 10 {
        return Err(bad("密码至少 10 位"));
    }
    sqlx::query("INSERT INTO app_user(username, display_name, role, password_hash) VALUES ($1,$2,$3,$4)").bind(&un).bind(&dn).bind(&role).bind(hash_password(&pw)?).execute(&st.db).await?;
    audit(&st, Some(u.id), &format!("user:{un}"), "新建", None, Some(json!({"username": un, "display_name": dn, "role": role}))).await;
    Ok(Json(json!({"ok": true})))
}

pub async fn update_user(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<UserReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    if let Some(role) = &r.role {
        if !ROLES.contains(&role.as_str()) {
            return Err(bad("角色只能是经理、风控、交易员、运营或只读"));
        }
    }
    let before: Option<(String, String, bool)> = sqlx::query_as("SELECT display_name, role, active FROM app_user WHERE id = $1").bind(id).fetch_optional(&st.db).await?;
    let Some(before) = before else { return Err(ApiError(StatusCode::NOT_FOUND, "没有这个用户".into())) };
    let hash = match r.password.filter(|p| !p.is_empty()) {
        Some(p) if p.chars().count() < 10 => return Err(bad("密码至少 10 位")),
        Some(p) => Some(hash_password(&p)?),
        None => None,
    };
    sqlx::query("UPDATE app_user SET display_name = COALESCE($2, display_name), role = COALESCE($3, role), active = COALESCE($4, active), password_hash = COALESCE($5, password_hash) WHERE id = $1")
        .bind(id)
        .bind(&r.display_name)
        .bind(&r.role)
        .bind(r.active)
        .bind(&hash)
        .execute(&st.db)
        .await?;
    if r.active == Some(false) || hash.is_some() {
        sqlx::query("DELETE FROM session WHERE user_id = $1").bind(id).execute(&st.db).await?;
    }
    if hash.is_some() || r.unlock == Some(true) {
        sqlx::query("UPDATE app_user SET failed_logins = 0, locked_until = NULL WHERE id = $1").bind(id).execute(&st.db).await?;
    }
    audit(&st, Some(u.id), &format!("user:{id}"), "修改", Some(json!({"display_name": before.0, "role": before.1, "active": before.2})), Some(json!({"display_name": r.display_name, "role": r.role, "active": r.active, "password_changed": hash.is_some(), "unlock": r.unlock}))).await;
    Ok(Json(json!({"ok": true})))
}

pub async fn audit_list(State(st): State<AppState>, u: User) -> R<Json<Value>> {
    u.require(&["经理", "风控"])?;
    let rows: Vec<(DateTime<Utc>, Option<String>, String, String, Option<Value>, Option<Value>)> =
        sqlx::query_as("SELECT a.at, u.display_name, a.object, a.action, a.before, a.after FROM audit_log a LEFT JOIN app_user u ON u.id = a.user_id ORDER BY a.id DESC LIMIT 200").fetch_all(&st.db).await?;
    Ok(Json(json!(rows.iter().map(|r| json!({"at": r.0, "by": r.1, "object": r.2, "action": r.3, "before": r.4, "after": r.5})).collect::<Vec<_>>())))
}

// ---------- 推送 ----------

pub async fn events(State(st): State<AppState>, _u: User) -> Sse<impl Stream<Item = Result<Event, std::convert::Infallible>>> {
    let rx = st.events.subscribe();
    let s = BroadcastStream::new(rx).filter_map(|m| m.ok()).map(|what| Ok(Event::default().event("changed").data(what)));
    Sse::new(s).keep_alive(KeepAlive::default())
}
