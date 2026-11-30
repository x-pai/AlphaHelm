//! 「赚得怎么样」的计算（纯函数）：份额批次、费用与业绩报酬、净值收益与回撤、客户实得、分红拆分。
//! 金额用定点数；收益率、年化、XIRR 属于比率，内部用 f64 计算后取 4 位小数。口径见 docs/40-第4阶段实施.md。

use crate::money::round_amount;
use chrono::NaiveDate;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// 份额保留 2 位
pub fn round_units(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
}

// ---------- 份额批次 ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lot {
    pub id: i64,
    pub client: String,
    pub date: NaiveDate,
    /// 认购、申购的确认净值
    pub nav: Decimal,
    /// 高水位：认购净值，或上次计提业绩报酬时的净值
    pub hwm: Decimal,
    pub remaining: Decimal,
}

/// 先进先出赎回：返回（批次，赎回份额）；份额不够时报错
pub fn fifo_redeem(lots: &[Lot], client: &str, units: Decimal) -> Result<Vec<(i64, Decimal)>, String> {
    let mut mine: Vec<&Lot> = lots.iter().filter(|l| l.client == client && l.remaining > Decimal::ZERO).collect();
    mine.sort_by_key(|l| (l.date, l.id));
    let have: Decimal = mine.iter().map(|l| l.remaining).sum();
    if units <= Decimal::ZERO || units > have {
        return Err(format!("赎回份额 {units} 无效：持有 {have} 份"));
    }
    let mut left = units;
    let mut out = vec![];
    for l in mine {
        if left.is_zero() {
            break;
        }
        let take = l.remaining.min(left);
        out.push((l.id, take));
        left -= take;
    }
    Ok(out)
}

/// 业绩报酬（高水位法，按批次）：(单位净值 − 高水位) × 份额 × 提成比例；不高于高水位时为 0
pub fn perf_fee(lot: &Lot, nav: Decimal, units: Decimal, rate: Decimal) -> Decimal {
    if nav <= lot.hwm || units <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    round_amount((nav - lot.hwm) * units * rate)
}

/// 按日计提的固定费用：前一日资产净值 × 年费率 ÷ 365
pub fn daily_fee(net_asset: Decimal, annual_rate: Decimal) -> Decimal {
    round_amount(net_asset * annual_rate / Decimal::from(365))
}

// ---------- 净值收益 ----------

