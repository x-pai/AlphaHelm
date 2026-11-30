//! 模拟接口桥：行为按 2026-11-29 实测模仿（金额是字符串、句柄大于 0、不支持的方法返回 -32601、
//! `query_history_trade` 不返回）。另有控制接口用于演示：
//!
//! - `POST /_control {"down": true}`：模拟接口桥失联（返回 502）
//! - `POST /_control {"logout": "资金账号"}` / `{"login": "资金账号"}`：模拟账户掉线和恢复
//! - `POST /_control {"place": {"account","code","side":"买入|卖出","vol","price"}}`：挂一笔委托，之后每秒成交 100 股
//! - `POST /_control {"stale_orders": true}`：之后的成交只更新持仓和现金，委托列表成交量不变（实测现象）；
//!   `false` 时委托列表一次刷新到实际成交（相当于重启客户端）
//! - `POST /_control {"fast": true}`：之后每秒成交完整笔委托（测试用）
//! - `order_stock`：notify=1 时返回「待用户确认」，2 秒后自动确认（`{"auto_confirm": false}` 关闭，`{"confirm": true}` 手动确认）；
//!   `{"reject_next": "原因"}` 让下一笔下单失败；`cancel_order_stock` 撤未完成的委托
//! - `GET /_state`：查看当前状态
//!
//! 全部数据虚构。

use alphahelm_core::money::round_amount;
use alphahelm_core::tdx::Side;
use axum::{extract::State, http::StatusCode, response::IntoResponse, routing::{get, post}, Json, Router};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, Clone, Deserialize)]
struct Scenario {
    accounts: BTreeMap<String, AccountSeed>,
    prices: BTreeMap<String, Decimal>,
    #[serde(default)]
    logged_out: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct AccountSeed {
    cash: Decimal,
    #[serde(default)]
    positions: Vec<(String, i64, Decimal)>,
}

#[derive(Debug, Clone)]
struct MockOrder {
    wtbh: String,
    code: String,
    side: Side,
    vol: i64,
    price: Decimal,
    filled: i64,
    /// 委托列表里显示的成交量（实测：可能长时间不更新）
    shown: i64,
    time: String,
    /// notify=1：交易员在通达信里确认之前，委托不存在
    confirmed: bool,
    created: std::time::Instant,
    cancelled: bool,
}

#[derive(Debug, Clone)]
struct Account {
    handle: i64,
    logged_in: bool,
    cash: Decimal,
    positions: BTreeMap<String, (i64, Decimal)>,
    orders: Vec<MockOrder>,
}

struct Mock {
    down: bool,
    accounts: BTreeMap<String, Account>,
    prices: BTreeMap<String, Decimal>,
    seq: u64,
    /// 模拟实测现象：成交后持仓和现金更新，委托列表的成交量不更新
    stale_orders: bool,
    /// 每秒一次成交完整笔委托（测试用；默认每秒 100 股）
    fast: bool,
    /// 下单后 2 秒自动「确认」（模拟交易员在通达信里点确认）；关掉后需 /_control {"confirm": true}
    auto_confirm: bool,
    /// 下一笔下单返回失败（模拟拒单）
    reject_next: Option<String>,
}

type Shared = Arc<Mutex<Mock>>;

pub async fn serve(path: &str, listen: &str) -> anyhow::Result<()> {
    let sc: Scenario = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let accounts = sc
        .accounts
        .iter()
        .enumerate()
        .map(|(i, (k, a))| {
            let positions = a.positions.iter().map(|(c, q, cost)| (c.clone(), (*q, *cost))).collect();
            (k.clone(), Account { handle: i as i64 + 1, logged_in: !sc.logged_out.contains(k), cash: a.cash, positions, orders: vec![] })
        })
        .collect();
    let st: Shared = Arc::new(Mutex::new(Mock { down: false, accounts, prices: sc.prices, seq: 100, stale_orders: false, fast: false, auto_confirm: true, reject_next: None }));
    let ticker = st.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            tick(&mut *ticker.lock().await);
        }
    });
    let app = Router::new()
        .route("/", post(rpc))
        .route("/_control", post(control))
        .route("/_state", get(state))
        .with_state(st);
    tracing::info!("模拟接口桥监听 http://{listen}/（数据全部虚构）");
    axum::serve(tokio::net::TcpListener::bind(listen).await?, app).await?;
    Ok(())
}

