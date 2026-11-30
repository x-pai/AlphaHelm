//! 第 3 阶段：预览 → 确认 → 审批 → 下发 → 跟踪，以及执行预警。口径见 docs/30-第3阶段实施.md。
//!
//! - 预览不落库，存在内存里 10 分钟；确认时按预览（可改数量、可取消某份委托）重新编译并检查，不信任浏览器传来的结果。
//! - 下发：签名指令发给所在 C 端，C 端调用 order_stock(notify=1)，交易员在通达信里确认。
//! - 跟踪：按（证券、方向、数量、价格、时间）匹配委托号；成交进度 = max（委托成交量，持仓相对下发时的变化）。

use crate::auth::{audit, bad, ApiError, User};
use crate::contract::{book_of, thousands, today, yuan, Contracts};
use crate::monitor::{agent_online, Desired};
use crate::state::{AppState, Live};
use alphahelm_core::compile::{self, AccountIn, ExplicitOrder, Plan, SecMeta, Target};
use alphahelm_core::protocol::{sign, CancelCmd, OrderCmd, ServerMsg};
use alphahelm_core::risk::{CheckResult, TradeSide};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};

type R<T> = Result<T, ApiError>;

pub const OPEN: [&str; 6] = ["待审批", "待下发", "暂存", "已下发", "已报", "部分成交"];

fn side_str(s: TradeSide) -> &'static str {
    match s {
        TradeSide::Buy => "buy",
        TradeSide::Sell => "sell",
    }
}
fn side_label(s: &str) -> &'static str {
    if s == "sell" {
        "卖出"
    } else {
        "买入"
    }
}

/// 一份委托的编译输入：券商持仓 + Mandate + 证券资料 + 已有未完成订单
fn account_in(live: &Live, c: &Contracts, pid: i64, busy: &BTreeSet<String>) -> Result<AccountIn, String> {
    let p = live.products.get(&pid).ok_or("没有这只产品")?;
    let book = book_of(live, c, pid).ok_or_else(|| format!("{} 还没有券商数据", p.code))?;
    let rules = c.mandates.get(&pid).map(|m| m.rules.clone()).ok_or_else(|| format!("{} 没有生效的 Mandate，不能交易", p.code))?;
    let t = today();
    let mut secs = HashMap::new();
    let codes: BTreeSet<String> = book.positions.iter().map(|x| x.code.clone()).chain(c.securities.keys().cloned()).collect();
    for code in codes {
        let s = c.securities.get(&code).cloned().unwrap_or_default();
        let (zt, dt) = s.limits_today(t).map_or((None, None), |(z, d)| (Some(z), Some(d)));
        let price = live.quotes.get(&code).map(|q| q.price).filter(|x| *x > Decimal::ZERO).or_else(|| book.positions.iter().find(|x| x.code == code).map(|x| x.price));
        secs.insert(code, SecMeta { industry: s.industry, is_st: s.is_st, zt, dt, tick: s.min_price, suspended: s.suspended == Some(true), price });
    }
    let f = c.follow.get(&pid).cloned().unwrap_or_default();
    Ok(AccountIn { product: p.code.clone(), book, rules, locked: f.locked.into_iter().collect(), excluded: f.excluded.into_iter().collect(), busy: busy.clone(), secs })
}

async fn busy_codes(st: &AppState) -> R<HashMap<i64, BTreeSet<String>>> {
    let rows: Vec<(i64, String)> = sqlx::query_as("SELECT product_id, code FROM product_order WHERE status = ANY($1)").bind(&OPEN[..]).fetch_all(&st.db).await?;
    let mut m: HashMap<i64, BTreeSet<String>> = HashMap::new();
    for (p, c) in rows {
        m.entry(p).or_default().insert(c);
    }
    Ok(m)
}

