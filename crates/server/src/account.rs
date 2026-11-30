//! 第 4 阶段「算得准」：费率、客户层记录与份额批次、托管估值表导入与三方核对、收益与客户实得、相关预警。
//! 对外口径以托管为准（估值表的单位净值、份额）。口径见 docs/40-第4阶段实施.md。

use crate::auth::{audit, bad, ApiError, User};
use crate::contract::{thousands, today, yuan};
use crate::monitor::Desired;
use crate::state::AppState;
use alphahelm_core::perf::{self, Lot, NavPoint};
use alphahelm_core::valuation;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use base64::Engine;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

type R<T> = Result<T, ApiError>;

async fn pid_of(st: &AppState, code: &str) -> R<i64> {
    sqlx::query_scalar("SELECT id FROM product WHERE code = $1").bind(code).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有产品 {code}")))
}

// ---------- 费率 ----------

#[derive(Deserialize)]
pub struct FeeReq {
    mgmt_rate: Decimal,
    custody_rate: Decimal,
    perf_rate: Decimal,
    #[serde(default = "default_months")]
    perf_months: Vec<i32>,
    effective_on: Option<NaiveDate>,
    #[serde(default)]
    note: String,
}
fn default_months() -> Vec<i32> {
    vec![12]
}

pub async fn set_fees(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<FeeReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let pid = pid_of(&st, &code).await?;
    let ok = |x: Decimal, max: Decimal| x >= Decimal::ZERO && x <= max;
    if !ok(r.mgmt_rate, Decimal::new(1, 1)) || !ok(r.custody_rate, Decimal::new(1, 1)) || !ok(r.perf_rate, Decimal::new(5, 1)) {
        return Err(bad("费率按小数填写：管理费、托管费不超过 0.1（10%），业绩报酬不超过 0.5（50%）"));
    }
    if r.perf_months.is_empty() || r.perf_months.iter().any(|m| !(1..=12).contains(m)) {
        return Err(bad("业绩报酬计提月份应为 1–12"));
    }
    sqlx::query("INSERT INTO fee_rule(product_id, effective_on, mgmt_rate, custody_rate, perf_rate, perf_months, note, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
        .bind(pid)
        .bind(r.effective_on.unwrap_or_else(today))
        .bind(r.mgmt_rate)
        .bind(r.custody_rate)
        .bind(r.perf_rate)
        .bind(&r.perf_months)
        .bind(r.note.trim())
        .bind(u.id)
        .execute(&st.db)
        .await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "费率", None, Some(json!({"mgmt": r.mgmt_rate, "custody": r.custody_rate, "perf": r.perf_rate, "months": r.perf_months}))).await;
    invalidate().await;
    st.changed("account");
    Ok(Json(json!({"ok": true})))
}

// ---------- 客户层记录与批次 ----------

#[derive(Deserialize)]
pub struct FlowReq {
    client: String,
    /// 认购 / 申购 / 赎回
    kind: String,
    confirm_on: NaiveDate,
    /// 份额（正数）
    units: Decimal,
    /// 金额（正数：认购申购为客户投入，赎回为客户取回）
    amount: Decimal,
    nav: Decimal,
    #[serde(default)]
    r#ref: String,
}

async fn lots_of(st: &AppState, pid: i64) -> anyhow::Result<Vec<(Lot, i64)>> {
    let rows: Vec<(i64, String, i64, NaiveDate, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT l.id, c.code, l.client_id, l.confirm_on, l.nav, l.hwm, l.remaining FROM lot l JOIN client c ON c.id = l.client_id WHERE l.product_id = $1 ORDER BY l.confirm_on, l.id",
    )
    .bind(pid)
    .fetch_all(&st.db)
    .await?;
    Ok(rows.into_iter().map(|(id, c, cid, d, nav, hwm, rem)| (Lot { id, client: c, date: d, nav, hwm, remaining: rem }, cid)).collect())
}