/// 每秒：未完成委托成交 100 股，同步更新模拟券商的持仓和现金（含费用）。
fn tick(m: &mut Mock) {
    let stale = m.stale_orders;
    let fast = m.fast;
    let auto = m.auto_confirm;
    for a in m.accounts.values_mut() {
        for i in 0..a.orders.len() {
            if auto && !a.orders[i].confirmed && a.orders[i].created.elapsed() >= std::time::Duration::from_secs(2) {
                a.orders[i].confirmed = true;
            }
            let o = a.orders[i].clone();
            if o.filled >= o.vol || !o.confirmed || o.cancelled {
                continue;
            }
            let q = if fast { o.vol - o.filled } else { 100.min(o.vol - o.filled) };
            a.orders[i].filled += q;
            if !stale {
                a.orders[i].shown = a.orders[i].filled;
            }
            let amt = round_amount(o.price * Decimal::from(q));
            // 费用：按成交金额万分之三（实测账户的口径），卖出另加千分之 0.5 印花税
            let fee = round_amount(amt * Decimal::new(3, 4) + if o.side == Side::Sell { amt * Decimal::new(5, 4) } else { Decimal::ZERO });
            let p = a.positions.entry(o.code.clone()).or_insert((0, Decimal::ZERO));
            match o.side {
                Side::Buy => {
                    a.cash -= amt + fee;
                    let cost = p.1 * Decimal::from(p.0) + amt + fee; // 成本价含费用（同实测）
                    p.0 += q;
                    p.1 = cost / Decimal::from(p.0);
                }
                Side::Sell => {
                    a.cash += amt - fee;
                    p.0 -= q;
                }
            }
        }
        a.positions.retain(|_, p| p.0 != 0);
    }
}

fn ok(id: &Value, result: Value) -> axum::response::Response {
    let mut r = result;
    r["ErrorId"] = json!("0");
    Json(json!({"id": id, "result": r})).into_response()
}

/// 下单、撤单（行为按官方文档和 2026-11-30 实测：notify=1 返回「待用户确认」，没有委托号）
fn trade(m: &mut Mock, id: &Value, method: &str, p: &Value) -> axum::response::Response {
    let h = p.get("account_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let code = p.get("stock_code").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let reject = m.reject_next.take();
    m.seq += 1;
    let seq = m.seq;
    let Some(a) = m.accounts.values_mut().find(|a| a.handle == h && a.logged_in) else {
        return ok(id, json!({"Value": 0, "Msg": "账户句柄不存在"}));
    };
    if method == "cancel_order_stock" {
        let wtbh = p.get("order_id").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).unwrap_or_default();
        return match a.orders.iter_mut().find(|o| o.wtbh == wtbh && o.code == code && o.confirmed) {
            Some(o) if !o.cancelled && o.filled < o.vol => {
                o.cancelled = true;
                ok(id, json!({"Value": 1, "Msg": "撤单已提交"}))
            }
            Some(_) => ok(id, json!({"Value": 0, "Msg": "委托已完成或已撤，不能撤单"})),
            None => ok(id, json!({"Value": 0, "Msg": "没有这笔委托"})),
        };
    }
    if let Some(r) = reject {
        return ok(id, json!({"Value": 0, "Msg": r}));
    }
    let side = if p.get("order_type").and_then(|v| v.as_i64()) == Some(1) { Side::Sell } else { Side::Buy };
    let vol = p.get("order_volume").and_then(|v| v.as_i64()).unwrap_or(0);
    let price = p.get("price").and_then(alphahelm_core::money::parse_decimal).unwrap_or_default();
    if vol <= 0 || price <= Decimal::ZERO {
        return ok(id, json!({"Value": 0, "Msg": "数量或价格无效"}));
    }
    if side == Side::Sell && a.positions.get(&code).is_none_or(|x| x.0 < vol) {
        return ok(id, json!({"Value": 0, "Msg": "可卖数量不足"}));
    }
    let notify = p.get("notify").and_then(|v| v.as_i64()).unwrap_or(0);
    let wtbh = format!("{seq:06}");
    a.orders.push(MockOrder { wtbh: wtbh.clone(), code, side, vol, price, filled: 0, shown: 0, time: chrono::Local::now().format("%H%M%S").to_string(), confirmed: notify == 0, created: std::time::Instant::now(), cancelled: false });
    if notify == 1 {
        ok(id, json!({"Value": 1, "Msg": "已发送信号至客户端，待用户确认！"}))
    } else {
        ok(id, json!({"Value": 2, "Wtbh": wtbh, "Msg": "委托成功"}))
    }
}

