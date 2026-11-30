//! 第 2 阶段接口：客户与适当性证据、目标、签约、Mandate、事前检查、预警静默。
//! 写操作都记审计日志；evidence / objective / mandate 只追加。

use crate::auth::{audit, bad, ApiError, User};
use crate::contract::{self, book_of, keep_of, today};
use crate::state::{AppState, ProductRow};
use alphahelm_core::risk::{self, Objective, Rule, Trade, TradeSide, ALL_EVIDENCE};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};

type R<T> = Result<T, ApiError>;

async fn product_by_code(st: &AppState, code: &str) -> R<ProductRow> {
    st.live.read().await.products.values().find(|p| p.code == code).cloned().ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有产品 {code}")))
}

async fn client_id(st: &AppState, code: &str) -> R<i64> {
    sqlx::query_scalar("SELECT id FROM client WHERE code = $1").bind(code).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有客户 {code}")))
}

async fn reload(st: &AppState, what: &'static str) -> R<()> {
    contract::reload(st).await?;
    st.changed(what);
    Ok(())
}

/// 适当性证据清单：每一类的状态
fn evidence_status(c: &contract::ClientLive, today: NaiveDate) -> Vec<Value> {
    ALL_EVIDENCE
        .iter()
        .map(|k| match c.latest(k) {
            None => json!({"kind": k, "status": "缺失"}),
            Some(e) => {
                let status = match e.expires_on {
                    Some(d) if d < today => "已过期",
                    Some(d) if (d - today).num_days() <= 30 => "将到期",
                    _ => "有效",
                };
                json!({"kind": k, "status": status, "date": e.date, "expires_on": e.expires_on, "ref": e.ref_})
            }
        })
        .collect()
}

// ---------- 客户 ----------

pub async fn clients(State(st): State<AppState>, _u: User) -> R<Json<Value>> {
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let t = today();
    let mut v: Vec<Value> = c
        .clients
        .values()
        .map(|cl| {
            let ev = evidence_status(cl, t);
            let missing: Vec<&str> = ev.iter().filter(|e| e["status"] != "有效").filter_map(|e| e["kind"].as_str()).collect();
            let products: Vec<String> = c.holders.iter().filter(|(_, hs)| hs.iter().any(|h| h.client_id == cl.id && h.status == "存续")).filter_map(|(pid, _)| live.products.get(pid).map(|p| p.code.clone())).collect();
            json!({"code": cl.code, "name": cl.name, "kind": cl.kind, "risk_level": cl.risk_level, "status": cl.status, "evidence_issues": missing, "products": products})
        })
        .collect();
    v.sort_by(|a, b| a["code"].as_str().cmp(&b["code"].as_str()));
    Ok(Json(json!(v)))
}

#[derive(Deserialize)]
pub struct ClientReq {
    code: Option<String>,
    name: Option<String>,
    kind: Option<String>,
    risk_level: Option<String>,
    status: Option<String>,
    note: Option<String>,
}

fn check_client_fields(r: &ClientReq) -> R<()> {
    if let Some(k) = &r.kind {
        if !["个人", "机构"].contains(&k.as_str()) {
            return Err(bad("类型只能是「个人」或「机构」"));
        }
    }
    if let Some(l) = r.risk_level.as_deref().filter(|s| !s.is_empty()) {
        if !l.starts_with('C') || risk::level_num(l).is_none() {
            return Err(bad("风险等级应为 C1–C5"));
        }
    }
    if let Some(s) = &r.status {
        if !["潜在", "存续", "已退出"].contains(&s.as_str()) {
            return Err(bad("状态只能是潜在、存续、已退出"));
        }
    }
    Ok(())
}