pub async fn add_flow(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<FlowReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let pid = pid_of(&st, &code).await?;
    let cid: i64 = sqlx::query_scalar("SELECT id FROM client WHERE code = $1").bind(&r.client).fetch_optional(&st.db).await?.ok_or_else(|| bad(format!("没有客户 {}", r.client)))?;
    if r.units <= Decimal::ZERO || r.amount <= Decimal::ZERO || r.nav <= Decimal::ZERO {
        return Err(bad("份额、金额、确认净值都应大于 0"));
    }
    let is_in = ["认购", "申购"].contains(&r.kind.as_str());
    if !is_in && r.kind != "赎回" {
        return Err(bad("类型只能是认购、申购、赎回（分红走分红流程）"));
    }
    let mut tx = st.db.begin().await?;
    let (units, amount) = if is_in { (r.units, -r.amount) } else { (-r.units, r.amount) };
    let fid: i64 = sqlx::query_scalar("INSERT INTO client_flow(product_id, client_id, kind, confirm_on, units, amount, nav, ref, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id")
        .bind(pid)
        .bind(cid)
        .bind(&r.kind)
        .bind(r.confirm_on)
        .bind(units)
        .bind(amount)
        .bind(r.nav)
        .bind(r.r#ref.trim())
        .bind(u.id)
        .fetch_one(&mut *tx)
        .await?;
    let mut perf_note = Value::Null;
    if is_in {
        sqlx::query("INSERT INTO lot(product_id, client_id, flow_id, confirm_on, nav, hwm, units, remaining) VALUES ($1,$2,$3,$4,$5,$5,$6,$6)")
            .bind(pid)
            .bind(cid)
            .bind(fid)
            .bind(r.confirm_on)
            .bind(r.nav)
            .bind(r.units)
            .execute(&mut *tx)
            .await?;
    } else {
        let lots: Vec<Lot> = lots_of(&st, pid).await?.into_iter().map(|x| x.0).collect();
        let take = perf::fifo_redeem(&lots, &r.client, r.units).map_err(bad)?;
        let rate: Decimal = sqlx::query_scalar("SELECT perf_rate FROM fee_rule WHERE product_id = $1 AND effective_on <= $2 ORDER BY effective_on DESC, id DESC LIMIT 1").bind(pid).bind(r.confirm_on).fetch_optional(&mut *tx).await?.unwrap_or_default();
        let mut fees = vec![];
        for (lid, q) in &take {
            let l = lots.iter().find(|l| l.id == *lid).unwrap();
            fees.push(json!({"lot": lid, "units": q, "hwm": l.hwm, "fee": perf::perf_fee(l, r.nav, *q, rate)}));
            sqlx::query("UPDATE lot SET remaining = remaining - $2 WHERE id = $1").bind(lid).bind(q).execute(&mut *tx).await?;
        }
        perf_note = json!({"lots": fees, "note": "赎回份额按先进先出扣减；业绩报酬为按高水位法估算，以 TA 确认为准"});
    }
    tx.commit().await?;
    invalidate().await;
    audit(&st, Some(u.id), &format!("product:{code}"), &format!("录入{}", r.kind), None, Some(json!({"client": r.client, "confirm_on": r.confirm_on, "units": r.units, "amount": r.amount, "nav": r.nav, "perf": perf_note}))).await;
    st.changed("account");
    Ok(Json(json!({"ok": true, "perf": perf_note})))
}

// ---------- 托管估值表 ----------

#[derive(Deserialize)]
pub struct ValuationReq {
    file_name: String,
    /// 文件内容（base64）
    content: String,
    /// 解析不出日期时手工指定
    date: Option<NaiveDate>,
    #[serde(default)]
    confirm: bool,
}

fn rows_of(name: &str, bytes: &[u8]) -> Result<Vec<Vec<String>>, String> {
    let lower = name.to_lowercase();
    if lower.ends_with(".xlsx") || lower.ends_with(".xls") || lower.ends_with(".xlsm") {
        use calamine::Reader;
        let mut wb = calamine::open_workbook_auto_from_rs(std::io::Cursor::new(bytes.to_vec())).map_err(|e| format!("无法读取 Excel：{e}"))?;
        let sheet = wb.sheet_names().first().cloned().ok_or("Excel 里没有工作表")?;
        let range = wb.worksheet_range(&sheet).map_err(|e| format!("无法读取工作表：{e}"))?;
        Ok(range.rows().map(|r| r.iter().map(|c| c.to_string()).collect()).collect())
    } else {
        // CSV：先按 UTF-8，失败按 GBK（国内托管行常见）
        let text = match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => encoding_rs::GBK.decode(bytes).0.into_owned(),
        };
        Ok(valuation::csv_rows(&text))
    }
}

pub async fn import_valuation(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<ValuationReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let pid = pid_of(&st, &code).await?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(r.content.trim()).map_err(|_| bad("文件内容不是有效的 base64"))?;
    if bytes.len() > 5 * 1024 * 1024 {
        return Err(bad("文件超过 5 MB"));
    }
    let rows = rows_of(&r.file_name, &bytes).map_err(bad)?;
    let p = valuation::parse(&rows).map_err(|e| bad(format!("解析失败：{e}")))?;
    let date = r.date.or(p.date).ok_or_else(|| bad("没有识别出估值日期，请手工指定"))?;
    let preview = json!({"date": date, "nav": p.nav, "cum_nav": p.cum_nav, "net_asset": p.net_asset, "units": p.units, "cash": p.cash, "stocks": p.stocks, "product_name": p.product_name, "warnings": p.warnings});
    if !r.confirm {
        return Ok(Json(json!({"preview": preview})));
    }
    let custodian: Option<String> = sqlx::query_scalar("SELECT custodian FROM product WHERE id = $1").bind(pid).fetch_one(&st.db).await?;
    let mut tx = st.db.begin().await?;
    let vid: i64 = sqlx::query_scalar("INSERT INTO valuation(product_id, val_date, nav, cum_nav, net_asset, units, cash, file_name, custodian, created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id")
        .bind(pid)
        .bind(date)
        .bind(p.nav)
        .bind(p.cum_nav)
        .bind(p.net_asset)
        .bind(p.units)
        .bind(p.cash)
        .bind(&r.file_name)
        .bind(custodian)
        .bind(u.id)
        .fetch_one(&mut *tx)
        .await?;
    for l in &p.stocks {
        sqlx::query("INSERT INTO valuation_line(valuation_id, subject, code, name, qty, cost, mv) VALUES ($1,$2,$3,$4,$5,$6,$7)")
            .bind(vid)
            .bind(&l.subject)
            .bind(&l.code)
            .bind(&l.name)
            .bind(l.qty)
            .bind(l.cost)
            .bind(l.mv)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    let diffs = reconcile(&st, pid, vid, date, &p).await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "导入估值表", None, Some(json!({"date": date, "nav": p.nav, "units": p.units, "file": r.file_name, "diffs": diffs}))).await;
    crate::contract::reload(&st).await?;
    invalidate().await;
    st.changed("account");
    Ok(Json(json!({"ok": true, "preview": preview, "diffs": diffs})))
}

