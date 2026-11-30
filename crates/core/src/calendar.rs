//! 交易日历（纯数据结构）：已知区间内按交易所日历判断，区间外退回「周一到周五」。

use chrono::{Datelike, NaiveDate};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default)]
pub struct Calendar {
    days: BTreeSet<NaiveDate>,
    /// 已知日历的范围（含）；范围外按工作日
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
}

fn weekday(d: NaiveDate) -> bool {
    d.weekday().num_days_from_monday() < 5
}

impl Calendar {
    pub fn new(days: impl IntoIterator<Item = NaiveDate>, from: NaiveDate, to: NaiveDate) -> Self {
        Self { days: days.into_iter().filter(|d| *d >= from && *d <= to).collect(), from: Some(from), to: Some(to) }
    }

    pub fn known(&self, d: NaiveDate) -> bool {
        matches!((self.from, self.to), (Some(f), Some(t)) if d >= f && d <= t)
    }

    pub fn is_trading(&self, d: NaiveDate) -> bool {
        if self.known(d) {
            self.days.contains(&d)
        } else {
            weekday(d)
        }
    }

    /// 严格之后的下一个交易日
    pub fn next(&self, d: NaiveDate) -> NaiveDate {
        let mut x = d.succ_opt().unwrap_or(d);
        for _ in 0..40 {
            if self.is_trading(x) {
                return x;
            }
            x = x.succ_opt().unwrap_or(x);
        }
        x
    }

    /// 严格之前的上一个交易日
    pub fn prev(&self, d: NaiveDate) -> NaiveDate {
        let mut x = d.pred_opt().unwrap_or(d);
        for _ in 0..40 {
            if self.is_trading(x) {
                return x;
            }
            x = x.pred_opt().unwrap_or(x);
        }
        x
    }

    /// 往后数第 n 个交易日
    pub fn add(&self, d: NaiveDate, n: u32) -> NaiveDate {
        (0..n).fold(d, |x, _| self.next(x))
    }

    /// 某月最后一个交易日
    pub fn last_of_month(&self, y: i32, m: u32) -> Option<NaiveDate> {
        let first_next = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1)? } else { NaiveDate::from_ymd_opt(y, m + 1, 1)? };
        Some(self.prev(first_next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    // 2026 年国庆：10-01 至 10-07 休市，10-08 开市（扶摇实测）
    fn cal() -> Calendar {
        let days = [d(9, 28), d(9, 29), d(9, 30), d(10, 8), d(10, 9), d(10, 12)];
        Calendar::new(days, d(9, 28), d(10, 12))
    }

    #[test]
    fn holidays_and_fallback() {
        let c = cal();
        assert!(!c.is_trading(d(10, 5)), "国庆休市（虽是周一）");
        assert!(c.is_trading(d(10, 8)));
        assert_eq!(c.next(d(9, 30)), d(10, 8));
        assert_eq!(c.prev(d(10, 8)), d(9, 30));
        assert_eq!(c.add(d(9, 29), 3), d(10, 9));
        // 已知范围外按工作日
        assert!(c.is_trading(d(11, 30)));
        assert!(!c.is_trading(d(11, 29)));
        assert_eq!(Calendar::default().next(d(11, 27)), d(11, 30), "空日历按工作日");
        assert_eq!(c.last_of_month(2026, 9), Some(d(9, 30)));
    }
}
