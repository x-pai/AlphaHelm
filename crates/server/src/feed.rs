//! 行情：轮询同花顺扶摇快照（持仓股每批 500 只）；连续失败时请 C 端用通达信快照兜底。
//! 证券名称、行业、是否 ST 按需从扶摇补齐，存入 security 表。

use crate::state::{AppState, QuoteLive};
use alphahelm_core::money::parse_decimal;
use alphahelm_core::protocol::ServerMsg;
use chrono::Utc;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

pub fn spawn(st: AppState) {
    tokio::spawn(async move {
        let enabled = st.cfg.fuyao_api_key.is_some();
        st.live.write().await.feed.enabled = enabled;
        if !enabled {
            tracing::warn!("没有设置 FUYAO_API_KEY：不轮询扶摇行情，估值使用成本价");
        }
        let mut known: HashSet<String> = sqlx::query_scalar("SELECT code FROM security WHERE name IS NOT NULL").fetch_all(&st.db).await.unwrap_or_default().into_iter().collect();
        // 交易日历：启动时和每天刷新一次
        let mut cal_day: Option<chrono::NaiveDate> = None;
        loop {
            if enabled && cal_day != Some(crate::contract::today()) {
                match crate::tradingcal::refresh(&st).await {
                    Ok(n) => {
                        tracing::info!("交易日历已从扶摇刷新：{n} 个交易日");
                        cal_day = Some(crate::contract::today());
                    }
                    Err(e) => tracing::warn!("交易日历刷新失败（按库里或工作日）：{e:#}"),
                }
            }
            if enabled {
                if let Err(e) = tick(&st, &mut known).await {
                    tracing::warn!("行情轮询出错：{e:#}");
                }
            }
            tokio::time::sleep(Duration::from_millis(st.cfg.feed_interval_ms)).await;
        }
    });
}

/// 兜底行情：每台 C 端每轮最多取几只
const FALLBACK_PER_AGENT: usize = 3;
/// 兜底行情：两轮请求的最短间隔（秒）
const FALLBACK_GAP_S: i64 = 10;

/// 给每台 C 端分配这一轮要取的代码：只取它自己账户的持仓，行情最旧（或没有）的优先，
/// 同一只证券只交给一台 C 端，每台最多 `per_agent` 只
fn fallback_plan(by_agent: BTreeMap<i64, BTreeSet<String>>, quoted: &HashMap<String, chrono::DateTime<Utc>>, per_agent: usize) -> Vec<(i64, Vec<String>)> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut out = vec![];
    for (agent, codes) in by_agent {
        let mut cs: Vec<String> = codes.into_iter().filter(|c| !taken.contains(c)).collect();
        cs.sort_by_key(|c| quoted.get(c).copied());
        cs.truncate(per_agent);
        if !cs.is_empty() {
            taken.extend(cs.iter().cloned());
            out.push((agent, cs));
        }
    }
    out
}

async fn held_codes(st: &AppState) -> BTreeSet<String> {
    let live = st.live.read().await;
    live.accounts
        .values()
        .flat_map(|a| a.positions.iter().map(|p| p.code.clone()).chain(a.orders.iter().map(|o| o.code.clone())))
        .filter(|c| c.contains('.'))
        .collect()
}

pub async fn get(st: &AppState, path: &str) -> anyhow::Result<Value> {
    let key = st.cfg.fuyao_api_key.as_deref().unwrap_or_default();
    let r = st.http.get(format!("{}{}", st.cfg.fuyao_base, path)).header("X-api-key", key).timeout(Duration::from_secs(10)).send().await?;
    let status = r.status();
    let v: Value = r.json().await.map_err(|e| anyhow::anyhow!("HTTP {status}：{e}"))?;
    let code = v.get("code").and_then(|c| c.as_i64()).unwrap_or(-1);
    anyhow::ensure!(status.is_success() && code == 0, "HTTP {status}，code={code}，{}", v.get("message").and_then(|m| m.as_str()).unwrap_or(""));
    Ok(v)
}