#[derive(Debug, Clone, PartialEq)]
pub struct NavPoint {
    pub date: NaiveDate,
    pub nav: Decimal,
    /// 当天除息的每份分红
    pub dividend: Decimal,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NavStats {
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// 区间收益 %（分红按除息日再投资复权）
    pub ret: Decimal,
    /// 年化 %（区间不足 30 天时不年化）
    pub annual: Option<Decimal>,
    /// 最大回撤 %
    pub max_drawdown: Decimal,
    /// 复权净值序列（起点为 1）
    pub series: Vec<(NaiveDate, Decimal)>,
}

fn pct(x: f64) -> Decimal {
    Decimal::from_f64(x * 100.0).unwrap_or_default().round_dp(2)
}

pub fn nav_stats(points: &[NavPoint]) -> Option<NavStats> {
    let mut ps: Vec<&NavPoint> = points.iter().filter(|p| p.nav > Decimal::ZERO).collect();
    ps.sort_by_key(|p| p.date);
    let first = *ps.first()?;
    let last = *ps.last()?;
    let mut adj = 1.0f64;
    let mut peak = 1.0f64;
    let mut mdd = 0.0f64;
    let mut series = vec![(first.date, Decimal::ONE)];
    for w in ps.windows(2) {
        let (a, b) = (w[0], w[1]);
        let r = ((b.nav + b.dividend) / a.nav).to_f64().unwrap_or(1.0);
        adj *= r;
        peak = peak.max(adj);
        mdd = mdd.max(1.0 - adj / peak);
        series.push((b.date, Decimal::from_f64(adj).unwrap_or_default().round_dp(6)));
    }
    let days = (last.date - first.date).num_days();
    let annual = (days >= 30).then(|| pct(adj.powf(365.0 / days as f64) - 1.0));
    Some(NavStats { from: first.date, to: last.date, ret: pct(adj - 1.0), annual, max_drawdown: pct(mdd), series })
}

// ---------- 客户实得 ----------

/// 资金加权年化（XIRR）。cashflows：投入为负、取回为正；最后一笔通常是当前市值。二分法求解。
pub fn xirr(cashflows: &[(NaiveDate, Decimal)]) -> Option<Decimal> {
    let first = cashflows.iter().map(|c| c.0).min()?;
    let flows: Vec<(f64, f64)> = cashflows.iter().map(|(d, a)| ((*d - first).num_days() as f64 / 365.0, a.to_f64().unwrap_or(0.0))).collect();
    if !(flows.iter().any(|f| f.1 < 0.0) && flows.iter().any(|f| f.1 > 0.0)) {
        return None;
    }
    let npv = |r: f64| flows.iter().map(|(t, a)| a / (1.0 + r).powf(*t)).sum::<f64>();
    let (mut lo, mut hi) = (-0.99f64, 10.0f64);
    if npv(lo).signum() == npv(hi).signum() {
        return None;
    }
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        if npv(lo).signum() == npv(mid).signum() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(pct((lo + hi) / 2.0))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClientResult {
    /// 认购申购投入
    pub invested: Decimal,
    /// 赎回、现金分红取回（已扣业绩报酬）
    pub received: Decimal,
    /// 当前持有市值 = 份额 × 最新单位净值
    pub value: Decimal,
    /// 实得 = 取回 + 市值 − 投入
    pub profit: Decimal,
    /// 资金加权年化 %
    pub xirr: Option<Decimal>,
}

/// flows：（日期，金额）投入为负、取回为正
pub fn client_result(flows: &[(NaiveDate, Decimal)], units: Decimal, nav: Decimal, asof: NaiveDate) -> ClientResult {
    let invested: Decimal = flows.iter().filter(|f| f.1 < Decimal::ZERO).map(|f| -f.1).sum();
    let received: Decimal = flows.iter().filter(|f| f.1 > Decimal::ZERO).map(|f| f.1).sum();
    let value = round_amount(units * nav);
    let mut cf = flows.to_vec();
    if value > Decimal::ZERO {
        cf.push((asof, value));
    }
    ClientResult { invested: round_amount(invested), received: round_amount(received), value, profit: round_amount(received + value - invested), xirr: xirr(&cf) }
}

// ---------- 分红 ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DividendShare {
    pub client: String,
    pub units: Decimal,
    pub amount: Decimal,
    /// 现金 / 再投资
    pub mode: String,
    /// 再投资折算的份额（除息后净值）
    pub reinvest_units: Decimal,
}

/// 每份分红不超过「单位净值 − 1」（可分配收益的简化口径）；按持有人偏好拆分
pub fn dividend_split(holders: &[(String, Decimal, String)], per_unit: Decimal, nav: Decimal) -> Result<Vec<DividendShare>, String> {
    if per_unit <= Decimal::ZERO {
        return Err("每份分红应大于 0".into());
    }
    if per_unit > nav - Decimal::ONE {
        return Err(format!("每份分红 {per_unit} 超过可分配（单位净值 {nav} − 1）"));
    }
    let ex_nav = nav - per_unit;
    Ok(holders
        .iter()
        .filter(|h| h.1 > Decimal::ZERO)
        .map(|(c, units, pref)| {
            let amount = round_amount(*units * per_unit);
            let reinvest = pref == "再投资";
            DividendShare { client: c.clone(), units: *units, amount, mode: if reinvest { "再投资" } else { "现金" }.into(), reinvest_units: if reinvest { round_units(amount / ex_nav) } else { Decimal::ZERO } }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }
    fn lot(id: i64, c: &str, date: NaiveDate, nav: Decimal, units: Decimal) -> Lot {
        Lot { id, client: c.into(), date, nav, hwm: nav, remaining: units }
    }

    #[test]
    fn fifo_and_perf_fee() {
        let lots = vec![lot(2, "A", d(3, 1), dec!(1.10), dec!(500000)), lot(1, "A", d(1, 1), dec!(1.00), dec!(1000000)), lot(3, "B", d(1, 1), dec!(1.00), dec!(1))];
        assert_eq!(fifo_redeem(&lots, "A", dec!(1200000)).unwrap(), vec![(1, dec!(1000000)), (2, dec!(200000))]);
        assert!(fifo_redeem(&lots, "A", dec!(2000000)).is_err());
        // 净值 1.25：批次 1 (1.25−1.00)×1,000,000×20% = 50,000；批次 2 (1.25−1.10)×500,000×20% = 15,000
        assert_eq!(perf_fee(&lots[1], dec!(1.25), dec!(1000000), dec!(0.2)), dec!(50000));
        assert_eq!(perf_fee(&lots[0], dec!(1.25), dec!(500000), dec!(0.2)), dec!(15000));
        assert_eq!(perf_fee(&lots[0], dec!(1.05), dec!(500000), dec!(0.2)), dec!(0), "低于高水位不提");
        assert_eq!(daily_fee(dec!(36500000), dec!(0.015)), dec!(1500));
    }

    #[test]
    fn nav_stats_with_dividend() {
        let p = |m, day, nav, div| NavPoint { date: d(m, day), nav, dividend: div };
        // 1.00 → 1.20 → 除息 0.10 后 1.08（复权 = 1.20 × 1.18/1.20…）→ 1.188
        let s = nav_stats(&[p(1, 1, dec!(1.00), dec!(0)), p(2, 1, dec!(1.20), dec!(0)), p(3, 1, dec!(1.08), dec!(0.10)), p(4, 1, dec!(1.188), dec!(0))]).unwrap();
        // 复权：1.2 → 1.2×1.18/1.2=1.18 → 1.18×1.188/1.08=1.298
        assert_eq!(s.ret, dec!(29.80));
        assert_eq!(s.max_drawdown, dec!(1.67)); // 1.20 → 1.18
        assert!(s.annual.is_some());
        assert!(nav_stats(&[]).is_none());
    }

    #[test]
    fn client_result_and_xirr() {
        // 投入 100 万，一年后市值 110 万：XIRR ≈ 10%
        let r = client_result(&[(d(1, 1), dec!(-1000000))], dec!(1000000), dec!(1.10), NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        assert_eq!((r.invested, r.value, r.profit), (dec!(1000000), dec!(1100000), dec!(100000)));
        assert_eq!(r.xirr, Some(dec!(10.00)));
        // 中途分红取回
        let r = client_result(&[(d(1, 1), dec!(-1000000)), (d(7, 1), dec!(50000))], dec!(1000000), dec!(1.05), NaiveDate::from_ymd_opt(2027, 1, 1).unwrap());
        assert_eq!(r.profit, dec!(100000));
        assert!(r.xirr.unwrap() > dec!(10.00), "提前取回，资金加权年化更高");
        assert!(xirr(&[(d(1, 1), dec!(-1))]).is_none());
    }

    #[test]
    fn dividend_split_by_preference() {
        let hs = vec![("A".to_string(), dec!(1000000), "现金".to_string()), ("B".to_string(), dec!(500000), "再投资".to_string())];
        let v = dividend_split(&hs, dec!(0.05), dec!(1.25)).unwrap();
        assert_eq!(v[0].amount, dec!(50000));
        assert_eq!((v[1].amount, v[1].reinvest_units), (dec!(25000), dec!(20833.33))); // 25,000 ÷ 1.20
        assert!(dividend_split(&hs, dec!(0.30), dec!(1.25)).is_err(), "超过可分配");
    }
}