/// 三方核对：估值表 ↔ 当日最新的券商快照（收盘后持仓不再变化，最新的就是日终状态）；份额 ↔ 批次合计
async fn reconcile(st: &AppState, pid: i64, vid: i64, date: NaiveDate, p: &valuation::Parsed) -> anyhow::Result<usize> {
    let snap: Option<Value> = sqlx::query_scalar(
        "SELECT content FROM snapshot WHERE product_id = $1 AND ((kind = 'eod' AND biz_date = $2) OR (kind = 'change' AND (reported_at AT TIME ZONE 'Asia/Shanghai')::date = $2))
         ORDER BY reported_at DESC, (kind = 'eod') DESC LIMIT 1",
    )
    .bind(pid)
    .bind(date)
    .fetch_optional(&st.db)
    .await?;
    let mut items: Vec<(String, Option<Decimal>, Option<Decimal>)> = vec![];
    if let Some(s) = &snap {
        let pos: Vec<alphahelm_core::tdx::Position> = serde_json::from_value(s["positions"].clone()).unwrap_or_default();
        let mut broker: BTreeMap<String, Decimal> = pos.iter().filter(|x| x.total_vol != 0).map(|x| (x.code.clone(), Decimal::from(x.total_vol))).collect();
        for l in &p.stocks {
            let code = l.code.clone().unwrap_or_default();
            let b = broker.remove(&code);
            if l.qty != b {
                items.push((code, l.qty, b));
            }
        }
        for (code, q) in broker {
            items.push((code, None, Some(q)));
        }
        let asset: alphahelm_core::tdx::Asset = serde_json::from_value(s["asset"].clone()).unwrap_or_default();
        let bcash = asset.cash + asset.total_freeze;
        if let Some(c) = p.cash {
            if (c - bcash).abs() > Decimal::ONE {
                items.push(("现金".into(), Some(c), Some(bcash)));
            }
        }
    }
    let lots: Decimal = sqlx::query_scalar("SELECT COALESCE(sum(remaining), 0) FROM lot WHERE product_id = $1").bind(pid).fetch_one(&st.db).await?;
    if lots > Decimal::ZERO && (lots - p.units).abs() > Decimal::new(1, 2) {
        items.push(("份额".into(), Some(p.units), Some(lots)));
    }
    // 同一估值日之前的待查项：这次没有差异的标为已消除
    sqlx::query("UPDATE recon SET status = '已消除', updated_at = now() WHERE product_id = $1 AND val_date = $2 AND status = '待查'").bind(pid).bind(date).execute(&st.db).await?;
    for (item, c, b) in &items {
        sqlx::query("INSERT INTO recon(product_id, val_date, valuation_id, item, custody, broker) VALUES ($1,$2,$3,$4,$5,$6)").bind(pid).bind(date).bind(vid).bind(item).bind(c).bind(b).execute(&st.db).await?;
    }
    if snap.is_none() {
        tracing::info!("产品 {pid} 估值日 {date} 没有券商快照，只核对份额");
    }
    Ok(items.len())
}

#[derive(Deserialize)]
pub struct ExplainReq {
    note: String,
}

pub async fn explain_recon(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<ExplainReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    if r.note.trim().is_empty() {
        return Err(bad("请写明差异原因"));
    }
    let n = sqlx::query("UPDATE recon SET status = '已解释', note = $2, updated_by = $3, updated_at = now() WHERE id = $1 AND status = '待查'").bind(id).bind(r.note.trim()).bind(u.id).execute(&st.db).await?.rows_affected();
    if n == 0 {
        return Err(bad("这项差异不是待查状态"));
    }
    audit(&st, Some(u.id), &format!("recon:{id}"), "解释差异", None, Some(json!({"note": r.note}))).await;
    invalidate().await;
    st.changed("account");
    Ok(Json(json!({"ok": true})))
}

// ---------- 赚得怎么样：委托页汇总 ----------