// ---------- 预览 ----------

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Item {
    pub product: String,
    pub target: Target,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewReq {
    /// 模型调仓 / 减仓 / 卖出 / 预案 / 经理判断
    kind: String,
    /// 指令原文，如「减仓 进取 30%」
    instruction: String,
    items: Vec<Item>,
}

#[derive(Clone)]
struct Preview {
    user: i64,
    at: DateTime<Utc>,
    code: String,
    kind: String,
    instruction: String,
    items: Vec<Item>,
}

fn previews() -> &'static Mutex<HashMap<String, Preview>> {
    static P: OnceLock<Mutex<HashMap<String, Preview>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

fn plan_json(live: &Live, c: &Contracts, plan: &Plan, t: &crate::config::Thresholds, now: DateTime<Utc>) -> Value {
    let p = live.products.values().find(|p| p.code == plan.product);
    let ag = p.and_then(|p| p.agent_id).and_then(|id| live.agents.get(&id));
    let online = ag.is_some_and(|a| agent_online(t, now, a.last_hb) && a.bridge_ok);
    let names = |code: &str| c.securities.get(code).and_then(|s| s.name.clone());
    json!({
        "product": plan.product, "name": p.map(|p| p.name.clone()),
        "agent": ag.map(|a| json!({"code": a.code, "online": online})),
        "warning": if online { Value::Null } else { json!("所在 C 端断线或接口桥不可用：订单会暂存，恢复后由交易员决定是否下发") },
        "cash": plan.cash, "cash_after": plan.cash_after,
        "orders": plan.orders.iter().map(|o| json!({"code": o.code, "name": names(&o.code), "side": side_label(side_str(o.side)), "qty": o.qty, "price": o.price, "amount": o.amount, "result": o.result, "checks": o.checks, "notes": o.notes})).collect::<Vec<_>>(),
        "skipped": plan.skipped.iter().map(|s| json!({"code": s.code, "name": names(&s.code), "reason": s.reason})).collect::<Vec<_>>(),
    })
}

fn compile_all(live: &Live, c: &Contracts, items: &[Item], busy: &HashMap<i64, BTreeSet<String>>) -> Result<Vec<Plan>, String> {
    let mut plans = vec![];
    for it in items {
        let pid = live.products.values().find(|p| p.code == it.product).map(|p| p.id).ok_or_else(|| format!("没有产品 {}", it.product))?;
        let a = account_in(live, c, pid, busy.get(&pid).unwrap_or(&BTreeSet::new()))?;
        plans.push(compile::compile(&a, &it.target));
    }
    Ok(plans)
}

fn summary(plans: &[Plan]) -> (bool, bool, usize) {
    let orders: Vec<_> = plans.iter().flat_map(|p| &p.orders).collect();
    let reduces = !orders.is_empty() && orders.iter().all(|o| o.side == TradeSide::Sell);
    let release = orders.iter().any(|o| o.result == CheckResult::NeedRelease);
    (reduces, release, orders.len())
}

pub async fn preview(State(st): State<AppState>, u: User, Json(r): Json<PreviewReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    if r.items.is_empty() {
        return Err(bad("没有选择委托"));
    }
    let busy = busy_codes(&st).await?;
    let now = Utc::now();
    let (plans, body) = {
        let live = st.live.read().await;
        let c = st.contracts.read().await;
        let plans = compile_all(&live, &c, &r.items, &busy).map_err(bad)?;
        let body: Vec<Value> = plans.iter().map(|p| plan_json(&live, &c, p, &st.cfg.t, now)).collect();
        (plans, body)
    };
    let (reduces, release, n) = summary(&plans);
    let id = crate::auth::new_token()[..16].to_string();
    let code = format!("{:04}", (now.timestamp_subsec_nanos() / 7 + now.timestamp() as u32) % 10000);
    {
        let mut m = previews().lock().unwrap();
        m.retain(|_, p| (now - p.at).num_minutes() < 10);
        m.insert(id.clone(), Preview { user: u.id, at: now, code: code.clone(), kind: r.kind.clone(), instruction: r.instruction.clone(), items: r.items.clone() });
    }
    let amount: Decimal = plans.iter().flat_map(|p| &p.orders).map(|o| o.amount).sum();
    Ok(Json(json!({
        "preview_id": id, "confirm_code": code, "kind": r.kind, "instruction": r.instruction,
        "reduces_risk": reduces, "needs_release": release, "orders": n, "amount": amount,
        "approval": if reduces { "降风险：经理确认后立即下发，风控事后复核" } else if release { "含「需放行」项：经理确认后，还要风控放行才下发" } else { "经理确认后下发" },
        "plans": body,
    })))
}

#[derive(Deserialize)]
pub struct EditOrder {
    code: String,
    side: TradeSide,
    qty: i64,
}

#[derive(Deserialize)]
pub struct ConfirmReq {
    preview_id: String,
    confirm_code: String,
    reason: String,
    #[serde(default)]
    exit_condition: String,
    /// 不下单的委托
    #[serde(default)]
    exclude: Vec<String>,
    /// 改过数量的委托：该委托的全部订单（数量为 0 表示去掉这笔）
    #[serde(default)]
    edits: BTreeMap<String, Vec<EditOrder>>,
}

pub async fn confirm(State(st): State<AppState>, u: User, Json(r): Json<ConfirmReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let pv = previews().lock().unwrap().get(&r.preview_id).cloned().ok_or_else(|| bad("预览已过期（10 分钟），请重新预览"))?;
    if pv.user != u.id {
        return Err(bad("只能确认自己发起的预览"));
    }
    if r.confirm_code.trim() != pv.code {
        return Err(bad("确认码不对"));
    }
    if r.reason.trim().is_empty() {
        return Err(bad("请写明决策理由"));
    }
    // 按预览重新编译：改过数量的委托改用指定订单，再检查一遍
    let items: Vec<Item> = pv
        .items
        .iter()
        .filter(|it| !r.exclude.contains(&it.product))
        .map(|it| match r.edits.get(&it.product) {
            Some(es) => Item { product: it.product.clone(), target: Target::Explicit { orders: es.iter().filter(|e| e.qty > 0).map(|e| ExplicitOrder { code: e.code.clone(), side: e.side, qty: e.qty }).collect() } },
            None => it.clone(),
        })
        .collect();
    let busy = busy_codes(&st).await?;
    let plans = {
        let live = st.live.read().await;
        let c = st.contracts.read().await;
        compile_all(&live, &c, &items, &busy).map_err(bad)?
    };
    let (reduces, release, n) = summary(&plans);
    if n == 0 {
        return Err(bad("没有可下的订单"));
    }
    let pids: HashMap<String, (i64, Option<i64>)> = st.live.read().await.products.values().map(|p| (p.code.clone(), (p.id, p.agent_id))).collect();
    // 决策时的价格（复盘「判断」用）：现价，没有行情用订单限价
    let prices: BTreeMap<String, Decimal> = {
        let live = st.live.read().await;
        plans.iter().flat_map(|p| &p.orders).map(|o| (o.code.clone(), live.quotes.get(&o.code).map(|q| q.price).filter(|x| *x > Decimal::ZERO).unwrap_or(o.price))).collect()
    };
    let mut tx = st.db.begin().await?;
    let seq: i64 = sqlx::query_scalar("SELECT count(*) + 1 FROM decision WHERE created_at >= date_trunc('day', now() AT TIME ZONE 'Asia/Shanghai') AT TIME ZONE 'Asia/Shanghai'").fetch_one(&mut *tx).await?;
    let dcode = format!("D{}-{seq:03}", today().format("%Y%m%d"));
    let status = if release { "待放行" } else { "已批准" };
    let did: i64 = sqlx::query_scalar(
        "INSERT INTO decision(code, kind, instruction, reason, exit_condition, reduces_risk, needs_release, status, created_by, prices, review_due) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
    )
    .bind(&dcode)
    .bind(&pv.kind)
    .bind(&pv.instruction)
    .bind(r.reason.trim())
    .bind(r.exit_condition.trim())
    .bind(reduces)
    .bind(release)
    .bind(status)
    .bind(u.id)
    .bind(json!(prices.iter().map(|(k, v)| (k.clone(), json!(v.to_string()))).collect::<serde_json::Map<_, _>>()))
    .bind(crate::tradingcal::add(today(), 20))
    .fetch_one(&mut *tx)
    .await?;
    // 母单：同一证券同一方向合并；分配规则在下单前锁定
    let mut blocks: BTreeMap<(String, &str), i64> = BTreeMap::new();
    for p in &plans {
        for o in &p.orders {
            *blocks.entry((o.code.clone(), side_str(o.side))).or_default() += o.qty;
        }
    }
    let mut block_ids = HashMap::new();
    for ((code, side), total) in &blocks {
        let bid: i64 = sqlx::query_scalar("INSERT INTO block_order(decision_id, code, side, total_qty, rule) VALUES ($1,$2,$3,$4,$5) RETURNING id")
            .bind(did)
            .bind(code)
            .bind(side)
            .bind(total)
            .bind("按各委托编译出的目标数量分配（下单前锁定）")
            .fetch_one(&mut *tx)
            .await?;
        block_ids.insert((code.clone(), *side), bid);
    }
    for p in &plans {
        let (pid, agent) = pids[&p.product];
        for o in &p.orders {
            let s = side_str(o.side);
            sqlx::query(
                "INSERT INTO product_order(decision_id, block_id, product_id, agent_id, code, side, qty, price, result, checks, notes, status) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
            )
            .bind(did)
            .bind(block_ids[&(o.code.clone(), s)])
            .bind(pid)
            .bind(agent)
            .bind(&o.code)
            .bind(s)
            .bind(o.qty)
            .bind(o.price)
            .bind(serde_json::to_value(o.result).unwrap_or_default().as_str().unwrap_or("").to_string())
            .bind(serde_json::to_value(&o.checks).unwrap_or_default())
            .bind(json!(o.notes))
            .bind(if release { "待审批" } else { "待下发" })
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query("INSERT INTO trade_event(decision_id, action, note, user_id) VALUES ($1,'确认',$2,$3)")
        .bind(did)
        .bind(format!("{}：{} 份委托、{n} 笔订单；{}", pv.instruction, plans.iter().filter(|p| !p.orders.is_empty()).count(), if reduces { "降风险，风控事后复核" } else if release { "等风控放行" } else { "直接下发" }))
        .bind(u.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    previews().lock().unwrap().remove(&r.preview_id);
    audit(&st, Some(u.id), &format!("decision:{dcode}"), "确认交易", None, Some(json!({"instruction": pv.instruction, "reason": r.reason, "orders": n, "reduces_risk": reduces, "needs_release": release}))).await;
    st.changed("trade");
    Ok(Json(json!({"ok": true, "decision": dcode, "status": status})))
}

async fn decision_id(st: &AppState, code: &str) -> R<(i64, String, bool)> {
    sqlx::query_as("SELECT id, status, reduces_risk FROM decision WHERE code = $1").bind(code).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有决策 {code}")))
}

async fn event(st: &AppState, did: i64, oid: Option<i64>, action: &str, note: &str, user: Option<i64>) -> anyhow::Result<()> {
    sqlx::query("INSERT INTO trade_event(decision_id, order_id, action, note, user_id) VALUES ($1,$2,$3,$4,$5)").bind(did).bind(oid).bind(action).bind(note).bind(user).execute(&st.db).await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct NoteReq {
    #[serde(default)]
    note: String,
}

/// 风控放行（含「需放行」项的决策）
pub async fn release(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<NoteReq>) -> R<Json<Value>> {
    u.require(&["风控"])?;
    let (did, status, _) = decision_id(&st, &code).await?;
    if status != "待放行" {
        return Err(bad(format!("决策状态是「{status}」，不需要放行")));
    }
    if r.note.trim().is_empty() {
        return Err(bad("请写明放行理由"));
    }
    sqlx::query("UPDATE decision SET status = '已批准', released_by = $2, released_at = now() WHERE id = $1").bind(did).bind(u.id).execute(&st.db).await?;
    sqlx::query("UPDATE product_order SET status = '待下发', updated_at = now() WHERE decision_id = $1 AND status = '待审批'").bind(did).execute(&st.db).await?;
    event(&st, did, None, "风控放行", r.note.trim(), Some(u.id)).await?;
    audit(&st, Some(u.id), &format!("decision:{code}"), "风控放行", None, Some(json!({"note": r.note}))).await;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

/// 降风险快道的事后复核
pub async fn review(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<NoteReq>) -> R<Json<Value>> {
    u.require(&["风控"])?;
    let (did, _, reduces) = decision_id(&st, &code).await?;
    if !reduces {
        return Err(bad("只有降风险决策需要事后复核"));
    }
    if r.note.trim().is_empty() {
        return Err(bad("请写明复核意见"));
    }
    let n = sqlx::query("UPDATE decision SET reviewed_by = $2, reviewed_at = now(), review_note = $3 WHERE id = $1 AND reviewed_at IS NULL").bind(did).bind(u.id).bind(r.note.trim()).execute(&st.db).await?.rows_affected();
    if n == 0 {
        return Err(bad("已经复核过"));
    }
    event(&st, did, None, "风控复核", r.note.trim(), Some(u.id)).await?;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

/// 撤销决策：未下发的订单作废；已报的发撤单指令
pub async fn cancel_decision(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<NoteReq>) -> R<Json<Value>> {
    u.require(&["经理", "交易员"])?;
    let (did, _, _) = decision_id(&st, &code).await?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM product_order WHERE decision_id = $1 AND status = ANY($2)").bind(did).bind(&OPEN[..]).fetch_all(&st.db).await?;
    let mut msgs = vec![];
    for id in ids {
        msgs.push(cancel_one(&st, id, Some(u.id), &r.note).await.unwrap_or_else(|e| e.1));
    }
    sqlx::query("UPDATE decision SET status = '已取消' WHERE id = $1 AND NOT EXISTS (SELECT 1 FROM product_order WHERE decision_id = $1 AND status IN ('已下发','已报','部分成交','全部成交','部成已撤'))").bind(did).execute(&st.db).await?;
    event(&st, did, None, "撤销", r.note.trim(), Some(u.id)).await?;
    st.changed("trade");
    Ok(Json(json!({"ok": true, "results": msgs})))
}

pub async fn cancel_order(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<NoteReq>) -> R<Json<Value>> {
    u.require(&["经理", "交易员"])?;
    let m = cancel_one(&st, id, Some(u.id), &r.note).await?;
    st.changed("trade");
    Ok(Json(json!({"ok": true, "result": m})))
}

async fn cancel_one(st: &AppState, id: i64, user: Option<i64>, note: &str) -> R<String> {
    let row: Option<(i64, String, i64, Option<i64>, String, Option<String>)> =
        sqlx::query_as("SELECT decision_id, status, product_id, agent_id, code, wtbh FROM product_order WHERE id = $1").bind(id).fetch_optional(&st.db).await?;
    let Some((did, status, pid, agent, code, wtbh)) = row else { return Err(ApiError(StatusCode::NOT_FOUND, "没有这笔订单".into())) };
    match status.as_str() {
        "待审批" | "待下发" | "暂存" => {
            sqlx::query("UPDATE product_order SET status = '已作废', done_at = now(), updated_at = now() WHERE id = $1").bind(id).execute(&st.db).await?;
            event(st, did, Some(id), "作废", note, user).await?;
            Ok("未下发，已作废".into())
        }
        "被拒" => {
            sqlx::query("UPDATE product_order SET status = '已作废', updated_at = now() WHERE id = $1").bind(id).execute(&st.db).await?;
            event(st, did, Some(id), "作废", &format!("确认被拒：{note}"), user).await?;
            Ok("被拒的订单已作废".into())
        }
        "已下发" => Err(bad("还在等交易员在通达信里确认：请在通达信里拒绝这笔委托；确认后可以撤单")),
        "已报" | "部分成交" => {
            let wtbh = wtbh.ok_or_else(|| bad("还没有委托号，不能撤单"))?;
            let agent = agent.ok_or_else(|| bad("产品没有绑定 C 端"))?;
            let account: String = sqlx::query_scalar("SELECT fund_account FROM product WHERE id = $1").bind(pid).fetch_one(&st.db).await?;
            let key: String = sqlx::query_scalar("SELECT token_hash FROM agent WHERE id = $1").bind(agent).fetch_one(&st.db).await?;
            let cmd = CancelCmd { cmd_id: format!("x{id}-{}", Utc::now().timestamp_millis()), account, code, wtbh, expires_at: Utc::now().timestamp_millis() + 60_000 };
            let sig = sign(&key, &cmd);
            let tx = st.agent_tx.read().await.get(&agent).cloned().ok_or_else(|| bad("所在 C 端不在线，不能撤单"))?;
            tx.send(ServerMsg::Cancel { cmd, sig }).await.map_err(|_| bad("C 端连接已断开"))?;
            event(st, did, Some(id), "撤单指令", note, user).await?;
            Ok("撤单指令已发出".into())
        }
        s => Err(bad(format!("订单状态是「{s}」，不能撤销"))),
    }
}

/// 暂存的订单（C 端断线期间）：交易员选择重新下发
pub async fn redispatch(State(st): State<AppState>, u: User, Path(id): Path<i64>) -> R<Json<Value>> {
    u.require(&["经理", "交易员"])?;
    let n = sqlx::query("UPDATE product_order SET status = '待下发', updated_at = now() WHERE id = $1 AND status = '暂存'").bind(id).execute(&st.db).await?.rows_affected();
    if n == 0 {
        return Err(bad("只有暂存的订单可以重新下发"));
    }
    let did: i64 = sqlx::query_scalar("SELECT decision_id FROM product_order WHERE id = $1").bind(id).fetch_one(&st.db).await?;
    event(&st, did, Some(id), "重新下发", "C 端恢复后由交易员选择重新下发", Some(u.id)).await?;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct AttributeReq {
    code: String,
    qty: i64,
    reason: String,
}

/// 未经系统决策的持仓变化：补录理由
pub async fn attribute(State(st): State<AppState>, u: User, Path(product): Path<String>, Json(r): Json<AttributeReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    if r.reason.trim().is_empty() || r.qty == 0 {
        return Err(bad("请填写数量和理由"));
    }
    let pid: i64 = sqlx::query_scalar("SELECT id FROM product WHERE code = $1").bind(&product).fetch_optional(&st.db).await?.ok_or_else(|| bad("没有这只产品"))?;
    sqlx::query("INSERT INTO attribution(product_id, biz_date, code, qty, reason, created_by) VALUES ($1,$2,$3,$4,$5,$6)").bind(pid).bind(today()).bind(&r.code).bind(r.qty).bind(r.reason.trim()).bind(u.id).execute(&st.db).await?;
    audit(&st, Some(u.id), &format!("product:{product}"), "补录交易理由", None, Some(json!({"code": r.code, "qty": r.qty, "reason": r.reason}))).await;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

// ---------- 查询 ----------

#[derive(sqlx::FromRow, Serialize, Clone)]
pub struct OrderRow {
    pub id: i64,
    pub decision_id: i64,
    pub product_id: i64,
    pub agent_id: Option<i64>,
    pub code: String,
    pub side: String,
    pub qty: i64,
    pub price: Decimal,
    pub result: String,
    pub checks: Value,
    pub notes: Value,
    pub status: String,
    pub cmd_id: Option<String>,
    pub dispatched_at: Option<DateTime<Utc>>,
    pub ack_value: Option<i32>,
    pub ack_msg: Option<String>,
    pub wtbh: Option<String>,
    pub matched_at: Option<DateTime<Utc>>,
    pub base_qty: Option<i64>,
    pub filled: i64,
    pub done_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

const ORDER_SQL: &str = "SELECT id, decision_id, product_id, agent_id, code, side, qty, price, result, checks, notes, status, cmd_id, dispatched_at, ack_value, ack_msg, wtbh, matched_at, base_qty, filled, done_at, created_at FROM product_order";

#[derive(sqlx::FromRow, Serialize, Clone)]
pub struct DecisionRow {
    pub id: i64,
    pub code: String,
    pub kind: String,
    pub instruction: String,
    pub reason: String,
    pub exit_condition: String,
    pub reduces_risk: bool,
    pub needs_release: bool,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub by: Option<String>,
    pub released_at: Option<DateTime<Utc>>,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_note: Option<String>,
    pub closed_note: Option<String>,
}

const DECISION_SQL: &str = "SELECT d.id, d.code, d.kind, d.instruction, d.reason, d.exit_condition, d.reduces_risk, d.needs_release, d.status, d.created_at, u.display_name AS by, d.released_at, d.reviewed_at, d.review_note, d.closed_note FROM decision d LEFT JOIN app_user u ON u.id = d.created_by";

fn order_json(o: &OrderRow, products: &HashMap<i64, String>, c: &Contracts) -> Value {
    let mut v = serde_json::to_value(o).unwrap_or_default();
    v["product"] = json!(products.get(&o.product_id));
    v["name"] = json!(c.securities.get(&o.code).and_then(|s| s.name.clone()));
    v["side_label"] = json!(side_label(&o.side));
    v
}

fn progress(orders: &[OrderRow]) -> Value {
    let live: Vec<&OrderRow> = orders.iter().filter(|o| !["已作废", "被拒"].contains(&o.status.as_str())).collect();
    let q: i64 = live.iter().map(|o| o.qty).sum();
    let f: i64 = live.iter().map(|o| o.filled).sum();
    json!({"qty": q, "filled": f, "pct": if q > 0 { (Decimal::from(f) * Decimal::from(100) / Decimal::from(q)).round_dp(1) } else { Decimal::ZERO }, "open": orders.iter().filter(|o| OPEN.contains(&o.status.as_str())).count()})
}

pub async fn decisions(State(st): State<AppState>, _u: User) -> R<Json<Value>> {
    let ds: Vec<DecisionRow> = sqlx::query_as(&format!("{DECISION_SQL} ORDER BY d.id DESC LIMIT 50")).fetch_all(&st.db).await?;
    let ids: Vec<i64> = ds.iter().map(|d| d.id).collect();
    let orders: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE decision_id = ANY($1)")).bind(&ids).fetch_all(&st.db).await?;
    Ok(Json(json!(ds.iter().map(|d| {
        let os: Vec<OrderRow> = orders.iter().filter(|o| o.decision_id == d.id).cloned().collect();
        let mut v = serde_json::to_value(d).unwrap_or_default();
        v["progress"] = progress(&os);
        v["products"] = json!(os.iter().map(|o| o.product_id).collect::<BTreeSet<_>>().len());
        v
    }).collect::<Vec<_>>())))
}

pub async fn decision(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let d: DecisionRow = sqlx::query_as(&format!("{DECISION_SQL} WHERE d.code = $1")).bind(&code).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有决策 {code}")))?;
    let orders: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE decision_id = $1 ORDER BY product_id, side DESC, code")).bind(d.id).fetch_all(&st.db).await?;
    let events: Vec<(DateTime<Utc>, Option<i64>, String, String, Option<String>)> =
        sqlx::query_as("SELECT e.at, e.order_id, e.action, e.note, u.display_name FROM trade_event e LEFT JOIN app_user u ON u.id = e.user_id WHERE e.decision_id = $1 ORDER BY e.id").bind(d.id).fetch_all(&st.db).await?;
    let blocks: Vec<(String, String, i64, String)> = sqlx::query_as("SELECT code, side, total_qty, rule FROM block_order WHERE decision_id = $1 ORDER BY id").bind(d.id).fetch_all(&st.db).await?;
    let products: HashMap<i64, String> = st.live.read().await.products.values().map(|p| (p.id, p.code.clone())).collect();
    let c = st.contracts.read().await;
    // 按委托的完成率，以及母单下各委托的成交情况
    let mut by_product: BTreeMap<String, Vec<OrderRow>> = BTreeMap::new();
    for o in &orders {
        by_product.entry(products.get(&o.product_id).cloned().unwrap_or_default()).or_default().push(o.clone());
    }
    Ok(Json(json!({
        "decision": d,
        "progress": progress(&orders),
        "by_product": by_product.iter().map(|(p, os)| json!({"product": p, "progress": progress(os)})).collect::<Vec<_>>(),
        "blocks": blocks.iter().map(|b| json!({"code": b.0, "name": c.securities.get(&b.0).and_then(|s| s.name.clone()), "side": side_label(&b.1), "total": b.2, "rule": b.3})).collect::<Vec<_>>(),
        "orders": orders.iter().map(|o| order_json(o, &products, &c)).collect::<Vec<_>>(),
        "events": events.iter().map(|e| json!({"at": e.0, "order_id": e.1, "action": e.2, "note": e.3, "by": e.4})).collect::<Vec<_>>(),
    })))
}

pub async fn product_orders(st: &AppState, pid: i64) -> anyhow::Result<Vec<Value>> {
    let orders: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE product_id = $1 AND (status = ANY($2) OR created_at > now() - interval '3 days') ORDER BY id DESC LIMIT 50")).bind(pid).bind(&OPEN[..]).fetch_all(&st.db).await?;
    let dcodes: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>("SELECT id, code FROM decision WHERE id = ANY($1)").bind(orders.iter().map(|o| o.decision_id).collect::<Vec<_>>()).fetch_all(&st.db).await?.into_iter().collect();
    let products: HashMap<i64, String> = st.live.read().await.products.values().map(|p| (p.id, p.code.clone())).collect();
    let c = st.contracts.read().await;
    Ok(orders
        .iter()
        .map(|o| {
            let mut v = order_json(o, &products, &c);
            v["decision"] = json!(dcodes.get(&o.decision_id));
            v
        })
        .collect())
}

// ---------- 下发与跟踪（监控每秒调用） ----------

/// 下单回执
pub async fn on_ack(st: &AppState, cmd_id: &str, ok: bool, value: Option<i64>, wtbh: Option<String>, msg: &str) -> anyhow::Result<()> {
    if let Some(rest) = cmd_id.strip_prefix('x') {
        // 撤单回执
        let oid: i64 = rest.split('-').next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if let Some(did) = sqlx::query_scalar::<_, i64>("SELECT decision_id FROM product_order WHERE id = $1").bind(oid).fetch_optional(&st.db).await? {
            event(st, did, Some(oid), if ok { "撤单已提交" } else { "撤单失败" }, msg, None).await?;
        }
        st.changed("trade");
        return Ok(());
    }
    let row: Option<(i64, i64)> = sqlx::query_as("SELECT id, decision_id FROM product_order WHERE cmd_id = $1").bind(cmd_id).fetch_optional(&st.db).await?;
    let Some((oid, did)) = row else { return Ok(()) };
    if !ok {
        sqlx::query("UPDATE product_order SET status = '被拒', ack_value = $2, ack_msg = $3, done_at = now(), updated_at = now() WHERE id = $1").bind(oid).bind(value.map(|v| v as i32)).bind(msg).execute(&st.db).await?;
        event(st, did, Some(oid), "被拒", msg, None).await?;
    } else if let (Some(2), Some(w)) = (value, wtbh) {
        sqlx::query("UPDATE product_order SET status = '已报', ack_value = 2, ack_msg = $2, wtbh = $3, matched_at = now(), updated_at = now() WHERE id = $1").bind(oid).bind(msg).bind(&w).execute(&st.db).await?;
        event(st, did, Some(oid), "已报", &format!("委托号 {w}"), None).await?;
    } else {
        sqlx::query("UPDATE product_order SET ack_value = $2, ack_msg = $3, updated_at = now() WHERE id = $1").bind(oid).bind(value.map(|v| v as i32)).bind(msg).execute(&st.db).await?;
        event(st, did, Some(oid), "待交易员确认", msg, None).await?;
    }
    st.changed("trade");
    Ok(())
}

fn sh_hm(now: DateTime<Utc>) -> String {
    now.with_timezone(&chrono_tz::Asia::Shanghai).format("%H:%M").to_string()
}

/// 下发待下发的订单；跟踪已下发的订单；返回执行预警
pub async fn step(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<Vec<Desired>> {
    let orders: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE status = ANY($1) OR (created_at > now() - interval '1 day' AND status IN ('被拒'))")).bind(&OPEN[..]).fetch_all(&st.db).await?;
    if orders.is_empty() {
        return review_alerts(st).await;
    }
    let t = &st.cfg.t;
    let mut changed = false;
    // 1. 下发
    for o in orders.iter().filter(|o| o.status == "待下发") {
        let (online, account, base) = {
            let live = st.live.read().await;
            let ag = o.agent_id.and_then(|id| live.agents.get(&id));
            let online = ag.is_some_and(|a| agent_online(t, now, a.last_hb) && a.bridge_ok);
            let p = live.products.get(&o.product_id);
            let base = live.accounts.get(&o.product_id).filter(|a| a.ok).map(|a| a.positions.iter().find(|x| x.code == o.code).map_or(0, |x| x.total_vol));
            (online && base.is_some(), p.map(|p| p.fund_account.clone()), base)
        };
        let tx = match o.agent_id {
            Some(a) if online => st.agent_tx.read().await.get(&a).cloned(),
            _ => None,
        };
        let Some(tx) = tx else {
            sqlx::query("UPDATE product_order SET status = '暂存', updated_at = now() WHERE id = $1").bind(o.id).execute(&st.db).await?;
            event(st, o.decision_id, Some(o.id), "暂存", "所在 C 端断线、接口桥不可用或账户没有数据：订单暂存", None).await?;
            changed = true;
            continue;
        };
        let key: String = sqlx::query_scalar("SELECT token_hash FROM agent WHERE id = $1").bind(o.agent_id).fetch_one(&st.db).await?;
        let cmd_id = format!("o{}-{}", o.id, now.timestamp_millis());
        let cmd = OrderCmd { cmd_id: cmd_id.clone(), account: account.unwrap_or_default(), code: o.code.clone(), side: o.side.clone(), qty: o.qty, price: o.price, expires_at: now.timestamp_millis() + 60_000 };
        let sig = sign(&key, &cmd);
        sqlx::query("UPDATE product_order SET status = '已下发', cmd_id = $2, dispatched_at = now(), base_qty = $3, updated_at = now() WHERE id = $1").bind(o.id).bind(&cmd_id).bind(base).execute(&st.db).await?;
        if tx.send(ServerMsg::Order { cmd, sig }).await.is_err() {
            sqlx::query("UPDATE product_order SET status = '暂存', updated_at = now() WHERE id = $1").bind(o.id).execute(&st.db).await?;
            event(st, o.decision_id, Some(o.id), "暂存", "发送时 C 端连接已断开", None).await?;
        } else {
            event(st, o.decision_id, Some(o.id), "下发", &format!("{} {} {} 股 @ {}，等交易员在通达信里确认", side_label(&o.side), o.code, thousands(o.qty), o.price), None).await?;
        }
        changed = true;
    }
    // 2. 跟踪：匹配委托号、按持仓算成交进度
    let expire = sh_hm(now) >= st.cfg.t.expire_hm;
    {
        let live = st.live.read().await;
        let used: BTreeSet<(i64, String)> = orders.iter().filter_map(|o| o.wtbh.clone().map(|w| (o.product_id, w))).collect();
        let mut updates: Vec<(i64, i64, &'static str, Option<String>, i64, String, Option<Decimal>)> = vec![];
        for o in orders.iter().filter(|o| ["已下发", "已报", "部分成交"].contains(&o.status.as_str())) {
            let Some(acc) = live.accounts.get(&o.product_id) else { continue };
            let mut wtbh = o.wtbh.clone();
            if wtbh.is_none() {
                // 委托时间 HHMMSS（实测可能是 5 位，如 95012）；留 60 秒时钟误差
                let since = o.dispatched_at.map(|d| (d - chrono::Duration::seconds(60)).with_timezone(&chrono_tz::Asia::Shanghai).format("%H%M%S").to_string()).unwrap_or_default();
                wtbh = acc
                    .orders
                    .iter()
                    .filter(|x| x.code == o.code && x.volume == o.qty && (x.price - o.price).abs() < Decimal::new(1, 3))
                    .filter(|x| x.side().map(|s| s == if o.side == "sell" { alphahelm_core::tdx::Side::Sell } else { alphahelm_core::tdx::Side::Buy }) == Some(true))
                    .filter(|x| !used.contains(&(o.product_id, x.wtbh.clone())))
                    .filter(|x| since.is_empty() || x.time.trim().is_empty() || format!("{:0>6}", x.time.trim()).as_str() >= since.as_str())
                    .map(|x| x.wtbh.clone())
                    .next();
            }
            let matched = wtbh.as_ref().and_then(|w| acc.orders.iter().find(|x| &x.wtbh == w));
            let pos = acc.positions.iter().find(|x| x.code == o.code).map_or(0, |x| x.total_vol);
            let by_pos = o.base_qty.map_or(0, |b| if o.side == "sell" { b - pos } else { pos - b });
            let filled = matched.map_or(0, |x| x.filled_vol).max(by_pos).clamp(0, o.qty).max(o.filled);
            let status: &'static str = if filled >= o.qty {
                "全部成交"
            } else if let Some(x) = matched {
                match x.status.trim() {
                    "5" => "已撤",
                    "4" => "部成已撤",
                    "0" => "被拒",
                    _ if filled > 0 => "部分成交",
                    _ => "已报",
                }
            } else if filled > 0 {
                "部分成交"
            } else {
                "已下发"
            };
            let status = if expire && OPEN.contains(&status) { "已过期" } else { status };
            if status != o.status || filled != o.filled || wtbh != o.wtbh {
                let note = format!("成交 {} / {} 股{}", thousands(filled), thousands(o.qty), if by_pos > matched.map_or(0, |x| x.filled_vol) { "（按持仓变化）" } else { "" });
                updates.push((o.id, o.decision_id, status, wtbh, filled, note, matched.map(|x| x.filled_price).filter(|p| *p > Decimal::ZERO)));
            }
        }
        drop(live);
        for (id, did, status, wtbh, filled, note, fp) in updates {
            let done = !OPEN.contains(&status);
            sqlx::query("UPDATE product_order SET status = $2, wtbh = $3, filled = $4, matched_at = COALESCE(matched_at, CASE WHEN $3 IS NOT NULL THEN now() END), done_at = CASE WHEN $5 THEN now() ELSE done_at END, filled_price = COALESCE($6, filled_price), updated_at = now() WHERE id = $1")
                .bind(id)
                .bind(status)
                .bind(&wtbh)
                .bind(filled)
                .bind(done)
                .bind(fp)
                .execute(&st.db)
                .await?;
            event(st, did, Some(id), status, &note, None).await?;
            changed = true;
        }
    }
    if changed {
        st.changed("trade");
    }
    let mut out = exec_alerts(st, now).await?;
    out.extend(review_alerts(st).await?);
    Ok(out)
}

async fn review_alerts(st: &AppState) -> anyhow::Result<Vec<Desired>> {
    let ds: Vec<(String, String, DateTime<Utc>)> = sqlx::query_as("SELECT code, instruction, created_at FROM decision WHERE reduces_risk AND reviewed_at IS NULL AND status = '已批准'").fetch_all(&st.db).await?;
    Ok(ds
        .into_iter()
        .map(|(code, ins, at)| Desired {
            rule: "exec.review",
            object_kind: "decision",
            object_ref: code.clone(),
            subject: String::new(),
            level: "需处理",
            category: "执行",
            title: format!("降风险决策 {code} 待风控事后复核：{ins}"),
            detail: json!({"trigger": format!("经理 {} 批准即执行（降风险快道）", at.with_timezone(&chrono_tz::Asia::Shanghai).format("%H:%M")), "diag": {"what": "降风险订单由经理一人批准即下发，需要风控事后复核。", "cause": "", "steps": ["打开决策，查看订单和执行结果，写复核意见"], "rule": "执行 · 快道事后复核（当天）"}}),
            roles: vec!["风控"],
        })
        .collect())
}

/// 执行预警（设计第 4.4 节）
async fn exec_alerts(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<Vec<Desired>> {
    let orders: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE status = ANY($1) OR status = '被拒'")).bind(&OPEN[..]).fetch_all(&st.db).await?;
    let ds: HashMap<i64, (String, bool, DateTime<Utc>)> = sqlx::query_as::<_, (i64, String, bool, DateTime<Utc>)>("SELECT id, code, reduces_risk, created_at FROM decision WHERE id = ANY($1)")
        .bind(orders.iter().map(|o| o.decision_id).collect::<Vec<_>>())
        .fetch_all(&st.db)
        .await?
        .into_iter()
        .map(|(id, c, r, at)| (id, (c, r, at)))
        .collect();
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let pcode = |pid: i64| live.products.get(&pid).map_or(String::new(), |p| p.code.clone());
    let name = |code: &str| c.securities.get(code).and_then(|s| s.name.clone()).unwrap_or_else(|| code.to_string());
    let hm = sh_hm(now);
    let mut out = vec![];
    for o in &orders {
        let (dcode, reduces, _) = ds.get(&o.decision_id).cloned().unwrap_or_default();
        let what = format!("{} {} {} {} 股", pcode(o.product_id), side_label(&o.side), name(&o.code), thousands(o.qty));
        let mk = |rule: &'static str, level: &'static str, title: String, trigger: String, steps: &[&str], rule_txt: &str, roles: Vec<&'static str>| Desired {
            rule,
            object_kind: "product",
            object_ref: pcode(o.product_id),
            subject: format!("order:{}", o.id),
            level,
            category: "执行",
            title,
            detail: json!({"trigger": trigger, "order_id": o.id, "decision": dcode, "diag": {"what": what, "cause": "", "steps": steps, "rule": rule_txt}}),
            roles,
        };
        match o.status.as_str() {
            "已下发" => {
                let age = o.dispatched_at.map_or(0, |d| (now - d).num_seconds());
                if age >= st.cfg.t.unconfirmed {
                    let level = if reduces { "紧急" } else { "需处理" };
                    let roles = if age >= st.cfg.t.unconfirmed_escalate { vec!["交易员", "经理"] } else { vec!["交易员"] };
                    out.push(mk("exec.unconfirmed", level, format!("{what} 下发 {} 分钟，通达信里还没确认", age / 60), format!("决策 {dcode}；{}", o.ack_msg.clone().unwrap_or_default()), &["在通达信里确认或拒绝这笔委托", "如不再执行，撤销订单"], "执行 · 通达信未确认（2 分钟；5 分钟加经理；降风险为紧急）", roles));
                }
            }
            "被拒" => out.push(mk("exec.rejected", "需处理", format!("{what} 被拒：{}", o.ack_msg.clone().unwrap_or_default()), format!("决策 {dcode}"), &["查看原因（资金、可用数量、价格、交易权限）", "作废这笔订单，必要时重新发起"], "执行 · 被拒单", vec!["交易员", "经理"])),
            "暂存" => out.push(mk("exec.held", if reduces { "紧急" } else { "需处理" }, format!("{what} 暂存：所在 C 端断线"), format!("决策 {dcode}"), &["C 端恢复后在订单上点「重新下发」", "或在通达信里手工执行后补录理由，并作废这笔订单"], "执行 · C 端断线订单暂存", vec!["交易员"])),
            "已报" | "部分成交" => {
                let since = o.matched_at.or(o.dispatched_at).map_or(0, |d| (now - d).num_minutes());
                let pct = o.filled * 100 / o.qty.max(1);
                if (since >= 30 && pct < 50) || hm >= st.cfg.t.slow_hm {
                    out.push(mk("exec.slow", "需处理", format!("{what} 成交不足：{pct}%"), format!("已报 {since} 分钟，成交 {} / {} 股", thousands(o.filled), thousands(o.qty)), &["考虑改价（撤单后重新发起）或顺延"], "执行 · 成交不足（30 分钟不到 50%，或 14:45 后未完成）", vec!["交易员"]));
                }
            }
            _ => {}
        }
        // 涨跌停、停牌导致无法成交
        if ["已下发", "已报", "部分成交", "暂存", "待下发"].contains(&o.status.as_str()) {
            if let Some(s) = c.securities.get(&o.code) {
                let q = live.quotes.get(&o.code).map(|q| q.price);
                let why = if s.suspended == Some(true) {
                    Some("停牌".to_string())
                } else if let (Some((zt, dt)), Some(px)) = (s.limits_today(today()), q) {
                    if o.side == "buy" && px >= zt {
                        Some(format!("涨停（{px}）"))
                    } else if o.side == "sell" && px <= dt {
                        Some(format!("跌停（{px}）"))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(w) = why {
                    out.push(mk("exec.blocked", "需处理", format!("{what} 可能无法成交：{w}"), format!("决策 {dcode}"), &["顺延到次日，或撤单"], "执行 · 无法成交（涨跌停、停牌）", vec!["交易员", "经理"]));
                }
            }
        }
    }
    // 决策层面：14:30 未完成、各委托完成率不一致
    let mut by_dec: BTreeMap<i64, Vec<&OrderRow>> = BTreeMap::new();
    for o in &orders {
        by_dec.entry(o.decision_id).or_default().push(o);
    }
    drop(c);
    drop(live);
    if hm >= st.cfg.t.late_hm {
        for (did, os) in &by_dec {
            let (dcode, _, at) = ds.get(did).cloned().unwrap_or_default();
            if at.with_timezone(&chrono_tz::Asia::Shanghai).date_naive() != today() || os.iter().all(|o| !OPEN.contains(&o.status.as_str())) {
                continue;
            }
            let all: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE decision_id = $1")).bind(did).fetch_all(&st.db).await?;
            let p = progress(&all);
            out.push(Desired {
                rule: "exec.rebalance_late",
                object_kind: "decision",
                object_ref: dcode.clone(),
                subject: String::new(),
                level: "需处理",
                category: "执行",
                title: format!("决策 {dcode} 到 14:30 完成 {}%", p["pct"]),
                detail: json!({"trigger": format!("成交 {} / {} 股，{} 笔未完成", p["filled"], p["qty"], p["open"]), "diag": {"what": "调仓到截止时点仍未完成。", "cause": "", "steps": ["查看未完成订单的原因（未确认、涨跌停、成交不足）", "决定改价、顺延或撤销"], "rule": "执行 · 调仓未完成（14:30）"}}),
                roles: vec!["经理", "交易员"],
            });
        }
    }
    for (did, _) in by_dec.iter() {
        let all: Vec<OrderRow> = sqlx::query_as(&format!("{ORDER_SQL} WHERE decision_id = $1")).bind(did).fetch_all(&st.db).await?;
        let mut per: BTreeMap<i64, Vec<OrderRow>> = BTreeMap::new();
        for o in all {
            per.entry(o.product_id).or_default().push(o);
        }
        if per.len() < 2 {
            continue;
        }
        let pcts: Vec<f64> = per.values().map(|os| progress(os)["pct"].as_str().and_then(|s| s.parse().ok()).unwrap_or(0.0)).collect();
        let (mx, mn) = pcts.iter().fold((0.0f64, 100.0f64), |(a, b), x| (a.max(*x), b.min(*x)));
        if mx - mn > 30.0 {
            let (dcode, _, _) = ds.get(did).cloned().unwrap_or_default();
            out.push(Desired {
                rule: "exec.uneven",
                object_kind: "decision",
                object_ref: dcode.clone(),
                subject: String::new(),
                level: "关注",
                category: "执行",
                title: format!("决策 {dcode} 各委托完成率相差 {:.0} 个百分点", mx - mn),
                detail: json!({"trigger": format!("最高 {mx:.0}%，最低 {mn:.0}%"), "diag": {"what": "同一决策在各委托上的执行进度不一致。", "cause": "常见原因：某台 C 端未确认、某账户可用不足。", "steps": ["查看完成率低的委托，检查是否公平"], "rule": "执行 · 各账户完成度不一致（30 个百分点）"}}),
                roles: vec!["经理"],
            });
        }
    }
    Ok(out)
}

/// 未经系统决策的持仓变化（与上一份日终快照比，扣除今天系统订单的成交和已补录的数量）
pub async fn unattributed(st: &AppState) -> anyhow::Result<Vec<Desired>> {
    let t = today();
    let filled: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT product_id, code, side, sum(filled)::bigint FROM product_order WHERE filled > 0 AND (dispatched_at AT TIME ZONE 'Asia/Shanghai')::date = $1 GROUP BY 1,2,3",
    )
    .bind(t)
    .fetch_all(&st.db)
    .await?;
    let attributed: Vec<(i64, String, i64)> = sqlx::query_as("SELECT product_id, code, sum(qty)::bigint FROM attribution WHERE biz_date = $1 GROUP BY 1,2").bind(t).fetch_all(&st.db).await?;
    let mut explained: HashMap<(i64, String), i64> = HashMap::new();
    for (p, c, s, q) in filled {
        *explained.entry((p, c)).or_default() += if s == "sell" { -q } else { q };
    }
    for (p, c, q) in attributed {
        *explained.entry((p, c)).or_default() += q;
    }
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let mut out = vec![];
    for p in live.products.values().filter(|p| p.status == "存续") {
        let (Some(base), Some(acc)) = (c.prev_eod_qty.get(&p.id), live.accounts.get(&p.id)) else { continue };
        if !acc.ok {
            continue;
        }
        let now_q: HashMap<&str, i64> = acc.positions.iter().map(|x| (x.code.as_str(), x.total_vol)).collect();
        let codes: BTreeSet<&str> = base.keys().map(String::as_str).chain(now_q.keys().copied()).collect();
        for code in codes {
            let delta = now_q.get(code).copied().unwrap_or(0) - base.get(code).copied().unwrap_or(0);
            let unexplained = delta - explained.get(&(p.id, code.to_string())).copied().unwrap_or(0);
            if unexplained != 0 {
                let name = c.securities.get(code).and_then(|s| s.name.clone()).unwrap_or_else(|| code.to_string());
                out.push(Desired {
                    rule: "exec.unattributed",
                    object_kind: "product",
                    object_ref: p.code.clone(),
                    subject: code.to_string(),
                    level: "需处理",
                    category: "执行",
                    title: format!("{} {} {name} {} 股没有对应的系统决策", p.code, p.name, if unexplained > 0 { format!("多出 {}", thousands(unexplained)) } else { format!("少了 {}", thousands(-unexplained)) }),
                    detail: json!({"trigger": format!("与上一交易日日终比变化 {} 股，系统订单解释 {} 股", thousands(delta), thousands(delta - unexplained)), "code": code, "qty": unexplained, "diag": {"what": "持仓变化找不到对应的系统订单，例如在通达信里手工交易、送转股。", "cause": "", "steps": ["在委托页补录理由（谁、为什么）"], "rule": "执行 · 未经系统决策的成交"}}),
                    roles: vec!["经理"],
                });
            }
        }
    }
    let _ = yuan;
    Ok(out)
}

// ---------- 模型组合 ----------

pub async fn models(State(st): State<AppState>, _u: User) -> R<Json<Value>> {
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let mut v: Vec<Value> = c
        .models
        .values()
        .map(|m| {
            let followers: Vec<Value> = c
                .follow
                .iter()
                .filter(|(_, f)| f.model.as_deref() == Some(m.code.as_str()))
                .filter_map(|(pid, f)| {
                    let p = live.products.get(pid)?;
                    let d = book_of(&live, &c, *pid).map(|b| crate::contract::drift(&b, m, f));
                    Some(json!({"product": p.code, "name": p.name, "drift": d}))
                })
                .collect();
            json!({"code": m.code, "name": m.name, "version": m.version, "note": m.note, "created_at": m.created_at,
                   "weights": m.weights.iter().map(|(k, w)| json!({"code": k, "name": c.securities.get(k).and_then(|s| s.name.clone()), "weight": w})).collect::<Vec<_>>(),
                   "total": m.weights.values().copied().sum::<Decimal>(), "followers": followers})
        })
        .collect();
    v.sort_by(|a, b| a["code"].as_str().cmp(&b["code"].as_str()));
    Ok(Json(json!(v)))
}

#[derive(Deserialize)]
pub struct ModelReq {
    code: String,
    name: String,
    weights: BTreeMap<String, Decimal>,
    note: String,
}

pub async fn save_model(State(st): State<AppState>, u: User, Json(r): Json<ModelReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let code = r.code.trim().to_uppercase();
    if code.is_empty() || r.name.trim().is_empty() || r.note.trim().is_empty() {
        return Err(bad("请填写模型代码、名称和这一版的说明"));
    }
    let total: Decimal = r.weights.values().copied().sum();
    if r.weights.values().any(|w| *w < Decimal::ZERO) || total > Decimal::from(100) {
        return Err(bad(format!("权重不能为负，合计不能超过 100%（现在 {total}%）")));
    }
    if let Some(bad_code) = r.weights.keys().find(|k| !(k.len() == 9 && k[..6].chars().all(|c| c.is_ascii_digit()) && [".SH", ".SZ", ".BJ"].contains(&&k[6..]))) {
        return Err(bad(format!("证券代码格式不对：{bad_code}（如 600519.SH）")));
    }
    let weights: Value = json!(r.weights.iter().filter(|(_, w)| **w > Decimal::ZERO).map(|(k, w)| (k.clone(), json!(w.to_string()))).collect::<serde_json::Map<_, _>>());
    let version: i32 = sqlx::query_scalar(
        "INSERT INTO model(code, name, version, weights, note, created_by) VALUES ($1,$2, COALESCE((SELECT max(version) FROM model WHERE code = $1), 0) + 1, $3, $4, $5) RETURNING version",
    )
    .bind(&code)
    .bind(r.name.trim())
    .bind(&weights)
    .bind(r.note.trim())
    .bind(u.id)
    .fetch_one(&st.db)
    .await?;
    audit(&st, Some(u.id), &format!("model:{code}"), "模型新版本", None, Some(json!({"version": version, "weights": weights, "note": r.note}))).await;
    crate::contract::reload(&st).await?;
    st.changed("model");
    Ok(Json(json!({"ok": true, "version": version})))
}

#[derive(Deserialize)]
pub struct FollowReq {
    model: Option<String>,
    #[serde(default)]
    locked: Vec<String>,
    #[serde(default)]
    excluded: Vec<String>,
}

pub async fn set_follow(State(st): State<AppState>, u: User, Path(product): Path<String>, Json(r): Json<FollowReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let pid: i64 = sqlx::query_scalar("SELECT id FROM product WHERE code = $1").bind(&product).fetch_optional(&st.db).await?.ok_or_else(|| bad("没有这只产品"))?;
    let model = r.model.map(|m| m.trim().to_uppercase()).filter(|m| !m.is_empty());
    if let Some(m) = &model {
        if !st.contracts.read().await.models.contains_key(m) {
            return Err(bad(format!("没有模型 {m}")));
        }
    }
    let norm = |v: Vec<String>| v.into_iter().map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
    let (locked, excluded) = (norm(r.locked), norm(r.excluded));
    sqlx::query(
        "INSERT INTO product_model(product_id, model_code, locked, excluded, updated_by) VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT (product_id) DO UPDATE SET model_code = $2, locked = $3, excluded = $4, updated_by = $5, updated_at = now()",
    )
    .bind(pid)
    .bind(&model)
    .bind(&locked)
    .bind(&excluded)
    .bind(u.id)
    .execute(&st.db)
    .await?;
    audit(&st, Some(u.id), &format!("product:{product}"), "组合方式", None, Some(json!({"model": model, "locked": locked, "excluded": excluded}))).await;
    crate::contract::reload(&st).await?;
    st.changed("model");
    Ok(Json(json!({"ok": true})))
}

// ---------- 复盘 ----------

/// 复盘的数据：判断（决策时价格 → 现价）与落地（完成率、成交均价对照决策时价格）
async fn review_data(st: &AppState, did: i64) -> anyhow::Result<(Value, Value)> {
    let prices: Value = sqlx::query_scalar("SELECT prices FROM decision WHERE id = $1").bind(did).fetch_one(&st.db).await?;
    let orders: Vec<(String, String, i64, i64, Decimal, Option<Decimal>, String)> =
        sqlx::query_as("SELECT code, side, qty, filled, price, filled_price, status FROM product_order WHERE decision_id = $1").bind(did).fetch_all(&st.db).await?;
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let mut sides: BTreeMap<String, String> = BTreeMap::new();
    for o in &orders {
        sides.insert(o.0.clone(), o.1.clone());
    }
    let judgement: Vec<Value> = sides
        .iter()
        .map(|(code, side)| {
            let p0 = prices.get(code).and_then(|v| v.as_str()).and_then(|s| s.parse::<Decimal>().ok());
            let p1 = live.quotes.get(code).map(|q| q.price);
            let chg = p0.zip(p1).filter(|(a, _)| *a > Decimal::ZERO).map(|(a, b)| ((b / a - Decimal::ONE) * Decimal::from(100)).round_dp(2));
            // 买入的涨了、卖出的跌了，判断算对
            let right = chg.map(|x| if side == "buy" { x > Decimal::ZERO } else { x < Decimal::ZERO });
            json!({"code": code, "name": c.securities.get(code).and_then(|s| s.name.clone()), "side": side_label(side), "price_then": p0, "price_now": p1, "change_pct": chg, "right": right})
        })
        .collect();
    let qty: i64 = orders.iter().filter(|o| !["已作废", "被拒"].contains(&o.6.as_str())).map(|o| o.2).sum();
    let filled: i64 = orders.iter().map(|o| o.3).sum();
    let slip: Vec<Value> = orders
        .iter()
        .filter_map(|o| {
            let fp = o.5?;
            let p0 = prices.get(&o.0).and_then(|v| v.as_str()).and_then(|s| s.parse::<Decimal>().ok())?;
            // 滑点（bp）：买入成交价高于决策价为正（吃亏），卖出成交价低于决策价为正
            let bp = if o.1 == "buy" { (fp / p0 - Decimal::ONE) * Decimal::from(10000) } else { (Decimal::ONE - fp / p0) * Decimal::from(10000) };
            Some(json!({"code": o.0, "filled_price": fp, "price_then": p0, "slippage_bp": bp.round_dp(1)}))
        })
        .collect();
    let execution = json!({"qty": qty, "filled": filled, "pct": if qty > 0 { (Decimal::from(filled) * Decimal::from(100) / Decimal::from(qty)).round_dp(1) } else { Decimal::ZERO }, "slippage": slip});
    Ok((json!(judgement), execution))
}

pub async fn review_view(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let (did, _, _) = decision_id(&st, &code).await?;
    let (j, e) = review_data(&st, did).await?;
    let past: Vec<(String, Value, Value, String, Option<String>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT r.verdict, r.judgement, r.execution, r.lesson, u.display_name, r.created_at FROM decision_review r LEFT JOIN app_user u ON u.id = r.created_by WHERE r.decision_id = $1 ORDER BY r.id DESC",
    )
    .bind(did)
    .fetch_all(&st.db)
    .await?;
    let due: Option<NaiveDate> = sqlx::query_scalar("SELECT review_due FROM decision WHERE id = $1").bind(did).fetch_one(&st.db).await?;
    Ok(Json(json!({"due": due, "judgement": j, "execution": e, "reviews": past.iter().map(|r| json!({"verdict": r.0, "judgement": r.1, "execution": r.2, "lesson": r.3, "by": r.4, "at": r.5})).collect::<Vec<_>>()})))
}

#[derive(Deserialize)]
pub struct ReviewReq {
    verdict: String,
    lesson: String,
}

pub async fn add_review(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<ReviewReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    if !["对", "错", "待定"].contains(&r.verdict.as_str()) || r.lesson.trim().is_empty() {
        return Err(bad("请选择结论（对、错、待定）并写下教训或说明"));
    }
    let (did, _, _) = decision_id(&st, &code).await?;
    let (j, e) = review_data(&st, did).await?;
    sqlx::query("INSERT INTO decision_review(decision_id, verdict, judgement, execution, lesson, created_by) VALUES ($1,$2,$3,$4,$5,$6)").bind(did).bind(&r.verdict).bind(&j).bind(&e).bind(r.lesson.trim()).bind(u.id).execute(&st.db).await?;
    event(&st, did, None, "复盘", &format!("{}：{}", r.verdict, r.lesson.trim()), Some(u.id)).await?;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

/// 到期未复盘的决策
pub async fn review_due_alerts(st: &AppState) -> anyhow::Result<Vec<Desired>> {
    let ds: Vec<(String, String, NaiveDate)> = sqlx::query_as(
        "SELECT d.code, d.instruction, d.review_due FROM decision d WHERE d.status = '已批准' AND d.review_due <= $1 AND NOT EXISTS (SELECT 1 FROM decision_review r WHERE r.decision_id = d.id)",
    )
    .bind(today())
    .fetch_all(&st.db)
    .await?;
    Ok(ds
        .into_iter()
        .map(|(code, ins, due)| Desired {
            rule: "review.due",
            object_kind: "decision",
            object_ref: code.clone(),
            subject: String::new(),
            level: "需处理",
            category: "复盘",
            title: format!("决策 {code} 到了复盘时间：{ins}"),
            detail: json!({"trigger": format!("复盘日 {due}"), "diag": {"what": "投资决策到了复盘时间。", "cause": "", "steps": ["打开决策，看判断（价格变化）与落地（完成率、滑点），写结论和教训"], "rule": "复盘 · 到期复盘（决策后 20 个交易日）"}}),
            roles: vec!["经理"],
        })
        .collect())
}

// ---------- 执行质量：决策未落地、滑点、分配公平 ----------


/// 结束决策：未落地的部分写明原因（订单作废、预警关闭）
pub async fn close_decision(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<NoteReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    if r.note.trim().is_empty() {
        return Err(bad("请写明未落地部分的原因（如 涨停买不进，放弃）"));
    }
    let (did, status, _) = decision_id(&st, &code).await?;
    if status != "已批准" {
        return Err(bad(format!("决策状态是「{status}」")));
    }
    let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM product_order WHERE decision_id = $1 AND status IN ('已报','部分成交','已下发')").bind(did).fetch_all(&st.db).await?;
    if !ids.is_empty() {
        return Err(bad("还有已报、未成交完的订单：先撤单，或等成交"));
    }
    sqlx::query("UPDATE product_order SET status = '已作废', done_at = now(), updated_at = now() WHERE decision_id = $1 AND status IN ('待审批','待下发','暂存')").bind(did).execute(&st.db).await?;
    sqlx::query("UPDATE decision SET status = '已结束', closed_note = $2 WHERE id = $1").bind(did).bind(r.note.trim()).execute(&st.db).await?;
    event(&st, did, None, "结束", r.note.trim(), Some(u.id)).await?;
    audit(&st, Some(u.id), &format!("decision:{code}"), "结束决策", None, Some(json!({"note": r.note}))).await;
    st.changed("trade");
    Ok(Json(json!({"ok": true})))
}

/// 决策未落地（T+1 收盘后仍有委托没执行完）；滑点偏高（盘后）；同一母单分配不公平
pub async fn quality_alerts(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<Vec<Desired>> {
    let t = today();
    let hm = sh_hm(now);
    let mut out = vec![];
    // 1. 决策未落地
    let ds: Vec<(i64, String, String, DateTime<Utc>)> = sqlx::query_as("SELECT id, code, instruction, created_at FROM decision WHERE status = '已批准' AND created_at > now() - interval '30 days'").fetch_all(&st.db).await?;
    for (did, code, ins, at) in ds {
        let d = at.with_timezone(&chrono_tz::Asia::Shanghai).date_naive();
        let due = crate::tradingcal::next(d);
        if t < due || (t == due && hm.as_str() < "15:00") {
            continue;
        }
        let rows: Vec<(String, i64, i64, String)> = sqlx::query_as(
            "SELECT p.code, sum(o.qty)::bigint, sum(o.filled)::bigint, string_agg(DISTINCT o.status, '、') FROM product_order o JOIN product p ON p.id = o.product_id WHERE o.decision_id = $1 AND o.status NOT IN ('已作废','被拒') GROUP BY p.code HAVING sum(o.filled) < sum(o.qty)",
        )
        .bind(did)
        .fetch_all(&st.db)
        .await?;
        if !rows.is_empty() {
            out.push(Desired {
                rule: "exec.not_landed",
                object_kind: "decision",
                object_ref: code.clone(),
                subject: String::new(),
                level: "需处理",
                category: "执行",
                title: format!("决策 {code} 到 {due} 收盘仍有 {} 份委托没执行完：{ins}", rows.len()),
                detail: json!({"trigger": rows.iter().map(|r| format!("{} 成交 {} / {} 股（{}）", r.0, crate::contract::thousands(r.2), crate::contract::thousands(r.1), r.3)).collect::<Vec<_>>().join("；"),
                               "diag": {"what": "投资决策做出后到第二个交易日收盘，仍有账户没有执行到位。", "cause": "常见原因：涨跌停、可用不足、交易员没确认、订单过期。", "steps": ["重新发起没执行的部分", "或在决策页「结束」，写明原因"], "rule": "执行 · 决策未落地（T+1 收盘）"}}),
                roles: vec!["经理"],
            });
        }
    }
    // 2. 滑点偏高：当天成交的订单，成交均价对照决策时价格超过 50 个基点（盘后提示）
    if hm.as_str() >= "15:00" {
        let rows: Vec<(i64, String, String, String, Decimal, Value, String)> = sqlx::query_as(
            "SELECT o.id, p.code, o.code, o.side, o.filled_price, d.prices, d.code FROM product_order o JOIN product p ON p.id = o.product_id JOIN decision d ON d.id = o.decision_id
             WHERE o.filled > 0 AND o.filled_price IS NOT NULL AND (o.dispatched_at AT TIME ZONE 'Asia/Shanghai')::date = $1",
        )
        .bind(t)
        .fetch_all(&st.db)
        .await?;
        for (oid, pcode, code, side, fp, prices, dcode) in rows {
            let Some(p0) = prices.get(&code).and_then(|v| v.as_str()).and_then(|s| s.parse::<Decimal>().ok()).filter(|p| *p > Decimal::ZERO) else { continue };
            let bp = if side == "buy" { (fp / p0 - Decimal::ONE) * Decimal::from(10000) } else { (Decimal::ONE - fp / p0) * Decimal::from(10000) };
            if bp > Decimal::from(50) {
                out.push(Desired {
                    rule: "exec.slippage",
                    object_kind: "decision",
                    object_ref: dcode.clone(),
                    subject: format!("order:{oid}"),
                    level: "关注",
                    category: "执行",
                    title: format!("{pcode} {} {code} 滑点 {} bp", side_label(&side), bp.round_dp(0)),
                    detail: json!({"trigger": format!("决策时价格 {p0}，成交均价 {fp}"), "diag": {"what": "成交价明显差于决策时的价格。", "cause": "常见原因：大单集中在开盘、追涨杀跌、流动性差。", "steps": ["复盘时看是否需要拆单或改在流动性好的时段执行"], "rule": "执行 · 滑点偏高（单笔 50 bp，盘后）"}}),
                    roles: vec!["经理", "交易员"],
                });
            }
        }
    }
    // 3. 分配公平：同一母单下各委托的成交均价相差超过 0.3%（当天）
    let blocks: Vec<(i64, String, String, String, Decimal, Decimal)> = sqlx::query_as(
        "SELECT o.block_id, d.code, o.code, o.side, min(o.filled_price), max(o.filled_price) FROM product_order o JOIN decision d ON d.id = o.decision_id
         WHERE o.filled > 0 AND o.filled_price IS NOT NULL AND (o.dispatched_at AT TIME ZONE 'Asia/Shanghai')::date = $1 GROUP BY 1, 2, 3, 4 HAVING count(*) >= 2",
    )
    .bind(t)
    .fetch_all(&st.db)
    .await?;
    for (bid, dcode, code, side, lo, hi) in blocks {
        if lo > Decimal::ZERO && (hi / lo - Decimal::ONE) > Decimal::new(3, 3) {
            out.push(Desired {
                rule: "exec.unfair",
                object_kind: "decision",
                object_ref: dcode.clone(),
                subject: format!("block:{bid}"),
                level: "关注",
                category: "执行",
                title: format!("决策 {dcode} {} {code} 各委托成交均价相差 {}%", side_label(&side), ((hi / lo - Decimal::ONE) * Decimal::from(100)).round_dp(2)),
                detail: json!({"trigger": format!("最低 {lo}，最高 {hi}"), "diag": {"what": "同一母单下各委托的成交均价差异较大。", "cause": "常见原因：各交易机确认时间不同、某账户分批成交。", "steps": ["查看各委托的下发与确认时间，说明原因"], "rule": "执行 · 分配公平（0.3%）"}}),
                roles: vec!["经理", "风控"],
            });
        }
    }
    Ok(out)
}
