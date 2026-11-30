//! 第 5 阶段：客户月报。数据块全部由系统数据生成并在生成时冻结；经理补写观点；确定性合规检查通过才能发送；
//! 可打印网页（浏览器打印为 PDF）。口径见 docs/50-第5阶段实施.md 第 3 节。

use crate::auth::{audit, bad, ApiError, User};
use crate::contract::{today, yuan};
use crate::monitor::Desired;
use crate::state::AppState;
use alphahelm_core::compliance;
use alphahelm_core::perf::{self, NavPoint};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

type R<T> = Result<T, ApiError>;

fn month_bounds(period: &str) -> Option<(NaiveDate, NaiveDate)> {
    let start = NaiveDate::parse_from_str(&format!("{period}-01"), "%Y-%m-%d").ok()?;
    let next = if start.month() == 12 { NaiveDate::from_ymd_opt(start.year() + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(start.year(), start.month() + 1, 1)? };
    Some((start, next - chrono::Duration::days(1)))
}

/// 区间统计：base 为区间开始前的最后一个点
fn slice_stats(points: &[(NavPoint, bool)], from_excl: Option<NaiveDate>, to: NaiveDate) -> Value {
    let base_idx = from_excl.and_then(|f| points.iter().rposition(|p| p.0.date <= f));
    let sl: Vec<NavPoint> = points.iter().enumerate().filter(|(i, p)| p.0.date <= to && base_idx.is_none_or(|b| *i >= b)).map(|(_, p)| p.0.clone()).collect();
    let selfp = points.iter().enumerate().any(|(i, p)| p.1 && p.0.date <= to && base_idx.is_none_or(|b| i >= b));
    match perf::nav_stats(&sl) {
        Some(s) if sl.len() >= 2 => json!({"from": s.from, "to": s.to, "ret": s.ret, "annual": s.annual, "max_drawdown": s.max_drawdown, "self": selfp}),
        _ => Value::Null,
    }
}

async fn build(st: &AppState, pid: i64, cid: i64, period: &str) -> anyhow::Result<Value> {
    let (start, end) = month_bounds(period).ok_or_else(|| anyhow::anyhow!("期间格式应为 YYYY-MM"))?;
    let (pcode, pname): (String, String) = sqlx::query_as("SELECT code, name FROM product WHERE id = $1").bind(pid).fetch_one(&st.db).await?;
    let (ccode, cname): (String, String) = sqlx::query_as("SELECT code, name FROM client WHERE id = $1").bind(cid).fetch_one(&st.db).await?;
    let vals: Vec<(NaiveDate, Decimal, String, Decimal, Decimal)> = sqlx::query_as(
        "SELECT DISTINCT ON (val_date) val_date, nav, source, net_asset, units FROM valuation WHERE product_id = $1 AND val_date <= $2 ORDER BY val_date, (source = '托管') DESC, id DESC",
    )
    .bind(pid)
    .bind(end)
    .fetch_all(&st.db)
    .await?;
    let divs: BTreeMap<NaiveDate, Decimal> = sqlx::query_as::<_, (NaiveDate, Decimal)>("SELECT confirm_on, max(nav) FROM client_flow WHERE product_id = $1 AND kind = '现金分红' GROUP BY 1").bind(pid).fetch_all(&st.db).await?.into_iter().collect();
    let points: Vec<(NavPoint, bool)> = vals.iter().map(|v| (NavPoint { date: v.0, nav: v.1, dividend: divs.get(&v.0).copied().unwrap_or_default() }, v.2 == "自算")).collect();
    let last = vals.last();
    let month = slice_stats(&points, Some(start - chrono::Duration::days(1)), end);
    let ytd = slice_stats(&points, NaiveDate::from_ymd_opt(end.year() - 1, 12, 31), end);
    let all = slice_stats(&points, None, end);

    let objective = {
        let c = st.contracts.read().await;
        c.objectives.get(&(pid, cid)).map(|o| o.content.clone())
    };
    // 客户实得（截至期末）
    let flows: Vec<(NaiveDate, String, Decimal, Decimal)> = sqlx::query_as("SELECT confirm_on, kind, units, amount FROM client_flow WHERE product_id = $1 AND client_id = $2 AND confirm_on <= $3 ORDER BY confirm_on, id")
        .bind(pid)
        .bind(cid)
        .bind(end)
        .fetch_all(&st.db)
        .await?;
    let units: Decimal = sqlx::query_scalar("SELECT COALESCE(sum(remaining), 0) FROM lot WHERE product_id = $1 AND client_id = $2").bind(pid).bind(cid).fetch_one(&st.db).await?;
    let cf: Vec<(NaiveDate, Decimal)> = flows.iter().filter(|f| f.1 != "红利再投资" && f.1 != "冲销").map(|f| (f.0, f.3)).collect();
    let result = last.map(|l| perf::client_result(&cf, units, l.1, l.0));
    let month_flows: Vec<Value> = flows.iter().filter(|f| f.0 >= start).map(|f| json!({"date": f.0, "kind": f.1, "units": f.2, "amount": f.3})).collect();
    // 费用：按费率和期末资产净值估算本月计提
    let fee: Option<(Decimal, Decimal, Decimal)> = sqlx::query_as("SELECT mgmt_rate, custody_rate, perf_rate FROM fee_rule WHERE product_id = $1 AND effective_on <= $2 ORDER BY effective_on DESC, id DESC LIMIT 1").bind(pid).bind(end).fetch_optional(&st.db).await?;
    let days = (end - start).num_days() + 1;
    let fees = match (fee, last) {
        (Some((m, c, p)), Some(l)) => {
            let share = if l.4 > Decimal::ZERO { units / l.4 } else { Decimal::ZERO };
            json!({"mgmt": yuan(l.3 * m * Decimal::from(days) / Decimal::from(365) * share), "custody": yuan(l.3 * c * Decimal::from(days) / Decimal::from(365) * share), "mgmt_rate": m, "custody_rate": c, "perf_rate": p, "note": "按费率和期末资产净值估算，以托管计提为准"})
        }
        _ => Value::Null,
    };
    // 持仓：期末托管估值表的股票行；没有就用期末券商快照 × 现价（估算）
    let lines: Vec<(Option<String>, String, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        "SELECT l.code, l.name, l.qty, l.mv FROM valuation_line l WHERE l.valuation_id = (SELECT id FROM valuation WHERE product_id = $1 AND source = '托管' AND val_date <= $2 ORDER BY val_date DESC, id DESC LIMIT 1) ORDER BY l.mv DESC NULLS LAST",
    )
    .bind(pid)
    .bind(end)
    .fetch_all(&st.db)
    .await?;
    let (holdings, hsrc): (Vec<(String, String, Decimal)>, &str) = if !lines.is_empty() {
        (lines.into_iter().filter_map(|(c, n, _, mv)| Some((c?, n, mv?))).collect(), "托管估值表")
    } else {
        let live = st.live.read().await;
        let c = st.contracts.read().await;
        let v = live
            .accounts
            .get(&pid)
            .map(|a| {
                a.positions
                    .iter()
                    .filter(|x| x.total_vol > 0)
                    .map(|x| {
                        let px = live.quotes.get(&x.code).map(|q| q.price).unwrap_or(x.cost);
                        (x.code.clone(), c.securities.get(&x.code).and_then(|s| s.name.clone()).unwrap_or_else(|| x.code.clone()), px * Decimal::from(x.total_vol))
                    })
                    .collect()
            })
            .unwrap_or_default();
        (v, "券商持仓 × 现价（估算）")
    };
    let net = last.map(|l| l.3).unwrap_or_default();
    let mut hs = holdings.clone();
    hs.sort_by(|a, b| b.2.cmp(&a.2));
    let pct = |x: Decimal| if net > Decimal::ZERO { (x / net * Decimal::from(100)).round_dp(2) } else { Decimal::ZERO };
    let industries: BTreeMap<String, Decimal> = {
        let c = st.contracts.read().await;
        let mut m = BTreeMap::new();
        for (code, _, mv) in &holdings {
            *m.entry(c.securities.get(code).and_then(|s| s.industry.clone()).unwrap_or_else(|| "未分类".into())).or_insert(Decimal::ZERO) += *mv;
        }
        m
    };
    let equity: Decimal = holdings.iter().map(|h| h.2).sum();
    // 本期决策
    let decisions: Vec<(String, String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT d.code, d.instruction, d.reason,
                (SELECT round(100.0 * sum(o.filled) / NULLIF(sum(o.qty), 0), 1)::text FROM product_order o WHERE o.decision_id = d.id AND o.product_id = $1 AND o.status NOT IN ('已作废','被拒')),
                (SELECT r.verdict || '：' || r.lesson FROM decision_review r WHERE r.decision_id = d.id ORDER BY r.id DESC LIMIT 1)
         FROM decision d WHERE d.status = '已批准' AND (d.created_at AT TIME ZONE 'Asia/Shanghai')::date BETWEEN $2 AND $3
           AND EXISTS (SELECT 1 FROM product_order o WHERE o.decision_id = d.id AND o.product_id = $1) ORDER BY d.id",
    )
    .bind(pid)
    .bind(start)
    .bind(end)
    .fetch_all(&st.db)
    .await?;
    let uses_self = points.iter().any(|p| p.1 && p.0.date <= end);
    Ok(json!({
        "period": period, "start": start, "end": end, "generated": today(),
        "product": {"code": pcode, "name": pname}, "client": {"code": ccode, "name": cname},
        "nav": last.map(|l| json!({"date": l.0, "nav": l.1, "source": l.2, "net_asset": l.3, "units": l.4})),
        "month": month, "ytd": ytd, "since_inception": all,
        "objective": objective,
        "client_result": result, "units": units,
        "month_flows": month_flows,
        "fees": fees,
        "holdings": {"source": hsrc, "top": hs.iter().take(10).map(|h| json!({"code": h.0, "name": h.1, "mv": yuan(h.2), "pct": pct(h.2)})).collect::<Vec<_>>(),
                     "industries": industries.iter().map(|(k, v)| json!({"industry": k, "pct": pct(*v)})).collect::<Vec<_>>(),
                     "equity_pct": pct(equity), "cash_pct": if net > Decimal::ZERO { (Decimal::from(100) - pct(equity)).round_dp(2) } else { Decimal::ZERO }},
        "decisions": decisions.iter().map(|d| json!({"code": d.0, "instruction": d.1, "reason": d.2, "done_pct": d.3, "review": d.4})).collect::<Vec<_>>(),
        "notes": if uses_self { json!(["部分单位净值为系统自算（当天没有托管估值表），未经托管确认"]) } else { json!([]) },
    }))
}

#[derive(Deserialize)]
pub struct GenReq {
    period: String,
}

pub async fn generate(State(st): State<AppState>, u: User, Json(r): Json<GenReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    month_bounds(&r.period).ok_or_else(|| bad("期间格式应为 YYYY-MM"))?;
    let holders: Vec<(i64, i64)> = sqlx::query_as("SELECT h.product_id, h.client_id FROM holding h JOIN product p ON p.id = h.product_id WHERE h.status = '存续' AND p.status = '存续' ORDER BY 1, 2").fetch_all(&st.db).await?;
    let (mut made, mut kept) = (0, 0);
    for (pid, cid) in holders {
        let sent: Option<String> = sqlx::query_scalar("SELECT status FROM report WHERE product_id = $1 AND client_id = $2 AND period = $3").bind(pid).bind(cid).bind(&r.period).fetch_optional(&st.db).await?;
        if sent.as_deref() == Some("已发送") {
            kept += 1;
            continue;
        }
        let data = build(&st, pid, cid, &r.period).await?;
        sqlx::query(
            "INSERT INTO report(product_id, client_id, period, data, updated_by) VALUES ($1,$2,$3,$4,$5)
             ON CONFLICT (product_id, client_id, period) DO UPDATE SET data = $4, checks = NULL, updated_by = $5, updated_at = now()",
        )
        .bind(pid)
        .bind(cid)
        .bind(&r.period)
        .bind(&data)
        .bind(u.id)
        .execute(&st.db)
        .await?;
        made += 1;
    }
    audit(&st, Some(u.id), &format!("report:{}", r.period), "生成月报", None, Some(json!({"made": made, "kept_sent": kept}))).await;
    st.changed("report");
    Ok(Json(json!({"ok": true, "made": made, "kept_sent": kept})))
}

#[derive(Deserialize)]
pub struct ListQ {
    period: Option<String>,
}

pub async fn list(State(st): State<AppState>, _u: User, Query(q): Query<ListQ>) -> R<Json<Value>> {
    let rows: Vec<(i64, String, String, String, String, String, String, Option<Value>, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT r.id, r.period, p.code, p.name, c.code, c.name, r.status, r.checks, r.sent_at FROM report r JOIN product p ON p.id = r.product_id JOIN client c ON c.id = r.client_id
         WHERE ($1::text IS NULL OR r.period = $1) ORDER BY r.period DESC, p.code, c.code LIMIT 200",
    )
    .bind(&q.period)
    .fetch_all(&st.db)
    .await?;
    Ok(Json(json!(rows.iter().map(|r| json!({"id": r.0, "period": r.1, "product": r.2, "product_name": r.3, "client": r.4, "client_name": r.5, "status": r.6, "checks_ok": r.7.as_ref().map(|c| c.as_array().is_some_and(|a| a.iter().all(|x| x["ok"] == true))), "sent_at": r.8})).collect::<Vec<_>>())))
}

async fn load(st: &AppState, id: i64) -> R<(Value, String, String, Option<Value>)> {
    sqlx::query_as("SELECT data, view_text, status, checks FROM report WHERE id = $1").bind(id).fetch_optional(&st.db).await?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "没有这份报告".into()))
}