pub async fn accounting(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let pid = pid_of(&st, &code).await?;
    let fee: Option<(Decimal, Decimal, Decimal, Vec<i32>, NaiveDate)> = sqlx::query_as("SELECT mgmt_rate, custody_rate, perf_rate, perf_months, effective_on FROM fee_rule WHERE product_id = $1 AND effective_on <= $2 ORDER BY effective_on DESC, id DESC LIMIT 1")
        .bind(pid)
        .bind(today())
        .fetch_optional(&st.db)
        .await?;
    // 每个估值日一条：托管优先，没有托管的日子用自算
    #[allow(clippy::type_complexity)]
    let vals: Vec<(i64, NaiveDate, Decimal, Option<Decimal>, Decimal, Decimal, Option<Decimal>, String, DateTime<Utc>, String, Option<Value>)> = sqlx::query_as(
        "SELECT DISTINCT ON (val_date) id, val_date, nav, cum_nav, net_asset, units, cash, file_name, created_at, source, detail FROM valuation WHERE product_id = $1 ORDER BY val_date DESC, (source = '托管') DESC, id DESC",
    )
    .bind(pid)
    .fetch_all(&st.db)
    .await?;
    let flows: Vec<(i64, String, String, NaiveDate, Decimal, Decimal, Decimal, String)> = sqlx::query_as(
        "SELECT f.id, c.code, f.kind, f.confirm_on, f.units, f.amount, f.nav, f.ref FROM client_flow f JOIN client c ON c.id = f.client_id WHERE f.product_id = $1 ORDER BY f.confirm_on, f.id",
    )
    .bind(pid)
    .fetch_all(&st.db)
    .await?;
    let lots = lots_of(&st, pid).await?;
    let recon: Vec<(i64, NaiveDate, String, Option<Decimal>, Option<Decimal>, String, Option<String>)> =
        sqlx::query_as("SELECT id, val_date, item, custody, broker, status, note FROM recon WHERE product_id = $1 AND status <> '已消除' ORDER BY val_date DESC, id LIMIT 50").bind(pid).fetch_all(&st.db).await?;

    // 净值序列（托管）；分红按除息日（现金分红、红利再投资记录的确认日）的每份金额
    // 现金分红记录的 nav 列存每份分红（见 dividend）
    let mut div_by_date: HashMap<NaiveDate, Decimal> = HashMap::new();
    let div_per_unit: Vec<(NaiveDate, Decimal)> = sqlx::query_as("SELECT confirm_on, max(nav) FROM client_flow WHERE product_id = $1 AND kind = '现金分红' GROUP BY 1").bind(pid).fetch_all(&st.db).await.unwrap_or_default();
    for (d, x) in div_per_unit {
        div_by_date.insert(d, x);
    }
    let points: Vec<NavPoint> = vals.iter().rev().map(|v| NavPoint { date: v.1, nav: v.2, dividend: div_by_date.get(&v.1).copied().unwrap_or_default() }).collect();
    let stats = perf::nav_stats(&points);
    let latest = vals.first();

    // 客户实得：按持有人
    let mut by_client: BTreeMap<String, Vec<(NaiveDate, Decimal)>> = BTreeMap::new();
    for f in &flows {
        if f.2 != "冲销" && f.2 != "红利再投资" {
            by_client.entry(f.1.clone()).or_default().push((f.3, f.5));
        }
    }
    let rate = fee.as_ref().map(|f| f.2).unwrap_or_default();
    let clients: Vec<Value> = by_client
        .iter()
        .map(|(c, fs)| {
            let units: Decimal = lots.iter().filter(|(l, _)| &l.client == c).map(|(l, _)| l.remaining).sum();
            let nav = latest.map(|v| v.2).unwrap_or_default();
            let r = perf::client_result(fs, units, nav, latest.map_or(today(), |v| v.1));
            let accrued: Decimal = lots.iter().filter(|(l, _)| &l.client == c).map(|(l, _)| perf::perf_fee(l, nav, l.remaining, rate)).sum();
            json!({"client": c, "units": units, "result": r, "perf_fee_accrued": accrued})
        })
        .collect();
    // 固定费用：按最新资产净值估算的日计提
    let daily = match (&fee, latest) {
        (Some(f), Some(v)) => Some(json!({"mgmt": perf::daily_fee(v.4, f.0), "custody": perf::daily_fee(v.4, f.1)})),
        _ => None,
    };
    let names: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM client").fetch_all(&st.db).await?.into_iter().collect();
    Ok(Json(json!({
        "fee": fee.map(|f| json!({"mgmt_rate": f.0, "custody_rate": f.1, "perf_rate": f.2, "perf_months": f.3, "effective_on": f.4})),
        "daily_fee": daily,
        "latest": latest.map(|v| json!({"date": v.1, "nav": v.2, "cum_nav": v.3, "net_asset": v.4, "units": v.5, "cash": v.6, "file": v.7, "at": v.8, "source": v.9, "detail": v.10})),
        "valuations": vals.iter().take(60).map(|v| json!({"date": v.1, "nav": v.2, "net_asset": v.4, "units": v.5, "source": v.9})).collect::<Vec<_>>(),
        "self_points": vals.iter().filter(|v| v.9 == "自算").count(),
        "stats": stats,
        "clients": clients,
        "lots": lots.iter().map(|(l, cid)| json!({"id": l.id, "client": l.client, "name": names.get(cid), "date": l.date, "nav": l.nav, "hwm": l.hwm, "remaining": l.remaining})).collect::<Vec<_>>(),
        "flows": flows.iter().rev().take(50).map(|f| json!({"id": f.0, "client": f.1, "kind": f.2, "confirm_on": f.3, "units": f.4, "amount": f.5, "nav": f.6, "ref": f.7})).collect::<Vec<_>>(),
        "recon": recon.iter().map(|r| json!({"id": r.0, "date": r.1, "item": r.2, "custody": r.3, "broker": r.4, "status": r.5, "note": r.6})).collect::<Vec<_>>(),
    })))
}