async fn rpc(State(st): State<Shared>, Json(req): Json<Value>) -> axum::response::Response {
    let id = req.get("id").cloned().unwrap_or(json!(0));
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
    let p = req.get("params").cloned().unwrap_or(json!({}));
    if method == "query_history_trade" {
        // 实测：这个方法不返回，随后接口桥失联
        st.lock().await.down = true;
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        return StatusCode::BAD_GATEWAY.into_response();
    }
    if method == "order_stock" || method == "cancel_order_stock" {
        let mut m = st.lock().await;
        if m.down {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        return trade(&mut m, &id, &method, &p);
    }
    let m = st.lock().await;
    if m.down {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let by_handle = |h: i64| m.accounts.values().find(|a| a.handle == h && a.logged_in);
    let s = |d: Decimal| json!(format!("{:.2}", d));
    match method.as_str() {
        "stock_account" => {
            let acc = p.get("account").and_then(|a| a.as_str()).unwrap_or("");
            let ty = p.get("account_type").and_then(|a| a.as_str()).unwrap_or("STOCK");
            if ty != "STOCK" {
                return Json(json!({"id": id, "result": {"ErrorId": "9", "Msg": "资金账户未登录或不存在"}})).into_response();
            }
            let a = if acc.is_empty() { m.accounts.values().next() } else { m.accounts.get(acc) };
            match a.filter(|a| a.logged_in) {
                Some(a) => ok(&id, json!({"Value": a.handle})),
                None => ok(&id, json!({"Value": -1})),
            }
        }
        "query_stock_asset" => {
            let h = p.get("account_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let Some(a) = by_handle(h) else {
                return Json(json!({"id": id, "result": {"ErrorId": "9", "Msg": "资金账户未登录或不存在"}})).into_response();
            };
            let mv: Decimal = a.positions.iter().map(|(c, (q, _))| m.prices.get(c).copied().unwrap_or_default() * Decimal::from(*q)).sum();
            ok(&id, json!({"Currency":"人民币","Balance": s(a.cash),"Cash": s(a.cash),"Asset": s(a.cash + mv),"MarketValue": s(mv),"TotalFreeze":"0.00","CloseProfit":"0.00","CurrentEquity":"0.00","PreviousEquity":"0.00","ProfitLoss":"0.00","TotalMargin":"0.00"}))
        }
        "query_stock_positions" => {
            let h = p.get("account_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let Some(a) = by_handle(h) else { return ok(&id, json!({"Value": []})) };
            let v: Vec<Value> = a.positions.iter().map(|(c, (q, cost))| json!({"Code": c, "Cbj": format!("{:.4}", cost), "TotalVol": q.to_string(), "CanUseVol": q.to_string()})).collect();
            ok(&id, json!({ "Value": v }))
        }
        "query_stock_orders" => {
            let h = p.get("account_id").and_then(|v| v.as_i64()).unwrap_or(0);
            let Some(a) = by_handle(h) else { return ok(&id, json!({"Value": []})) };
            // 字段按 2026-11-30 实测：没有 WtDate；BSFlag、Status 是数字；价格 3 位小数
            let v: Vec<Value> = a.orders.iter().filter(|o| o.confirmed).map(|o| json!({
                "Wtbh": o.wtbh, "Code": o.code, "Time": o.time, "KPFlag": 0, "WTFS": 0,
                "BSFlag": if o.side == Side::Buy { 0 } else { 1 },
                "Status": if o.cancelled { if o.shown > 0 { 4 } else { 5 } } else if o.shown >= o.vol { 3 } else if o.shown > 0 { 2 } else { 1 },
                "WtPrice": format!("{:.3}", o.price), "WtVol": o.vol.to_string(),
                "CjPrice": if o.shown > 0 { format!("{:.3}", o.price) } else { "0.000".into() }, "CjVol": o.shown.to_string(),
            })).collect();
            ok(&id, json!({ "Value": v }))
        }
        "get_stock_info_batch" | "get_more_info_batch" => {
            // 模拟资料：总股本 100 亿股；涨跌停按 ±10%；代码含 "ST" 的视为 ST（虚构）
            let list: Vec<String> = p.get("stock_list").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            let mut v = serde_json::Map::new();
            for c in list {
                let px = m.prices.get(&c).copied().unwrap_or(Decimal::new(1000, 2));
                let item = if method == "get_stock_info_batch" {
                    json!({"Name": format!("示例{}", &c[..6.min(c.len())]), "IsSTGP": "0", "J_zgb": "1000000.00", "ActiveCapital": "800000.00", "MinPrice": "0.01", "rs_hyname": "示例行业"})
                } else {
                    json!({"ZTPrice": format!("{:.2}", px * Decimal::new(11, 1)), "DTPrice": format!("{:.2}", px * Decimal::new(9, 1)), "TPFlag": "0", "HqDate": chrono::Local::now().format("%Y%m%d").to_string()})
                };
                v.insert(c, item);
            }
            ok(&id, json!({ "Value": v }))
        }
        "get_market_snapshot" => {
            let c = p.get("stock_code").and_then(|v| v.as_str()).unwrap_or("");
            let px = m.prices.get(c).copied().unwrap_or(Decimal::new(1000, 2));
            ok(&id, json!({"Now": format!("{:.2}", px), "LastClose": format!("{:.2}", px), "Volume": "1000"}))
        }
        _ => Json(json!({"id": id, "error": {"code": -32601, "message": "MCP不支持该tqcenter方法名"}})).into_response(),
    }
}

#[derive(Deserialize)]
struct Place {
    account: String,
    code: String,
    side: String,
    vol: i64,
    price: Decimal,
}

async fn control(State(st): State<Shared>, Json(c): Json<Value>) -> impl IntoResponse {
    let mut m = st.lock().await;
    if let Some(d) = c.get("down").and_then(|v| v.as_bool()) {
        m.down = d;
    }
    if let Some(f) = c.get("fast").and_then(|v| v.as_bool()) {
        m.fast = f;
    }
    if let Some(f) = c.get("auto_confirm").and_then(|v| v.as_bool()) {
        m.auto_confirm = f;
    }
    if let Some(r) = c.get("reject_next").and_then(|v| v.as_str()) {
        m.reject_next = Some(r.to_string());
    }
    if c.get("confirm").and_then(|v| v.as_bool()) == Some(true) {
        for a in m.accounts.values_mut() {
            for o in &mut a.orders {
                o.confirmed = true;
            }
        }
    }
    if let Some(d) = c.get("stale_orders").and_then(|v| v.as_bool()) {
        m.stale_orders = d;
        if !d {
            // 相当于重启客户端后委托列表刷新
            for a in m.accounts.values_mut() {
                for o in &mut a.orders {
                    o.shown = o.filled;
                }
            }
        }
    }
    for (key, val) in [("logout", false), ("login", true)] {
        if let Some(acc) = c.get(key).and_then(|v| v.as_str()) {
            if let Some(a) = m.accounts.get_mut(acc) {
                a.logged_in = val;
            }
        }
    }
    if let Some(pl) = c.get("place").and_then(|v| serde_json::from_value::<Place>(v.clone()).ok()) {
        m.seq += 1;
        let wtbh = format!("{:06}", m.seq);
        if let Some(a) = m.accounts.get_mut(&pl.account) {
            a.orders.push(MockOrder {
                wtbh,
                code: pl.code,
                side: if pl.side.contains('卖') { Side::Sell } else { Side::Buy },
                vol: pl.vol,
                price: pl.price,
                filled: 0,
                shown: 0,
                confirmed: true,
                created: std::time::Instant::now(),
                cancelled: false,
                time: chrono::Local::now().format("%H%M%S").to_string(),
            });
        }
    }
    Json(json!({"ok": true, "down": m.down}))
}

async fn state(State(st): State<Shared>) -> impl IntoResponse {
    let m = st.lock().await;
    let accs: Vec<Value> = m.accounts.iter().map(|(k, a)| json!({
        "account": k, "handle": a.handle, "logged_in": a.logged_in, "cash": a.cash.to_string(),
        "positions": a.positions.iter().map(|(c, (q, _))| json!([c, q])).collect::<Vec<_>>(),
        "orders": a.orders.iter().map(|o| json!([o.wtbh, o.code, o.filled, o.vol])).collect::<Vec<_>>(),
    })).collect();
    Json(json!({"down": m.down, "accounts": accs}))
}
