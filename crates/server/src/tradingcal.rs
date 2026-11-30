//! 交易日历：从扶摇取（今年和明年），存库，每天刷新；取不到的日期按工作日。
//! 日终、估值表未到、决策未落地、复盘日、业绩报酬计提日都按交易日计算。

use crate::state::AppState;
use alphahelm_core::calendar::Calendar;
use chrono::{Datelike, NaiveDate};
use std::sync::RwLock;

fn store() -> &'static RwLock<Calendar> {
    static C: std::sync::OnceLock<RwLock<Calendar>> = std::sync::OnceLock::new();
    C.get_or_init(Default::default)
}

fn cal() -> Calendar {
    store().read().map(|c| c.clone()).unwrap_or_default()
}

pub fn is_trading(d: NaiveDate) -> bool {
    cal().is_trading(d)
}
pub fn next(d: NaiveDate) -> NaiveDate {
    cal().next(d)
}
pub fn prev(d: NaiveDate) -> NaiveDate {
    cal().prev(d)
}
pub fn add(d: NaiveDate, n: u32) -> NaiveDate {
    cal().add(d, n)
}
pub fn last_of_month(y: i32, m: u32) -> Option<NaiveDate> {
    cal().last_of_month(y, m)
}

/// 启动时从库里加载
pub async fn load(st: &AppState) -> anyhow::Result<()> {
    let range: Option<(NaiveDate, NaiveDate)> = sqlx::query_as("SELECT from_date, to_date FROM calendar_range WHERE id = 1").fetch_optional(&st.db).await?;
    if let Some((f, t)) = range {
        let days: Vec<NaiveDate> = sqlx::query_scalar("SELECT date FROM trading_day WHERE date BETWEEN $1 AND $2").bind(f).bind(t).fetch_all(&st.db).await?;
        tracing::info!("交易日历：{f} 至 {t}，{} 个交易日", days.len());
        *store().write().unwrap() = Calendar::new(days, f, t);
    } else {
        tracing::info!("交易日历：库里还没有，暂按工作日");
    }
    Ok(())
}

/// 从扶摇刷新今年和明年（扶摇的日历含已公布的未来交易日；明年未公布的部分不会返回，按工作日）
pub async fn refresh(st: &AppState) -> anyhow::Result<usize> {
    let y = crate::contract::today().year();
    let (f, t) = (NaiveDate::from_ymd_opt(y, 1, 1).unwrap(), NaiveDate::from_ymd_opt(y + 1, 12, 31).unwrap());
    let v = crate::feed::get(st, &format!("/api/a-share/calendar/trading-days?start_date={}&end_date={}", f.format("%Y%m%d"), t.format("%Y%m%d"))).await?;
    let days: Vec<NaiveDate> = v["data"]["item"].as_array().map(|a| a.iter().filter_map(|x| NaiveDate::parse_from_str(x["date"].as_str()?, "%Y%m%d").ok()).collect()).unwrap_or_default();
    if days.len() < 200 {
        anyhow::bail!("扶摇返回的交易日太少（{}），不更新", days.len());
    }
    // 已知范围只到返回的最后一个交易日（之后的日期按工作日）
    let to = *days.iter().max().unwrap();
    let mut tx = st.db.begin().await?;
    sqlx::query("DELETE FROM trading_day WHERE date BETWEEN $1 AND $2").bind(f).bind(to).execute(&mut *tx).await?;
    for d in &days {
        sqlx::query("INSERT INTO trading_day(date) VALUES ($1) ON CONFLICT DO NOTHING").bind(d).execute(&mut *tx).await?;
    }
    sqlx::query("INSERT INTO calendar_range(id, from_date, to_date) VALUES (1,$1,$2) ON CONFLICT (id) DO UPDATE SET from_date = $1, to_date = $2, updated_at = now()").bind(f).bind(to).execute(&mut *tx).await?;
    tx.commit().await?;
    *store().write().unwrap() = Calendar::new(days.clone(), f, to);
    Ok(days.len())
}