pub async fn create_client(State(st): State<AppState>, u: User, Json(r): Json<ClientReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    check_client_fields(&r)?;
    let code = r.code.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| bad("请填写客户编号"))?.to_string();
    let name = r.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| bad("请填写客户名称"))?.to_string();
    sqlx::query("INSERT INTO client(code, name, kind, risk_level, note) VALUES ($1,$2,$3,$4,$5)")
        .bind(&code)
        .bind(&name)
        .bind(r.kind.clone().unwrap_or_else(|| "个人".into()))
        .bind(r.risk_level.clone().filter(|s| !s.is_empty()))
        .bind(r.note.clone().unwrap_or_default())
        .execute(&st.db)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => bad(format!("客户编号 {code} 已存在")),
            _ => e.into(),
        })?;
    audit(&st, Some(u.id), &format!("client:{code}"), "新建", None, Some(json!({"name": name, "kind": r.kind, "risk_level": r.risk_level}))).await;
    reload(&st, "client").await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn update_client(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<ClientReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    check_client_fields(&r)?;
    let id = client_id(&st, &code).await?;
    let before: Value = sqlx::query_scalar("SELECT to_jsonb(c) FROM client c WHERE id = $1").bind(id).fetch_one(&st.db).await?;
    sqlx::query("UPDATE client SET name = COALESCE($2, name), kind = COALESCE($3, kind), risk_level = COALESCE($4, risk_level), status = COALESCE($5, status), note = COALESCE($6, note) WHERE id = $1")
        .bind(id)
        .bind(r.name.filter(|s| !s.trim().is_empty()))
        .bind(r.kind)
        .bind(r.risk_level.filter(|s| !s.is_empty()))
        .bind(r.status)
        .bind(r.note)
        .execute(&st.db)
        .await?;
    let after: Value = sqlx::query_scalar("SELECT to_jsonb(c) FROM client c WHERE id = $1").bind(id).fetch_one(&st.db).await?;
    audit(&st, Some(u.id), &format!("client:{code}"), "修改", Some(before), Some(after)).await;
    reload(&st, "client").await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn client(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let cl = c.client_by_code(&code).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有客户 {code}")))?;
    let mut products = vec![];
    for (pid, hs) in &c.holders {
        for h in hs.iter().filter(|h| h.client_id == cl.id) {
            if let Some(p) = live.products.get(pid) {
                let o = c.objectives.get(&(*pid, cl.id));
                products.push(json!({"code": p.code, "name": p.name, "risk_level": p.risk_level, "signed_on": h.signed_on, "status": h.status, "objective": o.map(|o| &o.content)}));
            }
        }
    }
    // 已填目标但还没签约的产品
    let pending: Vec<Value> = c
        .objectives
        .iter()
        .filter(|((pid, cid), _)| *cid == cl.id && !c.holders.get(pid).is_some_and(|hs| hs.iter().any(|h| h.client_id == cl.id)))
        .filter_map(|((pid, _), o)| live.products.get(pid).map(|p| json!({"code": p.code, "name": p.name, "objective": o.content})))
        .collect();
    let history: Vec<(DateTime<Utc>, String, NaiveDate, Option<NaiveDate>, String, Option<String>)> = sqlx::query_as(
        "SELECT e.created_at, e.kind, e.date, e.expires_on, e.ref, u.display_name FROM evidence e LEFT JOIN app_user u ON u.id = e.created_by WHERE e.client_id = $1 ORDER BY e.id DESC LIMIT 50",
    )
    .bind(cl.id)
    .fetch_all(&st.db)
    .await?;
    Ok(Json(json!({
        "client": {"code": cl.code, "name": cl.name, "kind": cl.kind, "risk_level": cl.risk_level, "status": cl.status, "note": cl.note},
        "evidence": evidence_status(cl, today()),
        "evidence_log": history.iter().map(|h| json!({"at": h.0, "kind": h.1, "date": h.2, "expires_on": h.3, "ref": h.4, "by": h.5})).collect::<Vec<_>>(),
        "products": products, "pending": pending,
    })))
}

#[derive(Deserialize)]
pub struct EvidenceReq {
    kind: String,
    date: NaiveDate,
    expires_on: Option<NaiveDate>,
    #[serde(default)]
    r#ref: String,
}

pub async fn add_evidence(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<EvidenceReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let id = client_id(&st, &code).await?;
    if !ALL_EVIDENCE.contains(&r.kind.as_str()) {
        return Err(bad(format!("证据类型只能是：{}", ALL_EVIDENCE.join("、"))));
    }
    if r.kind == "风险测评" && r.expires_on.is_none() {
        return Err(bad("风险测评需要填写到期日"));
    }
    if r.expires_on.is_some_and(|e| e < r.date) {
        return Err(bad("到期日不能早于日期"));
    }
    sqlx::query("INSERT INTO evidence(client_id, kind, date, expires_on, ref, created_by) VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(id)
        .bind(&r.kind)
        .bind(r.date)
        .bind(r.expires_on)
        .bind(r.r#ref.trim())
        .bind(u.id)
        .execute(&st.db)
        .await?;
    audit(&st, Some(u.id), &format!("client:{code}"), "录入证据", None, Some(json!({"kind": r.kind, "date": r.date, "expires_on": r.expires_on, "ref": r.r#ref}))).await;
    reload(&st, "client").await?;
    Ok(Json(json!({"ok": true})))
}

// ---------- 委托的约定：持有人、目标、Mandate、守得怎么样 ----------

pub async fn contract_of(State(st): State<AppState>, _u: User, Path(code): Path<String>) -> R<Json<Value>> {
    let p = product_by_code(&st, &code).await?;
    let history: Vec<(i32, NaiveDate, String, Value, String, DateTime<Utc>, Option<String>)> = sqlx::query_as(
        "SELECT m.version, m.effective_on, m.clause, m.rules, m.note, m.created_at, u.display_name FROM mandate m LEFT JOIN app_user u ON u.id = m.created_by WHERE m.product_id = $1 ORDER BY m.version DESC",
    )
    .bind(p.id)
    .fetch_all(&st.db)
    .await?;
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let keep = keep_of(&live, &c, p.id);
    let holders: Vec<Value> = c
        .holders
        .get(&p.id)
        .map(|hs| {
            hs.iter()
                .filter_map(|h| {
                    let cl = c.clients.get(&h.client_id)?;
                    let o = c.objectives.get(&(p.id, h.client_id));
                    Some(json!({"client": cl.code, "name": cl.name, "risk_level": cl.risk_level, "signed_on": h.signed_on, "status": h.status, "objective": o.map(|o| &o.content), "objective_at": o.map(|o| o.created_at)}))
                })
                .collect()
        })
        .unwrap_or_default();
    let pending: Vec<Value> = c
        .objectives
        .iter()
        .filter(|((pid, cid), _)| *pid == p.id && !c.holders.get(pid).is_some_and(|hs| hs.iter().any(|h| h.client_id == *cid)))
        .filter_map(|((_, cid), o)| c.clients.get(cid).map(|cl| json!({"client": cl.code, "name": cl.name, "objective": o.content})))
        .collect();
    let names: std::collections::HashMap<&str, &str> = c.securities.iter().filter_map(|(k, v)| v.name.as_deref().map(|n| (k.as_str(), n))).collect();
    let findings: Vec<Value> = keep
        .findings
        .iter()
        .map(|f| {
            let mut v = serde_json::to_value(f).unwrap_or_default();
            v["name"] = json!(names.get(f.subject.as_str()));
            v
        })
        .collect();
    let follow = {
        let f = c.follow.get(&p.id).cloned().unwrap_or_default();
        let m = f.model.as_ref().and_then(|m| c.models.get(m));
        let d = m.zip(book_of(&live, &c, p.id)).map(|(m, b)| contract::drift(&b, m, &f));
        json!({"model": f.model, "model_name": m.map(|m| m.name.clone()), "model_version": m.map(|m| m.version), "weights": m.map(|m| &m.weights), "locked": f.locked, "excluded": f.excluded, "drift": d})
    };
    Ok(Json(json!({
        "risk_level": p.risk_level,
        "holders": holders, "pending": pending,
        "mandate": c.mandates.get(&p.id),
        "versions": history.iter().map(|h| json!({"version": h.0, "effective_on": h.1, "clause": h.2, "rules": h.3, "note": h.4, "at": h.5, "by": h.6})).collect::<Vec<_>>(),
        "keep": {"level": keep.level, "text": keep.text, "nav": keep.nav, "peak_nav": keep.peak_nav, "drawdown": keep.drawdown, "max_drawdown": keep.max_drawdown, "cash_gap": keep.cash_gap, "findings": findings},
        "units": p.units,
        "follow": follow,
    })))
}

#[derive(Deserialize)]
pub struct ObjectiveReq {
    client: String,
    objective: Objective,
    #[serde(default)]
    note: String,
}

pub async fn set_objective(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<ObjectiveReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let p = product_by_code(&st, &code).await?;
    let cid = client_id(&st, &r.client).await?;
    let o = r.objective;
    if o.max_drawdown.is_some_and(|d| d <= Decimal::ZERO || d > Decimal::from(100)) {
        return Err(bad("可承受回撤应在 0–100% 之间"));
    }
    if o.cash_needs.as_ref().is_some_and(|n| n.iter().any(|x| x.amount <= Decimal::ZERO)) {
        return Err(bad("用钱计划的金额应大于 0"));
    }
    if let Some(d) = o.dividend_pref.as_deref().filter(|s| !s.is_empty()) {
        if !["现金", "再投资"].contains(&d) {
            return Err(bad("分红偏好只能是「现金」或「再投资」"));
        }
    }
    let content = serde_json::to_value(&o).map_err(anyhow::Error::from)?;
    sqlx::query("INSERT INTO objective(product_id, client_id, content, note, created_by) VALUES ($1,$2,$3,$4,$5)")
        .bind(p.id)
        .bind(cid)
        .bind(&content)
        .bind(r.note.trim())
        .bind(u.id)
        .execute(&st.db)
        .await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "录入目标", None, Some(json!({"client": r.client, "objective": content, "missing": o.missing()}))).await;
    reload(&st, "contract").await?;
    Ok(Json(json!({"ok": true, "missing": o.missing()})))
}

#[derive(Deserialize)]
pub struct SignReq {
    client: String,
    signed_on: Option<NaiveDate>,
}

async fn sign_items(st: &AppState, p: &ProductRow, client: &str) -> R<(i64, Vec<risk::SignItem>)> {
    let c = st.contracts.read().await;
    let cl = c.client_by_code(client).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("没有客户 {client}")))?;
    let o = c.objectives.get(&(p.id, cl.id)).map(|o| &o.content);
    let items = risk::sign_check(o, &cl.evidence_in(), cl.risk_level.as_deref().unwrap_or(""), p.risk_level.as_deref().unwrap_or(""), c.mandates.contains_key(&p.id), today());
    Ok((cl.id, items))
}

pub async fn sign_preview(State(st): State<AppState>, _u: User, Path(code): Path<String>, Json(r): Json<SignReq>) -> R<Json<Value>> {
    let p = product_by_code(&st, &code).await?;
    let (_, items) = sign_items(&st, &p, &r.client).await?;
    Ok(Json(json!({"ok": items.iter().all(|i| i.ok), "items": items})))
}

pub async fn sign(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<SignReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let p = product_by_code(&st, &code).await?;
    let (cid, items) = sign_items(&st, &p, &r.client).await?;
    if let Some(bad_items) = Some(items.iter().filter(|i| !i.ok).map(|i| format!("{}：{}", i.item, i.text)).collect::<Vec<_>>()).filter(|v| !v.is_empty()) {
        return Err(bad(format!("不能签约：{}", bad_items.join("；"))));
    }
    let signed_on = r.signed_on.unwrap_or_else(today);
    sqlx::query("INSERT INTO holding(product_id, client_id, signed_on, created_by) VALUES ($1,$2,$3,$4)")
        .bind(p.id)
        .bind(cid)
        .bind(signed_on)
        .bind(u.id)
        .execute(&st.db)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => bad("这位客户已经是该产品的持有人"),
            _ => e.into(),
        })?;
    sqlx::query("UPDATE client SET status = '存续' WHERE id = $1").bind(cid).execute(&st.db).await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "签约", None, Some(json!({"client": r.client, "signed_on": signed_on, "checks": items}))).await;
    reload(&st, "contract").await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct MandateReq {
    effective_on: Option<NaiveDate>,
    #[serde(default)]
    clause: String,
    rules: Vec<Rule>,
    #[serde(default)]
    note: String,
}

pub async fn add_mandate(State(st): State<AppState>, u: User, Path(code): Path<String>, Json(r): Json<MandateReq>) -> R<Json<Value>> {
    u.require(&["经理", "风控"])?;
    let p = product_by_code(&st, &code).await?;
    if r.rules.is_empty() {
        return Err(bad("至少需要一条规则"));
    }
    risk::validate(&r.rules).map_err(bad)?;
    if r.note.trim().is_empty() {
        return Err(bad("请写明这一版的说明（例如依据的合同条款或变更原因）"));
    }
    let rules = serde_json::to_value(&r.rules).map_err(anyhow::Error::from)?;
    let effective_on = r.effective_on.unwrap_or_else(today);
    let version: i32 = sqlx::query_scalar(
        "INSERT INTO mandate(product_id, version, effective_on, clause, rules, note, created_by)
         VALUES ($1, COALESCE((SELECT max(version) FROM mandate WHERE product_id = $1), 0) + 1, $2, $3, $4, $5, $6) RETURNING version",
    )
    .bind(p.id)
    .bind(effective_on)
    .bind(r.clause.trim())
    .bind(&rules)
    .bind(r.note.trim())
    .bind(u.id)
    .fetch_one(&st.db)
    .await?;
    audit(&st, Some(u.id), &format!("product:{code}"), "Mandate 新版本", None, Some(json!({"version": version, "effective_on": effective_on, "rules": rules, "note": r.note}))).await;
    reload(&st, "contract").await?;
    Ok(Json(json!({"ok": true, "version": version})))
}

#[derive(Deserialize)]
pub struct CheckReq {
    code: String,
    side: TradeSide,
    qty: i64,
    price: Option<Decimal>,
}

/// 事前检查：对一笔假设的交易给出每条规则的结果（不下单）
pub async fn pre_check(State(st): State<AppState>, _u: User, Path(code): Path<String>, Json(r): Json<CheckReq>) -> R<Json<Value>> {
    let p = product_by_code(&st, &code).await?;
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let m = c.mandates.get(&p.id).ok_or_else(|| bad("这只产品没有生效的 Mandate，无法检查"))?;
    let book = book_of(&live, &c, p.id).ok_or_else(|| bad("还没有收到这只产品的券商数据"))?;
    let sec = c.securities.get(&r.code);
    let price = r.price.or_else(|| live.quotes.get(&r.code).map(|q| q.price)).or_else(|| book.positions.iter().find(|x| x.code == r.code).map(|x| x.price)).ok_or_else(|| bad("没有这只证券的行情，请填写价格"))?;
    let t = Trade { code: r.code.clone(), side: r.side, qty: r.qty, price, industry: sec.and_then(|s| s.industry.clone()), is_st: sec.and_then(|s| s.is_st) };
    let items = risk::pre_trade(&m.rules, &book, &t).map_err(bad)?;
    let worst = items.iter().map(|i| i.result).max_by_key(|r| match r {
        risk::CheckResult::Pass => 0,
        risk::CheckResult::Hint => 1,
        risk::CheckResult::Unknown => 2,
        risk::CheckResult::NeedRelease => 3,
        risk::CheckResult::Forbid => 4,
    });
    Ok(Json(json!({"mandate_version": m.version, "price": price, "amount": alphahelm_core::money::round_amount(price * Decimal::from(r.qty)), "result": worst, "items": items, "name": sec.and_then(|s| s.name.clone())})))
}

// ---------- 预警静默 ----------

#[derive(Deserialize)]
pub struct MuteReq {
    hours: i64,
    reason: String,
}

pub async fn mute_alert(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<MuteReq>) -> R<Json<Value>> {
    if u.role == "只读" {
        return Err(ApiError(StatusCode::FORBIDDEN, "只读角色不能静默预警".into()));
    }
    let a: Option<(String,)> = sqlx::query_as("SELECT level FROM alert WHERE id = $1 AND status <> '已关闭'").bind(id).fetch_optional(&st.db).await?;
    let Some((level,)) = a else { return Err(bad("这条预警已关闭")) };
    if !["关注", "知会"].contains(&level.as_str()) {
        return Err(bad("只有「关注」和「知会」可以静默；紧急、需处理必须处理"));
    }
    if r.reason.trim().is_empty() {
        return Err(bad("请写明静默原因"));
    }
    if !(1..=24 * 30).contains(&r.hours) {
        return Err(bad("静默时长为 1 小时到 30 天"));
    }
    let until = Utc::now() + chrono::Duration::hours(r.hours);
    sqlx::query("UPDATE alert SET muted_until = $2, mute_reason = $3 WHERE id = $1").bind(id).bind(until).bind(r.reason.trim()).execute(&st.db).await?;
    sqlx::query("INSERT INTO alert_log(alert_id, action, note, user_id) VALUES ($1,'静默',$2,$3)").bind(id).bind(format!("静默到 {}：{}", until.with_timezone(&chrono_tz::Asia::Shanghai).format("%m-%d %H:%M"), r.reason.trim())).bind(u.id).execute(&st.db).await?;
    st.changed("alert");
    Ok(Json(json!({"ok": true, "until": until})))
}
