//! 上报处理：资产、持仓、委托以券商（通达信）返回为准，直接更新实时状态；内容变化时追加一份快照留痕。
//! 不由流水推算持仓（见 docs/reference/tdx/实测记录.md 第五次：委托成交量不可靠，历史成交不可用）。

use crate::state::AppState;
use alphahelm_core::tdx::{Asset, Order, Position};
use chrono::Utc;
use sha2::{Digest, Sha256};

pub fn biz_date() -> chrono::NaiveDate {
    Utc::now().with_timezone(&chrono_tz::Asia::Shanghai).date_naive()
}

pub async fn report(st: &AppState, agent_id: i64, pid: i64, asset: Asset, positions: Vec<Position>, orders: Vec<Order>) -> anyhow::Result<()> {
    let now = Utc::now();
    let content = serde_json::json!({ "asset": asset, "positions": positions, "orders": orders });
    let hash = hex::encode(Sha256::digest(content.to_string().as_bytes()));
    let changed = {
        let mut live = st.live.write().await;
        let a = live.accounts.entry(pid).or_default();
        a.ok = true;
        a.error = None;
        a.last_report = Some(now);
        a.asset = Some(asset.clone());
        a.positions = positions.clone();
        a.orders = orders.clone();
        let changed = a.last_hash.as_deref() != Some(hash.as_str());
        a.last_hash = Some(hash.clone());
        changed
    };

    sqlx::query(
        "INSERT INTO account_state(product_id, ok, error, last_report_at, asset, positions, orders, updated_at) VALUES ($1,true,NULL,$2,$3,$4,$5,now())
         ON CONFLICT (product_id) DO UPDATE SET ok = true, error = NULL, last_report_at = $2, asset = $3, positions = $4, orders = $5, updated_at = now()",
    )
    .bind(pid)
    .bind(now)
    .bind(serde_json::to_value(&asset)?)
    .bind(serde_json::to_value(&positions)?)
    .bind(serde_json::to_value(&orders)?)
    .execute(&st.db)
    .await?;

    if changed {
        sqlx::query("INSERT INTO snapshot(product_id, agent_id, reported_at, content_hash, content) VALUES ($1,$2,$3,$4,$5)")
            .bind(pid)
            .bind(agent_id)
            .bind(now)
            .bind(&hash)
            .bind(&content)
            .execute(&st.db)
            .await?;
        st.changed("report");
    }
    Ok(())
}

/// 日终快照：收盘后每个产品存一份当天最后的券商数据（已存在则跳过）。返回新存的份数。
pub async fn end_of_day(st: &AppState) -> anyhow::Result<usize> {
    let day = biz_date();
    let rows: Vec<(i64, Option<i64>, chrono::DateTime<Utc>, serde_json::Value)> = {
        let live = st.live.read().await;
        live.accounts
            .iter()
            .filter_map(|(pid, a)| {
                let asset = a.asset.as_ref()?;
                let at = a.last_report?;
                let agent = live.products.get(pid).and_then(|p| p.agent_id);
                Some((*pid, agent, at, serde_json::json!({ "asset": asset, "positions": a.positions, "orders": a.orders })))
            })
            .collect()
    };
    let mut n = 0;
    for (pid, agent, at, content) in rows {
        let hash = hex::encode(Sha256::digest(content.to_string().as_bytes()));
        let r = sqlx::query(
            "INSERT INTO snapshot(product_id, agent_id, reported_at, content_hash, content, kind, biz_date) VALUES ($1,$2,$3,$4,$5,'eod',$6)
             ON CONFLICT (product_id, biz_date) WHERE kind = 'eod' DO NOTHING",
        )
        .bind(pid)
        .bind(agent)
        .bind(at)
        .bind(&hash)
        .bind(&content)
        .bind(day)
        .execute(&st.db)
        .await?;
        n += r.rows_affected() as usize;
    }
    Ok(n)
}

/// 通达信证券资料：写入 security 的 tdx_* 和股本、涨跌停、停牌列（不覆盖扶摇的名称和行业），并更新内存缓存
pub async fn sec_info(st: &AppState, items: &[alphahelm_core::tdx::SecInfo]) -> anyhow::Result<()> {
    for x in items.iter().filter(|x| !x.code.is_empty()) {
        let hq = x.hq_date.as_deref().and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y%m%d").ok());
        sqlx::query(
            "INSERT INTO security(code, tdx_name, tdx_industry, tdx_is_st, total_shares, float_shares, min_price, zt_price, dt_price, suspended, hq_date, tdx_at, is_st)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,now(),NULL)
             ON CONFLICT (code) DO UPDATE SET tdx_name = $2, tdx_industry = $3, tdx_is_st = $4, total_shares = $5, float_shares = $6, min_price = $7,
               zt_price = $8, dt_price = $9, suspended = $10, hq_date = $11, tdx_at = now()",
        )
        .bind(&x.code)
        .bind(&x.name)
        .bind(&x.industry)
        .bind(x.is_st)
        .bind(x.total_shares)
        .bind(x.float_shares)
        .bind(x.min_price)
        .bind(x.zt_price)
        .bind(x.dt_price)
        .bind(x.suspended)
        .bind(hq)
        .execute(&st.db)
        .await?;
    }
    {
        let mut c = st.contracts.write().await;
        for x in items {
            let e = c.securities.entry(x.code.clone()).or_default();
            e.apply_tdx(x);
        }
    }
    st.changed("security");
    Ok(())
}