async fn tick(st: &AppState, known: &mut HashSet<String>) -> anyhow::Result<()> {
    let codes: Vec<String> = held_codes(st).await.into_iter().collect();
    if codes.is_empty() {
        return Ok(());
    }
    let mut ok = true;
    let mut err = None;
    for chunk in codes.chunks(500) {
        match get(st, &format!("/api/a-share/prices/snapshot?thscodes={}", chunk.join(","))).await {
            Ok(v) => {
                let now = Utc::now();
                let mut live = st.live.write().await;
                for it in v["data"]["item"].as_array().cloned().unwrap_or_default() {
                    let (Some(code), Some(price), Some(prev)) = (it["thscode"].as_str(), parse_decimal(&it["last_price"]), parse_decimal(&it["prev_price"])) else { continue };
                    live.quotes.insert(code.to_string(), QuoteLive { price, prev_close: prev, at: now, source: "扶摇" });
                }
            }
            Err(e) => {
                ok = false;
                err = Some(e.to_string());
            }
        }
    }
    let fallback_needed = {
        let mut live = st.live.write().await;
        let f = &mut live.feed;
        if ok {
            f.ok = true;
            f.fails = 0;
            f.last_ok = Some(Utc::now());
            f.last_error = None;
            f.fallback = false;
            false
        } else {
            f.ok = false;
            f.fails += 1;
            f.last_error = err;
            f.fallback = f.fails >= st.cfg.t.feed_fails;
            f.fallback
        }
    };
    if fallback_needed {
        // 通达信兜底：接口桥串行处理、一次快照可能要几秒，所以每台 C 端只取自己账户的持仓，
        // 每轮最多几只（行情最旧的优先，轮流补齐），两轮之间至少隔 FALLBACK_GAP_S 秒
        let plan = {
            let mut live = st.live.write().await;
            let now = Utc::now();
            if live.feed.fallback_at.is_some_and(|t| (now - t).num_seconds() < FALLBACK_GAP_S) {
                vec![]
            } else {
                live.feed.fallback_at = Some(now);
                let mut by_agent: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
                for (pid, a) in &live.accounts {
                    let Some(agent) = live.products.get(pid).and_then(|p| p.agent_id) else { continue };
                    by_agent.entry(agent).or_default().extend(a.positions.iter().map(|p| p.code.clone()).chain(a.orders.iter().map(|o| o.code.clone())).filter(|c| c.contains('.')));
                }
                let quoted: HashMap<String, chrono::DateTime<Utc>> = live.quotes.iter().map(|(c, q)| (c.clone(), q.at)).collect();
                fallback_plan(by_agent, &quoted, FALLBACK_PER_AGENT)
            }
        };
        let txs = st.agent_tx.read().await;
        for (agent, codes) in plan {
            if let Some(tx) = txs.get(&agent) {
                let _ = tx.send(ServerMsg::QuoteReq { codes }).await;
            }
        }
    }
    // 证券资料补齐（每轮最多 5 只，避免冲击接口）
    for code in codes.iter().filter(|c| !known.contains(*c)).take(5).cloned().collect::<Vec<_>>() {
        let name = get(st, &format!("/api/meta/tickers/search?q={code}&limit=1")).await.ok().and_then(|v| v["data"]["item"][0]["name"].as_str().map(String::from));
        let industry = get(st, &format!("/api/a-share-index/constituents/ths-index-list-by-stock?thscode={code}&type=industry"))
            .await
            .ok()
            .and_then(|v| v["data"]["item"][0]["index_list"][0]["name"].as_str().map(String::from));
        let is_st = name.as_deref().is_some_and(|n| n.contains("ST"));
        sqlx::query("INSERT INTO security(code, name, industry, is_st, updated_at) VALUES ($1,$2,$3,$4,now()) ON CONFLICT (code) DO UPDATE SET name = $2, industry = $3, is_st = $4, updated_at = now()")
            .bind(&code)
            .bind(&name)
            .bind(&industry)
            .bind(is_st)
            .execute(&st.db)
            .await?;
        known.insert(code);
    }
    st.changed("quotes");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_plan_limits_and_rotates() {
        let t = |s: i64| chrono::DateTime::<Utc>::from_timestamp(s, 0).unwrap();
        let set = |xs: &[&str]| xs.iter().map(|x| x.to_string()).collect::<BTreeSet<_>>();
        let mut by = BTreeMap::new();
        by.insert(1, set(&["600000.SH", "600028.SH", "601398.SH", "601988.SH"]));
        by.insert(2, set(&["601988.SH", "000001.SZ"]));
        // 601398 最新，600000 没有行情
        let q: HashMap<String, _> = [("600028.SH", t(100)), ("601398.SH", t(300)), ("601988.SH", t(200))].iter().map(|(c, a)| (c.to_string(), *a)).collect();
        let p = fallback_plan(by, &q, 3);
        assert_eq!(p[0], (1, vec!["600000.SH".to_string(), "600028.SH".into(), "601988.SH".into()]), "没有行情的、最旧的优先，每台最多 3 只");
        assert_eq!(p[1], (2, vec!["000001.SZ".to_string()]), "同一只证券只交给一台 C 端");
    }
}