pub async fn get(State(st): State<AppState>, _u: User, Path(id): Path<i64>) -> R<Json<Value>> {
    let (data, view, status, checks) = load(&st, id).await?;
    Ok(Json(json!({"id": id, "data": data, "view_text": view, "status": status, "checks": checks, "risk_notice": compliance::RISK_NOTICE})))
}

#[derive(Deserialize)]
pub struct ViewReq {
    view_text: String,
}

pub async fn save_view(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<ViewReq>) -> R<Json<Value>> {
    u.require(&["经理"])?;
    let (_, _, status, _) = load(&st, id).await?;
    if status == "已发送" {
        return Err(bad("已发送的报告不能修改"));
    }
    sqlx::query("UPDATE report SET view_text = $2, checks = NULL, updated_by = $3, updated_at = now() WHERE id = $1").bind(id).bind(r.view_text.trim()).bind(u.id).execute(&st.db).await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn check(State(st): State<AppState>, _u: User, Path(id): Path<i64>) -> R<Json<Value>> {
    let (_, view, _, _) = load(&st, id).await?;
    let c = compliance::check_report(&view);
    sqlx::query("UPDATE report SET checks = $2 WHERE id = $1").bind(id).bind(json!(c)).execute(&st.db).await?;
    Ok(Json(json!({"ok": c.iter().all(|x| x.ok), "checks": c})))
}

#[derive(Deserialize)]
pub struct SendReq {
    via: String,
}

pub async fn send(State(st): State<AppState>, u: User, Path(id): Path<i64>, Json(r): Json<SendReq>) -> R<Json<Value>> {
    u.require(&["经理", "运营"])?;
    let (_, view, status, _) = load(&st, id).await?;
    if status == "已发送" {
        return Err(bad("已经发送过"));
    }
    let c = compliance::check_report(&view);
    if let Some(bad_item) = c.iter().find(|x| !x.ok) {
        return Err(bad(format!("合规检查未通过：{}（{}）", bad_item.item, bad_item.text)));
    }
    if r.via.trim().is_empty() {
        return Err(bad("请写明发送方式（如 邮件、当面）"));
    }
    sqlx::query("UPDATE report SET status = '已发送', checks = $2, sent_at = now(), sent_by = $3, sent_via = $4 WHERE id = $1").bind(id).bind(json!(c)).bind(u.id).bind(r.via.trim()).execute(&st.db).await?;
    audit(&st, Some(u.id), &format!("report:{id}"), "发送报告", None, Some(json!({"via": r.via}))).await;
    st.changed("report");
    Ok(Json(json!({"ok": true})))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn v(x: &Value) -> String {
    match x {
        Value::Null => "—".into(),
        Value::String(s) => esc(s),
        other => esc(&other.to_string()),
    }
}

/// 金额、份额：千分位
fn m(x: &Value) -> String {
    match x.as_str().and_then(|s| s.replace(',', "").parse::<Decimal>().ok()).or_else(|| x.as_f64().and_then(|f| Decimal::try_from(f).ok())) {
        Some(d) => yuan(d),
        None => v(x),
    }
}

fn pct(x: &Value) -> String {
    if x.is_null() {
        "—".into()
    } else {
        format!("{}%", v(x))
    }
}

const STYLE: &str = "<style>:root{--ink:#1d2433;--mute:#6b7385;--line:#e3e6ec;--accent:#2457c5}body{font-family:-apple-system,'PingFang SC','Microsoft YaHei',sans-serif;color:var(--ink);background:#fff;max-width:820px;margin:0 auto;padding:32px max(16px,env(safe-area-inset-left));line-height:1.6;font-size:14px}h1{font-size:22px;margin:0}h2{font-size:15px;margin:28px 0 8px;padding-bottom:4px;border-bottom:1px solid var(--line)}table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}td,th{border-bottom:1px solid var(--line);padding:5px 8px;text-align:left}th{color:var(--mute);font-weight:500}.mute{color:var(--mute);font-size:12px}.view{white-space:pre-wrap;background:#f6f7f9;padding:12px;border-radius:6px}.draft{color:#b4232c}.bh{display:flex;gap:12px;align-items:center;padding-bottom:12px;margin-bottom:18px;border-bottom:2px solid var(--accent)}.blogo{max-height:44px;max-width:160px}.bname{font-size:16px;font-weight:600}.bf{margin-top:28px;padding-top:10px;border-top:1px solid var(--line)}.pre{white-space:pre-wrap}h2{color:var(--accent)}.rep{break-after:page;page-break-after:always}.rep:last-child{break-after:auto;page-break-after:auto}@media print{.noprint{display:none}body{padding:0}}</style>";

/// 可打印的报告页面（浏览器打印为 PDF）
pub async fn html(State(st): State<AppState>, _u: User, Path(id): Path<i64>) -> R<Response> {
    let (d, view, status, _) = load(&st, id).await?;
    let b = crate::brand::load(&st).await?;
    let page = format!("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{} {} 月报</title>{STYLE}{}</head><body>{}<p class=\"noprint mute\">用浏览器的「打印」可以存为 PDF。</p></body></html>", v(&d["product"]["name"]), v(&d["period"]), accent_style(&b), branded(&b, &render(&d, &view, &status)));
    Ok(([(header::CONTENT_TYPE, "text/html; charset=utf-8")], page).into_response())
}

#[derive(Deserialize)]
pub struct ExportQ {
    period: String,
}

/// 导出一个月的全部报告：一份文件，每份报告分页（浏览器打印为 PDF）
pub async fn export(State(st): State<AppState>, _u: User, Query(q): Query<ExportQ>) -> R<Response> {
    let rows: Vec<(Value, String, String)> = sqlx::query_as(
        "SELECT r.data, r.view_text, r.status FROM report r JOIN product p ON p.id = r.product_id JOIN client c ON c.id = r.client_id WHERE r.period = $1 ORDER BY p.code, c.code",
    )
    .bind(&q.period)
    .fetch_all(&st.db)
    .await?;
    if rows.is_empty() {
        return Err(bad(format!("{} 还没有报告", q.period)));
    }
    let b = crate::brand::load(&st).await?;
    let body: String = rows.iter().map(|(d, view, status)| format!("<section class=\"rep\">{}</section>", branded(&b, &render(d, view, status)))).collect();
    let page = format!("<!doctype html><html lang=\"zh-CN\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{} 客户月报（{} 份）</title>{STYLE}{}</head><body>{body}</body></html>", esc(&q.period), rows.len(), accent_style(&b));
    let name = format!("attachment; filename*=UTF-8''{}", urlencode(&format!("客户月报-{}.html", q.period)));
    Ok(([(header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, name)], page).into_response())
}

fn urlencode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// 报告主色（管理人品牌）
fn accent_style(b: &crate::brand::Brand) -> String {
    if b.accent.is_empty() {
        String::new()
    } else {
        format!("<style>:root{{--accent:{}}}</style>", esc(&b.accent))
    }
}

/// 加上管理人抬头和页脚；没填品牌时原样返回
fn branded(b: &crate::brand::Brand, inner: &str) -> String {
    let mut h = String::new();
    if !b.company.is_empty() || !b.logo.is_empty() {
        h += "<header class=\"bh\">";
        if !b.logo.is_empty() {
            h += &format!("<img class=\"blogo\" src=\"{}\" alt=\"\">", esc(&b.logo));
        }
        h += &format!("<div><div class=\"bname\">{}</div>", esc(&b.company));
        if !b.reg_no.is_empty() {
            h += &format!("<div class=\"mute\">基金业协会登记编号 {}</div>", esc(&b.reg_no));
        }
        h += "</div></header>";
    }
    h += inner;
    if !b.company.is_empty() || !b.contact.is_empty() || !b.footer.is_empty() {
        h += "<footer class=\"bf mute\">";
        let line: Vec<String> = [&b.company, &b.contact].iter().filter(|x| !x.is_empty()).map(|x| esc(x)).collect();
        if !line.is_empty() {
            h += &format!("<div>{}</div>", line.join(" · "));
        }
        if !b.footer.is_empty() {
            h += &format!("<div class=\"pre\">{}</div>", esc(&b.footer));
        }
        h += "</footer>";
    }
    h
}

fn render(d: &Value, view: &str, status: &str) -> String {
    let o = &d["objective"];
    let row = |label: &str, s: &Value| format!("<tr><td>{label}</td><td>{}</td><td>{}</td><td>{}</td></tr>", pct(&s["ret"]), pct(&s["annual"]), pct(&s["max_drawdown"]));
    let mut h = String::new();
    h += &format!("<h1>{} · {} 月度报告</h1><div class=\"mute\">持有人：{}（{}） · 报告期 {} 至 {} · 生成于 {}{}</div>", v(&d["product"]["name"]), v(&d["period"]), v(&d["client"]["name"]), v(&d["client"]["code"]), v(&d["start"]), v(&d["end"]), v(&d["generated"]), if status == "已发送" { "".to_string() } else { " · <span class=\"draft\">草稿</span>".to_string() });
    h += "<h2>目标完成情况</h2><table><tr><th>约定</th><th>目标</th><th>实际</th></tr>";
    h += &format!("<tr><td>年化收益</td><td>{}</td><td>{}</td></tr>", pct(&o["target_return"]), pct(&d["since_inception"]["annual"]));
    h += &format!("<tr><td>可承受回撤</td><td>{}</td><td>{}</td></tr>", pct(&o["max_drawdown"]), pct(&d["since_inception"]["max_drawdown"]));
    h += &format!("<tr><td>期限</td><td>至 {}</td><td>—</td></tr></table>", v(&o["term_end"]));
    h += "<h2>收益与回撤</h2><table><tr><th>区间</th><th>收益</th><th>年化</th><th>最大回撤</th></tr>";
    h += &row("本月", &d["month"]);
    h += &row("今年以来", &d["ytd"]);
    h += &row("成立以来", &d["since_inception"]);
    h += &format!("</table><div class=\"mute\">单位净值 {}（{}，{}）；分红按除息日再投资复权。区间统计至少需要两个净值点。</div>", v(&d["nav"]["nav"]), v(&d["nav"]["date"]), if d["nav"]["source"] == "自算" { "自算，未经托管确认".to_string() } else { v(&d["nav"]["source"]) });
    let r = &d["client_result"];
    h += &format!("<h2>您的投资</h2><table><tr><th>投入</th><th>取回</th><th>当前市值</th><th>实得</th><th>年化（资金加权）</th></tr><tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr></table><div class=\"mute\">持有份额 {}</div>", m(&r["invested"]), m(&r["received"]), m(&r["value"]), m(&r["profit"]), pct(&r["xirr"]), m(&d["units"]));
    h += "<h2>费用和分红</h2>";
    if d["fees"].is_null() {
        h += "<div class=\"mute\">没有费率或净值数据，无法估算本月费用。</div>";
    } else {
        h += &format!("<div>本月管理费约 {} 元、托管费约 {} 元（{}）。</div>", v(&d["fees"]["mgmt"]), v(&d["fees"]["custody"]), v(&d["fees"]["note"]));
    }
    for f in d["month_flows"].as_array().cloned().unwrap_or_default() {
        h += &format!("<div>{} {}：份额 {}，金额 {} 元</div>", v(&f["date"]), v(&f["kind"]), m(&f["units"]), m(&f["amount"]));
    }
    h += &format!("<h2>持仓概况</h2><div class=\"mute\">来源：{} · 权益 {} · 现金及其他 {}</div><table><tr><th>证券</th><th>市值</th><th>占净值</th></tr>", v(&d["holdings"]["source"]), pct(&d["holdings"]["equity_pct"]), pct(&d["holdings"]["cash_pct"]));
    for x in d["holdings"]["top"].as_array().cloned().unwrap_or_default() {
        h += &format!("<tr><td>{} {}</td><td>{}</td><td>{}</td></tr>", v(&x["name"]), v(&x["code"]), m(&x["mv"]), pct(&x["pct"]));
    }
    h += "</table><h2>本期决策</h2>";
    let ds = d["decisions"].as_array().cloned().unwrap_or_default();
    if ds.is_empty() {
        h += "<div class=\"mute\">本期没有涉及您的产品的交易决策。</div>";
    }
    for x in ds {
        h += &format!("<div><b>{}</b> {}：{}（完成 {}）{}</div>", v(&x["code"]), v(&x["instruction"]), v(&x["reason"]), pct(&x["done_pct"]), if x["review"].is_null() { String::new() } else { format!("；复盘：{}", v(&x["review"])) });
    }
    h += &format!("<h2>管理人观点</h2><div class=\"view\">{}</div>", if view.is_empty() { "（待补写）".into() } else { esc(&view) });
    for n in d["notes"].as_array().cloned().unwrap_or_default() {
        h += &format!("<p class=\"mute\">注：{}</p>", v(&n));
    }
    h += &format!("<h2>风险提示</h2><p class=\"mute\">{}</p>", compliance::RISK_NOTICE);
    h
}

/// 每月 5 日起，上月月报未生成或未发送
pub async fn due_alerts(st: &AppState) -> anyhow::Result<Vec<Desired>> {
    let t = today();
    if t.day() < 5 {
        return Ok(vec![]);
    }
    let prev = if t.month() == 1 { format!("{}-12", t.year() - 1) } else { format!("{}-{:02}", t.year(), t.month() - 1) };
    // 只对开始使用月报之后的月份提醒（最早一份报告的月份及以后）
    let first: Option<String> = sqlx::query_scalar("SELECT min(period) FROM report").fetch_one(&st.db).await?;
    if first.is_none_or(|f| prev < f) {
        return Ok(vec![]);
    }
    let (holders, made, unsent): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM holding h JOIN product p ON p.id = h.product_id WHERE h.status = '存续' AND p.status = '存续'),
                (SELECT count(*) FROM report WHERE period = $1), (SELECT count(*) FROM report WHERE period = $1 AND status <> '已发送')",
    )
    .bind(&prev)
    .fetch_one(&st.db)
    .await?;
    if made == 0 && holders > 0 || unsent > 0 {
        return Ok(vec![Desired {
            rule: "report.due",
            object_kind: "report",
            object_ref: prev.clone(),
            subject: String::new(),
            level: "需处理",
            category: "交代",
            title: if made == 0 { format!("{prev} 月报还没有生成") } else { format!("{prev} 月报还有 {unsent} 份未发送") },
            detail: json!({"trigger": format!("持有人 {holders} 位，已生成 {made} 份，未发送 {unsent} 份"), "diag": {"what": "上月客户月报未完成。", "cause": "", "steps": ["在「报告」里生成、补写观点、通过合规检查后发送"], "rule": "交代 · 月报（每月 5 日）"}}),
            roles: vec!["经理", "运营"],
        }]);
    }
    Ok(vec![])
}
