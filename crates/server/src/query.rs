//! 输入框的「查」：固定查询（确定性，不经过 AI）。结果统一成表格，每行可以点开对象页。
//!   接近上限 / 越界 / 执行不到位 / [C 端] 的账户 / [模型] 的委托

use crate::auth::{bad, ApiError, User};
use crate::contract::keep_of;
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

type R<T> = Result<T, ApiError>;

#[derive(Deserialize)]
pub struct Q {
    q: String,
}

fn row(cells: Vec<String>, kind: &str, r: &str) -> Value {
    json!({"cells": cells, "go": [kind, r]})
}

pub async fn run(State(st): State<AppState>, _u: User, Query(q): Query<Q>) -> R<Json<Value>> {
    let text = q.q.trim();
    let live = st.live.read().await;
    let c = st.contracts.read().await;
    let mut ps: Vec<_> = live.products.values().filter(|p| p.status == "存续").collect();
    ps.sort_by(|a, b| a.code.cmp(&b.code));
    let name = |code: &str| c.securities.get(code).and_then(|s| s.name.clone()).unwrap_or_else(|| code.to_string());
    let out = if text == "接近上限" || text == "越界" {
        let breached = text == "越界";
        let mut rows = vec![];
        for p in &ps {
            for f in keep_of(&live, &c, p.id).findings.into_iter().filter(|f| if breached { f.breached } else { f.near }) {
                let subject = if f.subject.contains('.') { format!("{} {}", name(&f.subject), f.subject) } else { f.subject.clone() };
                rows.push(row(vec![format!("{} {}", p.code, p.name), f.rule.to_string(), subject, format!("{}{}", f.value, if f.rule.starts_with("净值") { "" } else { "%" }), format!("{}{}", f.limit, if f.rule.starts_with("净值") { "" } else { "%" }), f.utilization.map_or("—".into(), |u| format!("{u}%")), f.level.label().into()], "p", &p.code));
            }
        }
        json!({"title": text, "columns": ["委托", "规则", "对象", "当前", "阈值", "利用率", "级别"], "rows": rows})
    } else if text == "执行不到位" {
        drop(c);
        let names: std::collections::HashMap<i64, (String, String)> = live.products.values().map(|p| (p.id, (p.code.clone(), p.name.clone()))).collect();
        drop(live);
        let rows: Vec<(String, i64, String, String, i64, i64, String)> = sqlx::query_as(
            "SELECT d.code, o.product_id, o.code, o.side, o.qty, o.filled, o.status FROM product_order o JOIN decision d ON d.id = o.decision_id
             WHERE o.status IN ('待审批','待下发','暂存','已下发','已报','部分成交') OR (o.status IN ('已过期','已撤','部成已撤') AND o.filled < o.qty AND d.status = '已批准') ORDER BY o.id DESC LIMIT 200",
        )
        .fetch_all(&st.db)
        .await?;
        let cs = st.contracts.read().await;
        json!({"title": text, "columns": ["决策", "委托", "订单", "成交 / 数量", "状态"], "rows": rows.iter().map(|r| {
            let (pc, pn) = names.get(&r.1).cloned().unwrap_or_default();
            row(vec![r.0.clone(), format!("{pc} {pn}"), format!("{} {} {}", if r.3 == "sell" { "卖出" } else { "买入" }, cs.securities.get(&r.2).and_then(|s| s.name.clone()).unwrap_or_else(|| r.2.clone()), r.2), format!("{} / {}", r.5, r.4), r.6.clone()], "d", &r.0)
        }).collect::<Vec<_>>()})
    } else if let Some(agent) = text.strip_suffix("的账户").map(str::trim) {
        let a = live.agents.values().find(|a| a.code.eq_ignore_ascii_case(agent) || a.name == agent).ok_or_else(|| bad(format!("没有 C 端 {agent}")))?;
        let rows: Vec<Value> = ps
            .iter()
            .filter(|p| p.agent_id == Some(a.id))
            .map(|p| {
                let acc = live.accounts.get(&p.id);
                row(vec![format!("{} {}", p.code, p.name), p.masked_account(), acc.map_or("未上报".into(), |x| if x.ok { "正常".into() } else { x.error.clone().unwrap_or("掉线".into()) }), acc.and_then(|x| x.last_report).map_or("—".into(), crate::monitor::sh_time), acc.map_or(0, |x| x.orders.iter().filter(|o| o.is_open()).count()).to_string()], "p", &p.code)
            })
            .collect();
        json!({"title": format!("{} {} 的账户", a.code, a.name), "columns": ["委托", "资金账户", "状态", "最后上报", "未完成委托"], "rows": rows})
    } else if let Some(model) = text.strip_suffix("的委托").map(str::trim) {
        let m = c.models.values().find(|m| m.code.eq_ignore_ascii_case(model) || m.name.contains(model)).ok_or_else(|| bad(format!("没有模型 {model}")))?;
        let rows: Vec<Value> = ps
            .iter()
            .filter_map(|p| {
                let f = c.follow.get(&p.id).filter(|f| f.model.as_deref() == Some(m.code.as_str()))?;
                let d = crate::contract::book_of(&live, &c, p.id).map(|b| crate::contract::drift(&b, m, f));
                Some(row(vec![format!("{} {}", p.code, p.name), d.map_or("—".into(), |d| format!("{d} 个点")), if f.locked.is_empty() { "—".into() } else { f.locked.join("、") }, if f.excluded.is_empty() { "—".into() } else { f.excluded.join("、") }], "p", &p.code))
            })
            .collect();
        json!({"title": format!("跟随 {} {} 的委托", m.code, m.name), "columns": ["委托", "偏离模型", "锁定", "排除"], "rows": rows})
    } else {
        return Err(bad("可以查：接近上限、越界、执行不到位、「C 端编号 的账户」、「模型代码 的委托」"));
    };
    Ok(Json(out))
}
