//! 编译（纯函数）：一个决定 → 一份委托的订单。按该委托的 Mandate 裁剪目标，取整数量和价格，
//! 检查涨跌停、停牌、现金，逐笔走事前检查。被裁剪或跳过的都写明原因。口径见 docs/30-第3阶段实施.md 第 4 节。

use crate::money::round_amount;
use crate::risk::{self, Book, CheckItem, CheckResult, Rule, RuleKind, Trade, TradeSide};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// 证券的交易资料
#[derive(Debug, Clone, Default)]
pub struct SecMeta {
    pub industry: Option<String>,
    pub is_st: Option<bool>,
    /// 当日涨跌停价（没有就不检查）
    pub zt: Option<Decimal>,
    pub dt: Option<Decimal>,
    pub tick: Option<Decimal>,
    pub suspended: bool,
    /// 现价（没有就用持仓成本价；新买入的证券必须有）
    pub price: Option<Decimal>,
}

/// 一份委托的输入
#[derive(Debug, Clone)]
pub struct AccountIn {
    pub product: String,
    pub book: Book,
    pub rules: Vec<Rule>,
    /// 锁定：不调整
    pub locked: BTreeSet<String>,
    /// 排除：目标视为 0
    pub excluded: BTreeSet<String>,
    /// 已有未完成订单的证券
    pub busy: BTreeSet<String>,
    pub secs: HashMap<String, SecMeta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// 调仓到权重（证券 → %）
    Weights { weights: BTreeMap<String, Decimal> },
    /// 每只持仓减仓 pct%
    Reduce { pct: Decimal },
    /// 卖出某证券的全部可用数量
    SellCode { code: String },
    /// 指定订单（例如预案的卖出建议）
    Explicit { orders: Vec<ExplicitOrder> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplicitOrder {
    pub code: String,
    pub side: TradeSide,
    pub qty: i64,
}

impl Target {
    /// 只含卖出：降风险
    pub fn reduces_risk(&self) -> bool {
        match self {
            Target::Reduce { .. } | Target::SellCode { .. } => true,
            Target::Explicit { orders } => orders.iter().all(|o| o.side == TradeSide::Sell),
            Target::Weights { .. } => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Draft {
    pub code: String,
    pub side: TradeSide,
    pub qty: i64,
    pub price: Decimal,
    pub amount: Decimal,
    /// 最严的检查结果
    pub result: CheckResult,
    pub checks: Vec<CheckItem>,
    /// 裁剪说明
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Skip {
    pub code: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub product: String,
    pub orders: Vec<Draft>,
    pub skipped: Vec<Skip>,
    pub cash: Decimal,
    /// 全部成交后的现金（估算）
    pub cash_after: Decimal,
}

fn rank(r: CheckResult) -> u8 {
    match r {
        CheckResult::Pass => 0,
        CheckResult::Hint => 1,
        CheckResult::Unknown => 2,
        CheckResult::NeedRelease => 3,
        CheckResult::Forbid => 4,
    }
}

pub fn worst(items: &[CheckItem]) -> CheckResult {
    items.iter().map(|i| i.result).max_by_key(|r| rank(*r)).unwrap_or(CheckResult::Pass)
}

fn floor_lot(q: Decimal) -> i64 {
    i64::try_from((q / Decimal::from(100)).floor()).unwrap_or(0) * 100
}
fn ceil_lot(q: Decimal) -> i64 {
    i64::try_from((q / Decimal::from(100)).ceil()).unwrap_or(0) * 100
}

/// 价格按最小价位取整：买入向下、卖出向上（都更保守），并限制在涨跌停之间
pub fn limit_price(side: TradeSide, px: Decimal, m: &SecMeta) -> Decimal {
    let tick = m.tick.filter(|t| *t > Decimal::ZERO).unwrap_or(Decimal::new(1, 2));
    let steps = px / tick;
    let mut p = match side {
        TradeSide::Buy => steps.floor() * tick,
        TradeSide::Sell => steps.ceil() * tick,
    };
    if let Some(z) = m.zt {
        p = p.min(z);
    }
    if let Some(d) = m.dt {
        p = p.max(d);
    }
    p.normalize()
}

/// 不能交易的原因（停牌、涨停买入、跌停卖出、没有价格）
fn blocked(side: TradeSide, m: &SecMeta, px: Option<Decimal>) -> Option<String> {
    if m.suspended {
        return Some("停牌".into());
    }
    let px = px?;
    match side {
        TradeSide::Buy if m.zt.is_some_and(|z| px >= z) => Some(format!("涨停（{px}）买不进")),
        TradeSide::Sell if m.dt.is_some_and(|d| px <= d) => Some(format!("跌停（{px}）卖不出")),
        _ => None,
    }
}

/// 上限类规则的有效上限（%）：单票、行业按上限的 95%，权益按 97%
fn caps(rules: &[Rule]) -> (Option<Decimal>, Vec<(Option<String>, Decimal)>, Option<Decimal>) {
    let k95 = Decimal::new(95, 2);
    let k97 = Decimal::new(97, 2);
    let single = rules.iter().filter_map(|r| if let RuleKind::SingleMax { limit } = r.kind { Some(limit * k95) } else { None }).min();
    let industry = rules.iter().filter_map(|r| if let RuleKind::IndustryMax { limit, industry } = &r.kind { Some((industry.clone(), *limit * k95)) } else { None }).collect();
    let equity = rules.iter().filter_map(|r| if let RuleKind::EquityMax { limit } = r.kind { Some(limit * k97) } else { None }).min();
    (single, industry, equity)
}

fn forbidden(rules: &[Rule], code: &str, m: &SecMeta) -> Option<&'static str> {
    for r in rules.iter().filter(|r| r.level == risk::Level::Forbid) {
        match &r.kind {
            RuleKind::ForbidSt if m.is_st == Some(true) => return Some("ST，禁投"),
            RuleKind::ForbidCodes { codes } if codes.iter().any(|c| c == code) => return Some("禁投标的"),
            RuleKind::ForbidIndustries { industries } if m.industry.as_ref().is_some_and(|i| industries.contains(i)) => return Some("禁投行业"),
            _ => {}
        }
    }
    None
}

/// 目标数量（股）：按权重，经 Mandate 裁剪
fn weight_targets(a: &AccountIn, weights: &BTreeMap<String, Decimal>, notes: &mut HashMap<String, Vec<String>>, skipped: &mut Vec<Skip>) -> BTreeMap<String, Decimal> {
    let asset = a.book.asset();
    let (single, industry_caps, equity_cap) = caps(&a.rules);
    let held: BTreeSet<String> = a.book.positions.iter().filter(|p| p.qty > 0).map(|p| p.code.clone()).collect();
    let codes: BTreeSet<String> = held.iter().cloned().chain(weights.keys().cloned()).collect();
    // 目标权重（%）
    let mut w: BTreeMap<String, Decimal> = BTreeMap::new();
    for code in codes {
        if a.locked.contains(&code) {
            skipped.push(Skip { code: code.clone(), reason: "锁定，不调整".into() });
            continue;
        }
        let m = a.secs.get(&code).cloned().unwrap_or_default();
        let mut x = if a.excluded.contains(&code) {
            if weights.get(&code).is_some_and(|v| *v > Decimal::ZERO) {
                notes.entry(code.clone()).or_default().push("委托排除了这只证券，目标为 0".into());
            }
            Decimal::ZERO
        } else {
            weights.get(&code).copied().unwrap_or_default()
        };
        if x > Decimal::ZERO {
            if let Some(why) = forbidden(&a.rules, &code, &m) {
                notes.entry(code.clone()).or_default().push(format!("{why}，目标为 0"));
                x = Decimal::ZERO;
            }
        }
        if let Some(cap) = single.filter(|c| x > *c) {
            notes.entry(code.clone()).or_default().push(format!("单票按上限的 95% 控制：{x}% → {}%", cap.round_dp(2)));
            x = cap;
        }
        w.insert(code, x);
    }
    // 行业
    for (ind, cap) in industry_caps {
        let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for code in w.keys() {
            if let Some(i) = a.secs.get(code).and_then(|m| m.industry.clone()) {
                if ind.as_ref().is_none_or(|x| x == &i) {
                    by.entry(i).or_default().push(code.clone());
                }
            }
        }
        for (i, cs) in by {
            let sum: Decimal = cs.iter().map(|c| w[c]).sum();
            if sum > cap && sum > Decimal::ZERO {
                let k = cap / sum;
                for c in &cs {
                    let v = w[c] * k;
                    notes.entry(c.clone()).or_default().push(format!("行业「{i}」合计 {}% 超过上限的 95%（{}%），按比例缩小", sum.round_dp(2), cap.round_dp(2)));
                    w.insert(c.clone(), v);
                }
            }
        }
    }
    // 权益
    if let Some(cap) = equity_cap {
        let locked_mv: Decimal = a.book.positions.iter().filter(|p| a.locked.contains(&p.code)).map(|p| p.mv()).sum();
        let locked_pct = if asset > Decimal::ZERO { locked_mv / asset * Decimal::from(100) } else { Decimal::ZERO };
        let sum: Decimal = w.values().copied().sum::<Decimal>() + locked_pct;
        if sum > cap && sum > locked_pct {
            let k = ((cap - locked_pct) / (sum - locked_pct)).max(Decimal::ZERO);
            for (c, v) in w.iter_mut() {
                *v *= k;
                notes.entry(c.clone()).or_default().push(format!("权益合计 {}% 超过上限的 97%（{}%），按比例缩小", sum.round_dp(2), cap.round_dp(2)));
            }
        }
    }
    w.into_iter().map(|(c, x)| (c, asset * x / Decimal::from(100))).collect()
}

pub fn compile(a: &AccountIn, target: &Target) -> Plan {
    let mut notes: HashMap<String, Vec<String>> = HashMap::new();
    let mut skipped: Vec<Skip> = vec![];
    let pos_of = |code: &str| a.book.positions.iter().find(|p| p.code == code);
    let price_of = |code: &str| a.secs.get(code).and_then(|m| m.price).or_else(|| pos_of(code).map(|p| p.price));

    // 1. 原始订单：（证券，方向，数量）
    let mut raw: Vec<(String, TradeSide, i64)> = vec![];
    match target {
        Target::Weights { weights } => {
            for (code, tmv) in weight_targets(a, weights, &mut notes, &mut skipped) {
                let Some(px) = price_of(&code).filter(|p| *p > Decimal::ZERO) else {
                    skipped.push(Skip { code, reason: "没有行情，无法计算数量".into() });
                    continue;
                };
                let cur = pos_of(&code).map_or(0, |p| p.qty);
                let delta = tmv / px - Decimal::from(cur);
                if delta > Decimal::ZERO {
                    let q = floor_lot(delta);
                    if q > 0 {
                        raw.push((code, TradeSide::Buy, q));
                    } else {
                        skipped.push(Skip { code, reason: "与目标的差额不足一手".into() });
                    }
                } else if delta < Decimal::ZERO {
                    // 卖到 0 时允许零股；否则按整手
                    let q = if tmv.is_zero() { cur } else { ceil_lot(-delta).min(cur) };
                    if q > 0 {
                        raw.push((code, TradeSide::Sell, q));
                    }
                }
            }
        }
        Target::Reduce { pct } => {
            for p in a.book.positions.iter().filter(|p| p.qty > 0) {
                if a.locked.contains(&p.code) {
                    skipped.push(Skip { code: p.code.clone(), reason: "锁定，不调整".into() });
                    continue;
                }
                let q = ceil_lot(Decimal::from(p.qty) * *pct / Decimal::from(100)).min(p.qty);
                if q > 0 {
                    raw.push((p.code.clone(), TradeSide::Sell, q));
                }
            }
        }
        Target::SellCode { code } => match pos_of(code) {
            Some(p) if p.qty > 0 => raw.push((code.clone(), TradeSide::Sell, p.qty)),
            _ => skipped.push(Skip { code: code.clone(), reason: "没有持仓".into() }),
        },
        Target::Explicit { orders } => raw.extend(orders.iter().map(|o| (o.code.clone(), o.side, o.qty))),
    }

    // 2. 可交易性：未完成订单、停牌、涨跌停、可用数量；价格取整
    let mut sells: Vec<(String, i64, Decimal)> = vec![];
    let mut buys: Vec<(String, i64, Decimal)> = vec![];
    for (code, side, qty) in raw {
        if a.busy.contains(&code) {
            skipped.push(Skip { code, reason: "已有未完成的订单，先处理旧订单".into() });
            continue;
        }
        let m = a.secs.get(&code).cloned().unwrap_or_default();
        let px = price_of(&code);
        if let Some(why) = blocked(side, &m, px) {
            skipped.push(Skip { code, reason: why });
            continue;
        }
        let Some(px) = px else {
            skipped.push(Skip { code, reason: "没有行情".into() });
            continue;
        };
        let lp = limit_price(side, px, &m);
        match side {
            TradeSide::Sell => {
                let can = pos_of(&code).map_or(0, |p| p.can_use);
                let q = qty.min(can);
                if q < qty {
                    notes.entry(code.clone()).or_default().push(format!("可用只有 {can} 股（今日买入 T+1 才能卖），先卖 {q} 股"));
                }
                if q > 0 {
                    sells.push((code, q, lp));
                } else {
                    skipped.push(Skip { code, reason: "没有可用数量".into() });
                }
            }
            TradeSide::Buy => buys.push((code, qty, lp)),
        }
    }

    // 3. 现金：现金 + 卖出预计所得 不够时，按比例缩小买入
    let proceeds: Decimal = sells.iter().map(|(_, q, p)| *p * Decimal::from(*q)).sum();
    let need: Decimal = buys.iter().map(|(_, q, p)| *p * Decimal::from(*q)).sum();
    let avail = a.book.cash + proceeds;
    if need > avail && need > Decimal::ZERO {
        let k = (avail.max(Decimal::ZERO)) / need;
        for (code, q, _) in buys.iter_mut() {
            let nq = floor_lot(Decimal::from(*q) * k);
            notes.entry(code.clone()).or_default().push(format!("现金不足，买入按 {}% 缩小：{} → {nq} 股", (k * Decimal::from(100)).round_dp(1), *q));
            *q = nq;
        }
        buys.retain(|(code, q, _)| {
            if *q == 0 {
                skipped.push(Skip { code: code.clone(), reason: "现金不足，缩小后不足一手".into() });
            }
            *q > 0
        });
    }

    // 4. 逐笔事前检查：先卖后买，每笔检查后把交易加到工作账本上
    let mut book = a.book.clone();
    let mut orders = vec![];
    let ordered = sells.into_iter().map(|x| (TradeSide::Sell, x)).chain(buys.into_iter().map(|x| (TradeSide::Buy, x)));
    for (side, (code, qty, price)) in ordered {
        let m = a.secs.get(&code).cloned().unwrap_or_default();
        let t = Trade { code: code.clone(), side, qty, price, industry: m.industry.clone(), is_st: m.is_st };
        // 卖出的现金先到位（A 股卖出所得当日可用）；检查时不让现金为负阻止买入
        let checks = match risk::pre_trade(&a.rules, &book, &t) {
            Ok(c) => c,
            Err(e) => {
                skipped.push(Skip { code, reason: e });
                continue;
            }
        };
        let result = worst(&checks);
        if result == CheckResult::Forbid {
            let why = checks.iter().filter(|c| c.result == CheckResult::Forbid).map(|c| c.text.clone()).collect::<Vec<_>>().join("；");
            skipped.push(Skip { code, reason: format!("事前检查禁止：{why}") });
            continue;
        }
        if let Ok(b) = risk::apply_trade(&book, &t) {
            book = b;
        }
        orders.push(Draft { notes: notes.remove(&code).unwrap_or_default(), code, side, qty, price, amount: round_amount(price * Decimal::from(qty)), result, checks });
    }
    // 只有说明、没有订单的证券，把说明并入跳过原因
    for (code, ns) in notes {
        if !orders.iter().any(|o| o.code == code) && !skipped.iter().any(|s| s.code == code) {
            skipped.push(Skip { code, reason: ns.join("；") });
        }
    }
    skipped.sort_by(|x, y| x.code.cmp(&y.code));
    Plan { product: a.product.clone(), orders, skipped, cash: round_amount(a.book.cash), cash_after: round_amount(book.cash) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::risk::{Level, Plan as RPlan, Pos};
    use rust_decimal_macros::dec;

    fn pos(code: &str, qty: i64, can: i64, price: Decimal) -> Pos {
        Pos { code: code.into(), qty, can_use: can, price, industry: None, is_st: Some(false) }
    }
    fn meta(price: Decimal, ind: &str) -> SecMeta {
        SecMeta { industry: Some(ind.into()), is_st: Some(false), zt: Some(price * dec!(1.1)), dt: Some(price * dec!(0.9)), tick: Some(dec!(0.01)), suspended: false, price: Some(price) }
    }
    fn rule(id: &str, kind: RuleKind, level: Level) -> Rule {
        Rule { id: id.into(), kind, level, source: String::new(), plan: RPlan::None, plan_note: String::new() }
    }
    // 资产 1,000,000：现金 500,000；A 银行 300,000（30%）；B 家电 200,000（20%）
    fn acct() -> AccountIn {
        let mut secs = HashMap::new();
        secs.insert("A".into(), meta(dec!(10), "银行"));
        secs.insert("B".into(), meta(dec!(20), "家电"));
        secs.insert("C".into(), meta(dec!(50), "银行"));
        AccountIn {
            product: "P01".into(),
            book: Book { cash: dec!(500000), positions: vec![pos("A", 30000, 30000, dec!(10)), pos("B", 10000, 10000, dec!(20))], units: None },
            rules: vec![rule("s", RuleKind::SingleMax { limit: dec!(25) }, Level::Forbid), rule("st", RuleKind::ForbidSt, Level::Forbid)],
            locked: BTreeSet::new(),
            excluded: BTreeSet::new(),
            busy: BTreeSet::new(),
            secs,
        }
    }
    fn w(xs: &[(&str, Decimal)]) -> Target {
        Target::Weights { weights: xs.iter().map(|(c, v)| (c.to_string(), *v)).collect() }
    }

    #[test]
    fn rebalance_with_single_cap() {
        // 目标 A 30%（上限 25% → 23.75%），B 20%，C 20%
        let p = compile(&acct(), &w(&[("A", dec!(30)), ("B", dec!(20)), ("C", dec!(20))]));
        let a = p.orders.iter().find(|o| o.code == "A").unwrap();
        assert_eq!((a.side, a.qty), (TradeSide::Sell, 6300)); // 300,000 → 237,500：卖 6,250 → 向上取整 6,300
        assert!(a.notes[0].contains("单票按上限的 95%"));
        let c = p.orders.iter().find(|o| o.code == "C").unwrap();
        assert_eq!((c.side, c.qty, c.price), (TradeSide::Buy, 4000, dec!(50)));
        assert!(!p.orders.iter().any(|o| o.code == "B"), "B 已在目标上");
        assert_eq!(p.orders[0].side, TradeSide::Sell, "先卖后买");
    }

    #[test]
    fn industry_and_equity_caps_scale_down() {
        let mut a = acct();
        a.rules.push(rule("i", RuleKind::IndustryMax { limit: dec!(40), industry: None }, Level::Confirm));
        a.rules.push(rule("e", RuleKind::EquityMax { limit: dec!(60) }, Level::Confirm));
        // 银行 A 20% + C 25% = 45% > 38% → 缩小；权益 45+30 > 58.2 → 再缩小
        let p = compile(&a, &w(&[("A", dec!(20)), ("C", dec!(25)), ("B", dec!(30))]));
        let notes: Vec<&String> = p.orders.iter().flat_map(|o| &o.notes).collect();
        assert!(notes.iter().any(|n| n.contains("行业「银行」")));
        assert!(notes.iter().any(|n| n.contains("权益合计")));
        // 交易后：权益不超过 60%
        let mut book = a.book.clone();
        for o in &p.orders {
            book = risk::apply_trade(&book, &Trade { code: o.code.clone(), side: o.side, qty: o.qty, price: o.price, industry: None, is_st: None }).unwrap();
        }
        assert!(book.mv() / book.asset() <= dec!(0.60));
    }

    #[test]
    fn forbidden_locked_busy_blocked() {
        let mut a = acct();
        a.secs.get_mut("C").unwrap().is_st = Some(true);
        a.locked.insert("A".into());
        a.busy.insert("B".into());
        let p = compile(&a, &w(&[("A", dec!(10)), ("B", dec!(10)), ("C", dec!(10))]));
        assert!(p.orders.is_empty(), "{:?}", p.orders);
        let r: HashMap<&str, &str> = p.skipped.iter().map(|s| (s.code.as_str(), s.reason.as_str())).collect();
        assert!(r["A"].contains("锁定"));
        assert!(r["B"].contains("未完成"));
        assert!(r["C"].contains("ST"));
        // 停牌、涨停
        let mut a = acct();
        a.secs.get_mut("C").unwrap().suspended = true;
        a.secs.get_mut("B").unwrap().price = Some(dec!(22)); // = 涨停价
        let p = compile(&a, &w(&[("A", dec!(20)), ("B", dec!(25)), ("C", dec!(5))]));
        let r: HashMap<&str, &str> = p.skipped.iter().map(|s| (s.code.as_str(), s.reason.as_str())).collect();
        assert!(r["C"].contains("停牌"));
        assert!(r["B"].contains("涨停"));
    }

    #[test]
    fn cash_shortfall_scales_buys() {
        let mut a = acct();
        a.book.cash = dec!(50000);
        a.rules.clear();
        let p = compile(&a, &w(&[("A", dec!(30)), ("B", dec!(20)), ("C", dec!(60))]));
        let c = p.orders.iter().find(|o| o.code == "C").unwrap();
        assert!(c.notes.iter().any(|n| n.contains("现金不足")));
        assert!(p.cash_after >= Decimal::ZERO, "{}", p.cash_after);
    }

    #[test]
    fn reduce_and_sell_code_respect_can_use() {
        let mut a = acct();
        a.book.positions[1].can_use = 2000;
        a.rules.clear();
        let p = compile(&a, &Target::Reduce { pct: dec!(30) });
        let q: HashMap<&str, i64> = p.orders.iter().map(|o| (o.code.as_str(), o.qty)).collect();
        assert_eq!(q["A"], 9000);
        assert_eq!(q["B"], 2000);
        assert!(p.orders.iter().find(|o| o.code == "B").unwrap().notes[0].contains("可用只有"));
        assert!(Target::Reduce { pct: dec!(30) }.reduces_risk());
        let p = compile(&a, &Target::SellCode { code: "A".into() });
        assert_eq!(p.orders[0].qty, 30000);
        let p = compile(&a, &Target::SellCode { code: "Z".into() });
        assert_eq!(p.skipped[0].reason, "没有持仓");
    }

    #[test]
    fn price_rounding_and_limits() {
        let m = SecMeta { tick: Some(dec!(0.01)), zt: Some(dec!(11.00)), dt: Some(dec!(9.00)), ..Default::default() };
        assert_eq!(limit_price(TradeSide::Buy, dec!(10.237), &m), dec!(10.23));
        assert_eq!(limit_price(TradeSide::Sell, dec!(10.231), &m), dec!(10.24));
        assert_eq!(limit_price(TradeSide::Buy, dec!(11.5), &m), dec!(11));
        assert_eq!(limit_price(TradeSide::Sell, dec!(8.5), &m), dec!(9));
    }
}