// ---------- 预警 ----------

pub async fn alerts(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<Vec<Desired>> {
    let t = today();
    let local = now.with_timezone(&chrono_tz::Asia::Shanghai);
    let mut out = vec![];
    // 只对已经开始导入估值表的产品检查「未到」
    let latest: Vec<(String, String, NaiveDate)> =
        sqlx::query_as("SELECT p.code, p.name, max(v.val_date) FROM valuation v JOIN product p ON p.id = v.product_id WHERE p.status = '存续' AND v.source = '托管' GROUP BY 1, 2").fetch_all(&st.db).await?;
    let due = crate::tradingcal::prev(t);
    if crate::tradingcal::is_trading(t) && local.format("%H:%M").to_string().as_str() >= "12:00" {
        for (code, name, last) in &latest {
            if *last < due {
                out.push(Desired {
                    rule: "valuation.missing",
                    object_kind: "product",
                    object_ref: code.clone(),
                    subject: due.to_string(),
                    level: "需处理",
                    category: "核对",
                    title: format!("{code} {name} {due} 的估值表还没导入"),
                    detail: json!({"trigger": format!("最近一份估值表是 {last}；T+1 中午 12:00 应到"), "diag": {"what": "托管估值表未到或未导入。", "cause": "", "steps": ["向托管行索取估值表，在委托页「赚得怎么样」导入"], "rule": "核对 · 估值表未到（T+1 12:00）"}}),
                    roles: vec!["运营"],
                });
            }
        }
    }
    let recon: Vec<(String, String, NaiveDate, i64, String)> = sqlx::query_as(
        "SELECT p.code, p.name, r.val_date, count(*), string_agg(r.item || '：托管 ' || COALESCE(r.custody::text, '无') || ' / 券商 ' || COALESCE(r.broker::text, '无'), '；')
         FROM recon r JOIN product p ON p.id = r.product_id WHERE r.status = '待查' GROUP BY 1, 2, 3",
    )
    .fetch_all(&st.db)
    .await?;
    for (code, name, date, n, items) in recon {
        out.push(Desired {
            rule: "recon.diff",
            object_kind: "product",
            object_ref: code.clone(),
            subject: date.to_string(),
            level: "需处理",
            category: "核对",
            title: format!("{code} {name} {date} 估值表与券商不一致（{n} 项）"),
            detail: json!({"trigger": items, "diag": {"what": "托管估值表与当日券商数据（或份额批次）不一致。", "cause": "常见原因：送转股、新股、在途资金的到账时间差，或份额批次漏录。", "steps": ["在委托页「赚得怎么样」逐项核对，写明原因后标为已解释"], "rule": "核对 · 三方核对差异"}}),
            roles: vec!["运营"],
        });
    }
    // 业绩报酬计提时点前 5 天
    let fees: Vec<(String, String, Vec<i32>)> = sqlx::query_as(
        "SELECT DISTINCT ON (f.product_id) p.code, p.name, f.perf_months FROM fee_rule f JOIN product p ON p.id = f.product_id WHERE f.effective_on <= $1 AND f.perf_rate > 0 AND p.status = '存续' ORDER BY f.product_id, f.effective_on DESC, f.id DESC",
    )
    .bind(t)
    .fetch_all(&st.db)
    .await?;
    for (code, name, months) in fees {
        if let Some(d) = months.iter().filter_map(|m| crate::tradingcal::last_of_month(t.year(), *m as u32)).find(|d| (*d - t).num_days() >= 0 && (*d - t).num_days() <= 5) {
            out.push(Desired {
                rule: "fee.perf_due",
                object_kind: "product",
                object_ref: code.clone(),
                subject: d.to_string(),
                level: "知会",
                category: "约定",
                title: format!("{code} {name} 业绩报酬 {d} 计提"),
                detail: json!({"trigger": format!("按合同在 {d} 计提业绩报酬（高水位法，按份额批次）"), "diag": {"what": "业绩报酬计提时点临近。", "cause": "", "steps": ["在委托页查看各批次的预计业绩报酬，计提日后按 TA 确认录入"], "rule": "约定 · 业绩报酬计提（前 5 天）"}}),
                roles: vec!["运营"],
            });
        }
    }
    // 自算与托管的差异（同一天都有时）
    let pairs: Vec<(String, String, NaiveDate, Decimal, Decimal)> = sqlx::query_as(
        "SELECT p.code, p.name, c.val_date, c.nav, s.nav FROM
           (SELECT DISTINCT ON (product_id, val_date) product_id, val_date, nav FROM valuation WHERE source = '托管' ORDER BY product_id, val_date, id DESC) c
           JOIN (SELECT DISTINCT ON (product_id, val_date) product_id, val_date, nav FROM valuation WHERE source = '自算' ORDER BY product_id, val_date, id DESC) s USING (product_id, val_date)
           JOIN product p ON p.id = c.product_id
         WHERE c.val_date >= $1 AND abs(s.nav - c.nav) / c.nav > 0.005",
    )
    .bind(t - chrono::Duration::days(10))
    .fetch_all(&st.db)
    .await?;
    for (code, name, d, c, s) in pairs {
        out.push(Desired {
            rule: "valuation.self_diff",
            object_kind: "product",
            object_ref: code.clone(),
            subject: d.to_string(),
            level: "关注",
            category: "核对",
            title: format!("{code} {name} {d} 自算净值 {s} 与托管 {c} 相差超过 0.5%"),
            detail: json!({"trigger": format!("托管 {c} / 自算 {s}"), "diag": {"what": "系统自算的单位净值与托管估值表差异较大。", "cause": "常见原因：漏录申购赎回或分红、费率不对、有未入账的负债或收入、收盘价来源不同。", "steps": ["核对客户层记录和费率", "以托管为准；差异原因写进备注"], "rule": "核对 · 自算与托管差异（0.5%）"}}),
            roles: vec!["运营"],
        });
    }
    // 目标偏离：按托管净值，年化低于目标且剩余期限不足一年，或最大回撤超过客户可承受的水平
    let series: Vec<(i64, String, String, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT DISTINCT ON (v.product_id, v.val_date) v.product_id, p.code, p.name, v.val_date, v.nav FROM valuation v JOIN product p ON p.id = v.product_id WHERE p.status = '存续' ORDER BY v.product_id, v.val_date, (v.source = '托管') DESC, v.id DESC",
    )
    .fetch_all(&st.db)
    .await?;
    let mut by: BTreeMap<i64, (String, String, Vec<NavPoint>)> = BTreeMap::new();
    for (pid, code, name, d, nav) in series {
        by.entry(pid).or_insert_with(|| (code, name, vec![])).2.push(NavPoint { date: d, nav, dividend: Decimal::ZERO });
    }
    let goals: Vec<(i64, Option<Decimal>, Option<Decimal>, Option<NaiveDate>)> = {
        let c = st.contracts.read().await;
        c.holders
            .iter()
            .flat_map(|(pid, hs)| hs.iter().filter(|h| h.status == "存续").filter_map(|h| c.objectives.get(&(*pid, h.client_id)).map(|o| (*pid, o.content.target_return, o.content.max_drawdown, o.content.term_end))))
            .collect()
    };
    for (pid, (code, name, pts)) in by {
        let Some(s) = perf::nav_stats(&pts) else { continue };
        let mine: Vec<_> = goals.iter().filter(|g| g.0 == pid).collect();
        let target = mine.iter().filter_map(|g| g.1).max();
        let max_dd = mine.iter().filter_map(|g| g.2).min();
        let term = mine.iter().filter_map(|g| g.3).min();
        let mut why = vec![];
        if let (Some(a), Some(tg), Some(end)) = (s.annual, target, term) {
            if a < tg && (end - t).num_days() < 365 {
                why.push(format!("年化 {a}% 低于目标 {tg}%，距到期 {} 天", (end - t).num_days()));
            }
        }
        if let Some(m) = max_dd.filter(|m| s.max_drawdown > *m) {
            why.push(format!("最大回撤 {}% 超过客户可承受的 {m}%", s.max_drawdown));
        }
        if !why.is_empty() {
            out.push(Desired {
                rule: "goal.off_track",
                object_kind: "product",
                object_ref: code.clone(),
                subject: String::new(),
                level: "需处理",
                category: "收益",
                title: format!("{code} {name} 偏离客户目标：{}", why.join("；")),
                detail: json!({"trigger": format!("托管净值 {} 至 {}：区间 {}%，年化 {}，最大回撤 {}%", s.from, s.to, s.ret, s.annual.map_or("—".into(), |a| format!("{a}%")), s.max_drawdown), "diag": {"what": "按托管净值，这份委托偏离签约时的目标。", "cause": "", "steps": ["与客户沟通现状和后续安排", "评估是否调整组合或 Mandate"], "rule": "收益 · 目标偏离"}}),
                roles: vec!["经理"],
            });
        }
    }
    let _ = (thousands, yuan);
    Ok(out)
}

// 核对类规则每 10 秒算一次，期间沿用上次的结果（避免每秒查询）；还没算过时立即计算，
// 否则启动后第一轮会把已有预警当成消失而关闭
fn store() -> &'static tokio::sync::Mutex<Option<(DateTime<Utc>, Vec<Desired>)>> {
    static S: std::sync::OnceLock<tokio::sync::Mutex<Option<(DateTime<Utc>, Vec<Desired>)>>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// 写入后让下一轮立即重算
pub async fn invalidate() {
    *store().lock().await = None;
}

pub async fn alerts_cached(st: &AppState, now: DateTime<Utc>) -> anyhow::Result<Vec<Desired>> {
    let mut g = store().lock().await;
    if let Some((at, v)) = g.as_ref() {
        if (now - *at).num_seconds() < 10 {
            return Ok(v.clone());
        }
    }
    let v = alerts(st, now).await?;
    *g = Some((now, v.clone()));
    Ok(v)
}

// ---------- 分红 ----------

#[derive(Deserialize)]
pub struct DividendReq {
    per_unit: Decimal,
    /// 权益登记日（除息、确认日）
    date: NaiveDate,
    #[serde(default)]
    confirm: bool,
}

/// 分红：每份分红不超过「单位净值 − 1」；按持有人的分红偏好拆成现金和再投资；
/// 再投资按除息后净值折算份额生成新批次；所有批次的高水位同步扣减每份分红。
/// 现金分红记录的 nav 列存每份分红，红利再投资记录的 nav 列存除息后净值。
pub async fn dividend(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<DividendReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let pid = pid_of(&st, &code).await?;
    let nav: Decimal = sqlx::query_scalar("SELECT nav FROM valuation WHERE product_id = $1 AND val_date <= $2 ORDER BY val_date DESC, (source = '托管') DESC, id DESC LIMIT 1")
        .bind(pid)
        .bind(r.date)
        .fetch_optional(&st.db)
        .await?
        .ok_or_else(|| bad("还没有这一天之前的托管估值表，无法检查可分配收益"))?;
    let lots = lots_of(&st, pid).await?;
    let mut units: BTreeMap<(String, i64), Decimal> = BTreeMap::new();
    for (l, cid) in &lots {
        *units.entry((l.client.clone(), *cid)).or_default() += l.remaining;
    }
    let prefs: HashMap<i64, String> = {
        let c = st.contracts.read().await;
        c.objectives.iter().filter(|((p, _), _)| *p == pid).map(|((_, cid), o)| (*cid, o.content.dividend_pref.clone().unwrap_or_else(|| "现金".into()))).collect()
    };
    let holders: Vec<(String, Decimal, String)> = units.iter().map(|((c, cid), u)| (c.clone(), *u, prefs.get(cid).cloned().unwrap_or_else(|| "现金".into()))).collect();
    if holders.is_empty() {
        return Err(bad("没有份额批次：先录入认购、申购"));
    }
    let shares = perf::dividend_split(&holders, r.per_unit, nav).map_err(bad)?;
    let cash_need: Decimal = shares.iter().filter(|s| s.mode == "现金").map(|s| s.amount).sum();
    let cash_now = {
        let live = st.live.read().await;
        live.accounts.get(&pid).and_then(|a| a.asset.as_ref()).map(|a| a.cash)
    };
    let enough = cash_now.is_some_and(|c| c >= cash_need);
    let preview = json!({"nav": nav, "ex_nav": nav - r.per_unit, "shares": shares, "cash_need": cash_need, "cash_now": cash_now, "cash_ok": enough});
    if !r.confirm {
        return Ok(Json(json!({"preview": preview})));
    }
    if !enough {
        return Err(bad(format!("现金不足以支付现金分红 {}：先准备现金", yuan(cash_need))));
    }
    let ex_nav = nav - r.per_unit;
    let ids: HashMap<String, i64> = units.keys().map(|(c, id)| (c.clone(), *id)).collect();
    let mut tx = st.db.begin().await?;
    for s in &shares {
        let cid = ids[&s.client];
        if s.mode == "现金" {
            sqlx::query("INSERT INTO client_flow(product_id, client_id, kind, confirm_on, units, amount, nav, ref, created_by) VALUES ($1,$2,'现金分红',$3,0,$4,$5,$6,$7)")
                .bind(pid)
                .bind(cid)
                .bind(r.date)
                .bind(s.amount)
                .bind(r.per_unit)
                .bind(format!("每份 {}", r.per_unit))
                .bind(u.id)
                .execute(&mut *tx)
                .await?;
        } else {
            let fid: i64 = sqlx::query_scalar("INSERT INTO client_flow(product_id, client_id, kind, confirm_on, units, amount, nav, ref, created_by) VALUES ($1,$2,'红利再投资',$3,$4,0,$5,$6,$7) RETURNING id")
                .bind(pid)
                .bind(cid)
                .bind(r.date)
                .bind(s.reinvest_units)
                .bind(ex_nav)
                .bind(format!("每份 {}，红利 {} 元", r.per_unit, s.amount))
                .bind(u.id)
                .fetch_one(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO lot(product_id, client_id, flow_id, confirm_on, nav, hwm, units, remaining) VALUES ($1,$2,$3,$4,$5,$5,$6,$6)")
                .bind(pid)
                .bind(cid)
                .bind(fid)
                .bind(r.date)
                .bind(ex_nav)
                .bind(s.reinvest_units)
                .execute(&mut *tx)
                .await?;
        }
    }
    sqlx::query("UPDATE lot SET hwm = GREATEST(hwm - $2, 0) WHERE product_id = $1 AND confirm_on < $3").bind(pid).bind(r.per_unit).bind(r.date).execute(&mut *tx).await?;
    tx.commit().await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "分红", None, Some(json!({"per_unit": r.per_unit, "date": r.date, "shares": shares}))).await;
    invalidate().await;
    st.changed("account");
    Ok(Json(json!({"ok": true, "preview": preview})))
}

// ---------- 自算净值（没有托管估值表时替代） ----------

/// 用当前券商数据和行情算一份估值：资产 = 现金 + 冻结 + Σ 现价 × 持仓；负债 = 从上一份托管估值日（没有就从最早的批次）起
/// 按费率逐日计提的管理费、托管费；份额 = 份额批次合计，没有批次用产品资料里的份额。业绩报酬只作参考，不扣。
pub async fn self_valuation(st: &AppState, pid: i64, date: NaiveDate) -> anyhow::Result<Option<Value>> {
    let lots: Decimal = sqlx::query_scalar("SELECT COALESCE(sum(remaining), 0) FROM lot WHERE product_id = $1").bind(pid).fetch_one(&st.db).await?;
    let first_lot: Option<NaiveDate> = sqlx::query_scalar("SELECT min(confirm_on) FROM lot WHERE product_id = $1").bind(pid).fetch_one(&st.db).await?;
    let last_custody: Option<(NaiveDate, Decimal)> =
        sqlx::query_as("SELECT val_date, net_asset FROM valuation WHERE product_id = $1 AND source = '托管' AND val_date <= $2 ORDER BY val_date DESC, id DESC LIMIT 1").bind(pid).bind(date).fetch_optional(&st.db).await?;
    let fee: Option<(Decimal, Decimal)> = sqlx::query_as("SELECT mgmt_rate, custody_rate FROM fee_rule WHERE product_id = $1 AND effective_on <= $2 ORDER BY effective_on DESC, id DESC LIMIT 1")
        .bind(pid)
        .bind(date)
        .fetch_optional(&st.db)
        .await?;
    let (gross, cash, mv, priced_all, product_units) = {
        let live = st.live.read().await;
        let Some(p) = live.products.get(&pid) else { return Ok(None) };
        let Some(acc) = live.accounts.get(&pid) else { return Ok(None) };
        let Some(asset) = &acc.asset else { return Ok(None) };
        let mut mv = Decimal::ZERO;
        let mut priced = true;
        for x in acc.positions.iter().filter(|x| x.total_vol > 0) {
            let px = match live.quotes.get(&x.code) {
                Some(q) if q.price > Decimal::ZERO => q.price,
                _ => {
                    priced = false;
                    x.cost
                }
            };
            mv += px * Decimal::from(x.total_vol);
        }
        let cash = asset.cash + asset.total_freeze;
        (cash + mv, cash, mv, priced, p.units)
    };
    let units = if lots > Decimal::ZERO { lots } else { match product_units { Some(u) if u > Decimal::ZERO => u, _ => return Ok(None) } };
    // 计提起点：上一份托管估值日（之后的费用尚未体现在托管数据里），否则最早的批次
    let since = last_custody.map(|x| x.0).or(first_lot);
    let days = since.map_or(0, |s| (date - s).num_days().max(0));
    let fees = match fee {
        Some((m, c)) => alphahelm_core::money::round_amount(gross * (m + c) * Decimal::from(days) / Decimal::from(365)),
        None => Decimal::ZERO,
    };
    let net = alphahelm_core::money::round_amount(gross - fees);
    let nav = (net / units).round_dp(4);
    Ok(Some(json!({
        "nav": nav, "net_asset": net, "units": units, "cash": alphahelm_core::money::round_amount(cash),
        "detail": {"gross": alphahelm_core::money::round_amount(gross), "market_value": alphahelm_core::money::round_amount(mv), "fees_accrued": fees, "fee_days": days, "fee_since": since,
                   "units_from": if lots > Decimal::ZERO { "份额批次" } else { "产品资料" }, "priced": if priced_all { "全部按行情" } else { "部分按成本价" }}
    })))
}

async fn store_self(st: &AppState, pid: i64, date: NaiveDate) -> anyhow::Result<Option<Value>> {
    store_self_as(st, pid, date, "系统自算").await
}

async fn store_self_as(st: &AppState, pid: i64, date: NaiveDate, file: &str) -> anyhow::Result<Option<Value>> {
    let Some(v) = self_valuation(st, pid, date).await? else { return Ok(None) };
    let d = |k: &str| v[k].as_str().and_then(|s| s.parse::<Decimal>().ok());
    sqlx::query("INSERT INTO valuation(product_id, val_date, nav, net_asset, units, cash, file_name, source, detail) VALUES ($1,$2,$3,$4,$5,$6,$8,'自算',$7)")
        .bind(pid)
        .bind(date)
        .bind(d("nav"))
        .bind(d("net_asset"))
        .bind(d("units"))
        .bind(d("cash"))
        .bind(&v["detail"])
        .bind(file)
        .execute(&st.db)
        .await?;
    Ok(Some(v))
}

/// 日终：每个存续产品生成一份自算估值（日终快照之后调用）；当天已有自动生成的就跳过（服务端重启不重复生成）
pub async fn end_of_day(st: &AppState) -> anyhow::Result<usize> {
    let pids: Vec<i64> = st.live.read().await.products.values().filter(|p| p.status == "存续").map(|p| p.id).collect();
    let mut n = 0;
    for pid in pids {
        let done: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM valuation WHERE product_id = $1 AND val_date = $2 AND source = '自算' AND file_name = '系统自算（日终）')").bind(pid).bind(today()).fetch_one(&st.db).await?;
        if done {
            continue;
        }
        if store_self_as(st, pid, today(), "系统自算（日终）").await?.is_some() {
            n += 1;
        }
    }
    invalidate().await;
    Ok(n)
}

/// 手动生成今天的自算估值（盘中也可以，按当前数据）
pub async fn self_now(State(st): State<AppState>, u: User, Path(code): Path<String>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let pid = pid_of(&st, &code).await?;
    let v = store_self(&st, pid, today()).await?.ok_or_else(|| bad("算不出：没有券商数据，或没有份额（份额批次和产品资料都没有）"))?;
    invalidate().await;
    st.changed("account");
    Ok(Json(json!({"ok": true, "valuation": v})))
}
