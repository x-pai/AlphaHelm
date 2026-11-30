//! 风控计算（纯函数）：Mandate 规则对照券商持仓，算出当前值、利用率、是否越界和预案的卖出建议；
//! 事前检查；签约检查；回撤；现金缺口。口径见 docs/20-第2阶段实施.md。

use crate::money::{de_decimal, round_amount};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------- Mandate 规则 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Level {
    #[serde(rename = "提示")]
    Hint,
    #[serde(rename = "确认")]
    Confirm,
    #[serde(rename = "禁止")]
    Forbid,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Hint => "提示",
            Level::Confirm => "确认",
            Level::Forbid => "禁止",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuleKind {
    /// 单票上限（%）
    SingleMax {
        #[serde(deserialize_with = "de_decimal")]
        limit: Decimal,
    },
    /// 行业上限（%）；industry 为空表示每个行业
    IndustryMax {
        #[serde(deserialize_with = "de_decimal")]
        limit: Decimal,
        #[serde(default)]
        industry: Option<String>,
    },
    /// 权益仓位上限（%）
    EquityMax {
        #[serde(deserialize_with = "de_decimal")]
        limit: Decimal,
    },
    ForbidSt,
    ForbidCodes { codes: Vec<String> },
    ForbidIndustries { industries: Vec<String> },
    /// 单位净值预警线
    NavWarn {
        #[serde(deserialize_with = "de_decimal")]
        line: Decimal,
    },
    /// 单位净值止损线
    NavStop {
        #[serde(deserialize_with = "de_decimal")]
        line: Decimal,
    },
}

impl RuleKind {
    pub fn label(&self) -> &'static str {
        match self {
            RuleKind::SingleMax { .. } => "单票上限",
            RuleKind::IndustryMax { .. } => "行业上限",
            RuleKind::EquityMax { .. } => "权益上限",
            RuleKind::ForbidSt => "禁投 ST",
            RuleKind::ForbidCodes { .. } => "禁投标的",
            RuleKind::ForbidIndustries { .. } => "禁投行业",
            RuleKind::NavWarn { .. } => "净值预警线",
            RuleKind::NavStop { .. } => "净值止损线",
        }
    }
    pub fn is_forbid(&self) -> bool {
        matches!(self, RuleKind::ForbidSt | RuleKind::ForbidCodes { .. } | RuleKind::ForbidIndustries { .. })
    }
    pub fn is_nav(&self) -> bool {
        matches!(self, RuleKind::NavWarn { .. } | RuleKind::NavStop { .. })
    }
}

/// 处置预案：系统按预案算出卖出建议（只是预览，不下单）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Plan {
    /// 只提醒
    #[default]
    None,
    /// 卖到上限的 95%
    Trim,
    /// 全部卖出
    SellAll,
    /// 权益降到 pct%
    EquityTo {
        #[serde(deserialize_with = "de_decimal")]
        pct: Decimal,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    #[serde(flatten)]
    pub kind: RuleKind,
    pub level: Level,
    /// 合同条款等来源
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub plan: Plan,
    /// 预案的文字说明，例如「按流动性从高到低卖出」
    #[serde(default)]
    pub plan_note: String,
}

/// 检查规则本身是否合理（录入时调用）
pub fn validate(rules: &[Rule]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for r in rules {
        if r.id.trim().is_empty() || !ids.insert(r.id.clone()) {
            return Err(format!("规则编号为空或重复：{}", r.id));
        }
        let pct_ok = |v: Decimal| v > Decimal::ZERO && v <= Decimal::from(100);
        match &r.kind {
            RuleKind::SingleMax { limit } | RuleKind::IndustryMax { limit, .. } | RuleKind::EquityMax { limit } if !pct_ok(*limit) => {
                return Err(format!("{}：上限应在 0–100% 之间", r.kind.label()))
            }
            RuleKind::NavWarn { line } | RuleKind::NavStop { line } if *line <= Decimal::ZERO => return Err(format!("{}：净值线应大于 0", r.kind.label())),
            RuleKind::ForbidCodes { codes } if codes.is_empty() => return Err("禁投标的：至少填一只证券".into()),
            RuleKind::ForbidIndustries { industries } if industries.is_empty() => return Err("禁投行业：至少填一个行业".into()),
            _ => {}
        }
        if let Plan::EquityTo { pct } = &r.plan {
            if !(*pct >= Decimal::ZERO && *pct < Decimal::from(100)) {
                return Err("预案「权益降到」应在 0–100% 之间".into());
            }
        }
    }
    let warn = rules.iter().find_map(|r| if let RuleKind::NavWarn { line } = r.kind { Some(line) } else { None });
    let stop = rules.iter().find_map(|r| if let RuleKind::NavStop { line } = r.kind { Some(line) } else { None });
    if let (Some(w), Some(s)) = (warn, stop) {
        if s >= w {
            return Err("止损线应低于预警线".into());
        }
    }
    Ok(())
}

// ---------- 输入 ----------

#[derive(Debug, Clone)]
pub struct Pos {
    pub code: String,
    pub qty: i64,
    pub can_use: i64,
    pub price: Decimal,
    /// None 表示还没有资料
    pub industry: Option<String>,
    pub is_st: Option<bool>,
}

impl Pos {
    pub fn mv(&self) -> Decimal {
        self.price * Decimal::from(self.qty)
    }
}

#[derive(Debug, Clone)]
pub struct Book {
    pub cash: Decimal,
    pub positions: Vec<Pos>,
    /// 份额（以 TA 为准，人工维护）
    pub units: Option<Decimal>,
}

impl Book {
    pub fn mv(&self) -> Decimal {
        self.positions.iter().map(Pos::mv).sum()
    }
    pub fn asset(&self) -> Decimal {
        self.cash + self.mv()
    }
    pub fn nav(&self) -> Option<Decimal> {
        self.units.filter(|u| *u > Decimal::ZERO).map(|u| (self.asset() / u).round_dp(4))
    }
    fn pct(&self, mv: Decimal) -> Decimal {
        let a = self.asset();
        if a <= Decimal::ZERO {
            Decimal::ZERO
        } else {
            (mv / a * Decimal::from(100)).round_dp(2)
        }
    }
}

// ---------- 输出 ----------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sell {
    pub code: String,
    pub qty: i64,
    pub amount: Decimal,
    /// 可用数量不足时说明（例如今日买入 T+1 才能卖）
    pub short: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub rule_id: String,
    pub rule: &'static str,
    pub level: Level,
    /// 证券代码、行业名、「权益」或「净值」
    pub subject: String,
    /// 当前值：百分比，或单位净值
    pub value: Decimal,
    /// 阈值：百分比上限，或净值线
    pub limit: Decimal,
    /// 利用率 %（只对上限类）
    pub utilization: Option<Decimal>,
    pub breached: bool,
    pub near: bool,
    pub text: String,
    pub plan_note: String,
    pub suggestion: Vec<Sell>,
}

const NEAR: i64 = 95;

fn ceil_100(q: Decimal) -> i64 {
    let lots = (q / Decimal::from(100)).ceil();
    i64::try_from(lots).unwrap_or(0) * 100
}

/// 按同一比例减仓：fraction 为要卖出的市值比例（0–1）
fn sell_prop(ps: &[&Pos], fraction: Decimal) -> Vec<Sell> {
    ps.iter()
        .filter(|p| p.qty > 0 && p.price > Decimal::ZERO)
        .filter_map(|p| {
            let want = ceil_100(Decimal::from(p.qty) * fraction).min(p.qty);
            (want > 0).then(|| {
                let qty = want.min(p.can_use);
                Sell { code: p.code.clone(), qty, amount: round_amount(p.price * Decimal::from(qty)), short: qty < want }
            })
        })
        .collect()
}

fn trim(ps: &[&Pos], current_mv: Decimal, target_mv: Decimal) -> Vec<Sell> {
    if current_mv <= target_mv || current_mv <= Decimal::ZERO {
        return vec![];
    }
    sell_prop(ps, (current_mv - target_mv) / current_mv)
}

fn sell_all(ps: &[&Pos]) -> Vec<Sell> {
    ps.iter()
        .filter(|p| p.qty > 0)
        .map(|p| {
            let qty = p.can_use.min(p.qty);
            Sell { code: p.code.clone(), qty, amount: round_amount(p.price * Decimal::from(qty)), short: qty < p.qty }
        })
        .collect()
}

fn suggest(plan: &Plan, book: &Book, subject_ps: &[&Pos], subject_mv: Decimal, limit_pct: Option<Decimal>) -> Vec<Sell> {
    let asset = book.asset();
    match plan {
        Plan::None => vec![],
        Plan::SellAll => sell_all(subject_ps),
        Plan::Trim => match limit_pct {
            Some(l) => trim(subject_ps, subject_mv, asset * l * Decimal::new(95, 4)),
            None => vec![],
        },
        Plan::EquityTo { pct } => {
            let all: Vec<&Pos> = book.positions.iter().collect();
            trim(&all, book.mv(), asset * *pct / Decimal::from(100))
        }
    }
}

fn limit_finding(r: &Rule, book: &Book, subject: String, ps: Vec<&Pos>, limit: Decimal) -> Finding {
    let mv: Decimal = ps.iter().map(|p| p.mv()).sum();
    let value = book.pct(mv);
    let util = if limit > Decimal::ZERO { (value / limit * Decimal::from(100)).round_dp(1) } else { Decimal::ZERO };
    let breached = value > limit;
    let near = !breached && util >= Decimal::from(NEAR);
    let suggestion = if breached { suggest(&r.plan, book, &ps, mv, Some(limit)) } else { vec![] };
    Finding {
        rule_id: r.id.clone(),
        rule: r.kind.label(),
        level: r.level,
        text: format!("{} {subject}：{value}% / 上限 {limit}%", r.kind.label()),
        subject,
        value,
        limit,
        utilization: Some(util),
        breached,
        near,
        plan_note: r.plan_note.clone(),
        suggestion,
    }
}

/// 按规则逐条计算。上限类对每个对象都给出一条（含未越界的，用于显示利用率）；
/// 禁投类只给出违规的持仓；净值线在有份额时给出一条。
pub fn evaluate(rules: &[Rule], book: &Book) -> Vec<Finding> {
    let mut out = vec![];
    for r in rules {
        match &r.kind {
            RuleKind::SingleMax { limit } => {
                for p in book.positions.iter().filter(|p| p.qty > 0) {
                    out.push(limit_finding(r, book, p.code.clone(), vec![p], *limit));
                }
            }
            RuleKind::IndustryMax { limit, industry } => {
                let mut by: BTreeMap<String, Vec<&Pos>> = BTreeMap::new();
                for p in book.positions.iter().filter(|p| p.qty > 0) {
                    if let Some(i) = &p.industry {
                        if industry.as_ref().is_none_or(|x| x == i) {
                            by.entry(i.clone()).or_default().push(p);
                        }
                    }
                }
                for (i, ps) in by {
                    out.push(limit_finding(r, book, i, ps, *limit));
                }
            }
            RuleKind::EquityMax { limit } => {
                out.push(limit_finding(r, book, "权益".into(), book.positions.iter().filter(|p| p.qty > 0).collect(), *limit));
            }
            RuleKind::ForbidSt | RuleKind::ForbidCodes { .. } | RuleKind::ForbidIndustries { .. } => {
                for p in book.positions.iter().filter(|p| p.qty > 0) {
                    let hit = match &r.kind {
                        RuleKind::ForbidSt => p.is_st == Some(true),
                        RuleKind::ForbidCodes { codes } => codes.iter().any(|c| c == &p.code),
                        RuleKind::ForbidIndustries { industries } => p.industry.as_ref().is_some_and(|i| industries.contains(i)),
                        _ => false,
                    };
                    if hit {
                        let pv = book.pct(p.mv());
                        out.push(Finding {
                            rule_id: r.id.clone(),
                            rule: r.kind.label(),
                            level: r.level,
                            subject: p.code.clone(),
                            value: pv,
                            limit: Decimal::ZERO,
                            utilization: None,
                            breached: true,
                            near: false,
                            text: format!("{}：持有 {} {} 股（{pv}%）", r.kind.label(), p.code, p.qty),
                            plan_note: r.plan_note.clone(),
                            suggestion: suggest(&r.plan, book, &[p], p.mv(), None),
                        });
                    }
                }
            }
            RuleKind::NavWarn { line } | RuleKind::NavStop { line } => {
                if let Some(nav) = book.nav() {
                    let breached = nav < *line;
                    let all: Vec<&Pos> = book.positions.iter().collect();
                    out.push(Finding {
                        rule_id: r.id.clone(),
                        rule: r.kind.label(),
                        level: Level::Forbid,
                        subject: "净值".into(),
                        value: nav,
                        limit: *line,
                        utilization: None,
                        breached,
                        near: false,
                        text: format!("单位净值 {nav}（估算）/ {} {line}", r.kind.label()),
                        plan_note: r.plan_note.clone(),
                        suggestion: if breached { suggest(&r.plan, book, &all, book.mv(), None) } else { vec![] },
                    });
                }
            }
        }
    }
    out
}

// ---------- 事前检查 ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeSide {
    #[serde(rename = "买入")]
    Buy,
    #[serde(rename = "卖出")]
    Sell,
}

#[derive(Debug, Clone)]
pub struct Trade {
    pub code: String,
    pub side: TradeSide,
    pub qty: i64,
    pub price: Decimal,
    pub industry: Option<String>,
    pub is_st: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CheckResult {
    #[serde(rename = "通过")]
    Pass,
    #[serde(rename = "提示")]
    Hint,
    #[serde(rename = "需放行")]
    NeedRelease,
    #[serde(rename = "禁止")]
    Forbid,
    #[serde(rename = "资料不全")]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CheckItem {
    pub rule_id: String,
    pub rule: &'static str,
    pub result: CheckResult,
    pub text: String,
}

fn result_of(level: Level) -> CheckResult {
    match level {
        Level::Hint => CheckResult::Hint,
        Level::Confirm => CheckResult::NeedRelease,
        Level::Forbid => CheckResult::Forbid,
    }
}

/// 交易后的持仓：资产不变，现金变动，该证券数量变动（成交价按输入价格）
pub fn apply_trade(book: &Book, t: &Trade) -> Result<Book, String> {
    let mut b = book.clone();
    let amount = t.price * Decimal::from(t.qty);
    match t.side {
        TradeSide::Buy => {
            b.cash -= amount;
            match b.positions.iter_mut().find(|p| p.code == t.code) {
                Some(p) => p.qty += t.qty,
                None => b.positions.push(Pos { code: t.code.clone(), qty: t.qty, can_use: 0, price: t.price, industry: t.industry.clone(), is_st: t.is_st }),
            }
        }
        TradeSide::Sell => {
            let Some(p) = b.positions.iter_mut().find(|p| p.code == t.code) else { return Err(format!("没有持仓 {}", t.code)) };
            if t.qty > p.can_use {
                return Err(format!("可卖数量不足：可用 {} 股", p.can_use));
            }
            p.qty -= t.qty;
            p.can_use -= t.qty;
            b.cash += amount;
        }
    }
    Ok(b)
}

/// 事前检查：对每条规则给出结果。卖出只会降低风险，上限类和禁投类都判通过（净值线不因卖出变化）。
pub fn pre_trade(rules: &[Rule], book: &Book, t: &Trade) -> Result<Vec<CheckItem>, String> {
    if t.qty <= 0 || t.price <= Decimal::ZERO {
        return Err("数量和价格都应大于 0".into());
    }
    if t.qty % 100 != 0 && t.side == TradeSide::Buy {
        return Err("买入数量应为 100 股的整数倍".into());
    }
    let after = apply_trade(book, t)?;
    if t.side == TradeSide::Buy && after.cash < Decimal::ZERO {
        return Err(format!("现金不足：需要 {}，现金 {}", round_amount(t.price * Decimal::from(t.qty)), round_amount(book.cash)));
    }
    let findings = evaluate(rules, &after);
    let mut out = vec![];
    for r in rules.iter().filter(|r| !r.kind.is_nav()) {
        let item = |result, text: String| CheckItem { rule_id: r.id.clone(), rule: r.kind.label(), result, text };
        if t.side == TradeSide::Sell {
            out.push(item(CheckResult::Pass, "卖出不增加风险".into()));
            continue;
        }
        // 买入的证券缺资料，无法判断行业、ST 类规则
        let needs_industry = matches!(r.kind, RuleKind::IndustryMax { .. } | RuleKind::ForbidIndustries { .. });
        if (needs_industry && t.industry.is_none()) || (matches!(r.kind, RuleKind::ForbidSt) && t.is_st.is_none()) {
            out.push(item(CheckResult::Unknown, format!("{} 缺少{}资料", t.code, if needs_industry { "行业" } else { "ST" })));
            continue;
        }
        // 只看与这笔交易有关的对象
        let subject_of_trade = |f: &Finding| match r.kind {
            RuleKind::SingleMax { .. } => f.subject == t.code,
            RuleKind::IndustryMax { .. } => t.industry.as_ref() == Some(&f.subject),
            RuleKind::EquityMax { .. } => true,
            _ => f.subject == t.code,
        };
        match findings.iter().find(|f| f.rule_id == r.id && subject_of_trade(f)) {
            Some(f) if f.breached => out.push(item(result_of(r.level), format!("交易后 {}", f.text))),
            Some(f) if f.near => out.push(item(CheckResult::Pass, format!("通过，但接近上限：{}", f.text))),
            Some(f) => out.push(item(CheckResult::Pass, format!("交易后 {}", f.text))),
            None => out.push(item(CheckResult::Pass, "不涉及".into())),
        }
    }
    Ok(out)
}

// ---------- 签约检查 ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CashNeed {
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal")]
    pub amount: Decimal,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Objective {
    /// 目标年化收益 %
    pub target_return: Option<Decimal>,
    /// 期限（到期日）
    pub term_end: Option<NaiveDate>,
    /// 可承受回撤 %
    pub max_drawdown: Option<Decimal>,
    /// 用钱计划；None 表示没填，空列表表示明确「无」
    pub cash_needs: Option<Vec<CashNeed>>,
    /// 分红偏好：现金、再投资
    pub dividend_pref: Option<String>,
}

impl Objective {
    pub fn missing(&self) -> Vec<&'static str> {
        let mut m = vec![];
        if self.target_return.is_none() {
            m.push("目标收益");
        }
        if self.term_end.is_none() {
            m.push("期限");
        }
        if self.max_drawdown.is_none_or(|d| d <= Decimal::ZERO) {
            m.push("可承受回撤");
        }
        if self.cash_needs.is_none() {
            m.push("用钱计划");
        }
        if self.dividend_pref.as_deref().is_none_or(|s| s.trim().is_empty()) {
            m.push("分红偏好");
        }
        m
    }
}

/// 签约必需的适当性证据（回访在签约后补）
pub const REQUIRED_EVIDENCE: [&str; 5] = ["风险测评", "资产证明", "合同", "双录", "冷静期确认"];
pub const ALL_EVIDENCE: [&str; 6] = ["风险测评", "资产证明", "合同", "双录", "冷静期确认", "回访"];

#[derive(Debug, Clone)]
pub struct EvidenceIn {
    pub kind: String,
    pub date: NaiveDate,
    pub expires_on: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SignItem {
    pub item: &'static str,
    pub ok: bool,
    pub text: String,
}

/// 等级字符串（C3 / R4）取数字
pub fn level_num(s: &str) -> Option<u8> {
    s.trim().get(1..).and_then(|n| n.parse().ok()).filter(|n| (1..=5).contains(n))
}

pub fn sign_check(objective: Option<&Objective>, evidence: &[EvidenceIn], client_level: &str, product_level: &str, has_mandate: bool, today: NaiveDate) -> Vec<SignItem> {
    let mut out = vec![];
    match objective {
        None => out.push(SignItem { item: "目标", ok: false, text: "还没有填写目标".into() }),
        Some(o) => {
            let m = o.missing();
            out.push(SignItem { item: "目标", ok: m.is_empty(), text: if m.is_empty() { "五项齐全".into() } else { format!("缺：{}", m.join("、")) } });
        }
    }
    let latest = |k: &str| evidence.iter().filter(|e| e.kind == k).max_by_key(|e| e.date);
    let mut miss = vec![];
    for k in REQUIRED_EVIDENCE {
        match latest(k) {
            None => miss.push(format!("缺{k}")),
            Some(e) if e.expires_on.is_some_and(|d| d < today) => miss.push(format!("{k}已于 {} 过期", e.expires_on.unwrap())),
            Some(e) if k == "风险测评" && e.expires_on.is_none() => miss.push("风险测评没有到期日".into()),
            _ => {}
        }
    }
    out.push(SignItem { item: "适当性证据", ok: miss.is_empty(), text: if miss.is_empty() { "齐全且有效".into() } else { miss.join("；") } });
    let lv = match (level_num(client_level), level_num(product_level)) {
        (Some(c), Some(p)) if c >= p => SignItem { item: "风险等级", ok: true, text: format!("客户 {client_level} ≥ 产品 {product_level}") },
        (Some(_), Some(_)) => SignItem { item: "风险等级", ok: false, text: format!("客户 {client_level} 低于产品 {product_level}，不匹配") },
        _ => SignItem { item: "风险等级", ok: false, text: "客户或产品没有风险等级".into() },
    };
    out.push(lv);
    out.push(SignItem { item: "Mandate", ok: has_mandate, text: if has_mandate { "已有生效的 Mandate".into() } else { "产品还没有生效的 Mandate".into() } });
    out
}

// ---------- 回撤、现金缺口 ----------

/// 回撤 %（估算）：1 − 当前 ÷ 最高
pub fn drawdown_pct(nav: Decimal, peak: Decimal) -> Decimal {
    if peak <= Decimal::ZERO || nav >= peak {
        Decimal::ZERO
    } else {
        ((Decimal::ONE - nav / peak) * Decimal::from(100)).round_dp(2)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CashGap {
    /// 未来窗口内的用钱合计
    pub need: Decimal,
    pub cash: Decimal,
    pub gap: Decimal,
    pub earliest: NaiveDate,
    pub days: i64,
}

/// 未来 window_days 天内（含今天）的用钱计划合计大于现金时给出缺口
pub fn cash_gap(needs: &[CashNeed], cash: Decimal, today: NaiveDate, window_days: i64) -> Option<CashGap> {
    let due: Vec<&CashNeed> = needs.iter().filter(|n| n.date >= today && (n.date - today).num_days() <= window_days).collect();
    let need: Decimal = due.iter().map(|n| n.amount).sum();
    let earliest = due.iter().map(|n| n.date).min()?;
    (need > cash).then(|| CashGap { need: round_amount(need), cash: round_amount(cash), gap: round_amount(need - cash), earliest, days: (earliest - today).num_days() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    fn pos(code: &str, qty: i64, price: Decimal, ind: &str) -> Pos {
        Pos { code: code.into(), qty, can_use: qty, price, industry: Some(ind.into()), is_st: Some(false) }
    }
    fn rule(id: &str, kind: RuleKind, level: Level, plan: Plan) -> Rule {
        Rule { id: id.into(), kind, level, source: "合同 12.3".into(), plan, plan_note: String::new() }
    }
    // 资产 1,000,000：现金 700,000；A 银行 120,000（12%）；B 银行 100,000（10%）；C 家电 80,000（8%）
    fn book() -> Book {
        Book { cash: dec!(700000), positions: vec![pos("A", 12000, dec!(10), "银行"), pos("B", 10000, dec!(10), "银行"), pos("C", 8000, dec!(10), "家电")], units: Some(dec!(1000000)) }
    }

    #[test]
    fn parses_rules_from_json() {
        let j = r#"[{"id":"r1","type":"single_max","limit":"10","level":"禁止","plan":{"kind":"trim"}},
                    {"id":"r2","type":"nav_warn","line":0.9,"level":"禁止","plan":{"kind":"equity_to","pct":"60"},"plan_note":"按流动性卖"},
                    {"id":"r3","type":"forbid_st","level":"禁止"}]"#;
        let rules: Vec<Rule> = serde_json::from_str(j).unwrap();
        assert_eq!(rules[0].kind, RuleKind::SingleMax { limit: dec!(10) });
        assert_eq!(rules[1].plan, Plan::EquityTo { pct: dec!(60) });
        assert_eq!(rules[2].plan, Plan::None);
        assert!(validate(&rules).is_ok());
        let back = serde_json::to_string(&rules[0]).unwrap();
        assert!(back.contains(r#""type":"single_max""#));
    }

    #[test]
    fn single_limit_breach_and_trim_suggestion() {
        let r = [rule("r1", RuleKind::SingleMax { limit: dec!(10) }, Level::Forbid, Plan::Trim)];
        let f = evaluate(&r, &book());
        let a = f.iter().find(|x| x.subject == "A").unwrap();
        assert!(a.breached);
        assert_eq!(a.value, dec!(12));
        assert_eq!(a.utilization, Some(dec!(120)));
        // 卖到 9.5%：目标市值 95,000，超出 25,000 → 2,500 股
        assert_eq!(a.suggestion, vec![Sell { code: "A".into(), qty: 2500, amount: dec!(25000), short: false }]);
        let b = f.iter().find(|x| x.subject == "B").unwrap();
        assert!(!b.breached && b.near, "10% 恰好到上限，不算越界但接近");
        let c = f.iter().find(|x| x.subject == "C").unwrap();
        assert!(!c.breached && !c.near);
    }

    #[test]
    fn industry_and_equity() {
        let r = [
            rule("r1", RuleKind::IndustryMax { limit: dec!(20), industry: None }, Level::Confirm, Plan::Trim),
            rule("r2", RuleKind::EquityMax { limit: dec!(25) }, Level::Hint, Plan::None),
        ];
        let f = evaluate(&r, &book());
        let bank = f.iter().find(|x| x.subject == "银行").unwrap();
        assert!(bank.breached && bank.value == dec!(22));
        // 银行 220,000 → 目标 190,000，按比例卖 30/220
        let total: i64 = bank.suggestion.iter().map(|s| s.qty).sum();
        assert_eq!(total, 1700 + 1400);
        let eq = f.iter().find(|x| x.subject == "权益").unwrap();
        assert!(eq.breached && eq.level == Level::Hint && eq.suggestion.is_empty());
    }

    #[test]
    fn forbid_st_and_unknown_data() {
        let mut b = book();
        b.positions[2].is_st = Some(true);
        b.positions[1].is_st = None; // 还没有资料：不判违规
        let r = [rule("r1", RuleKind::ForbidSt, Level::Forbid, Plan::SellAll)];
        let f = evaluate(&r, &b);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].subject, "C");
        assert_eq!(f[0].suggestion[0].qty, 8000);
    }

    #[test]
    fn nav_lines_and_plan() {
        let mut b = book();
        b.units = Some(dec!(1100000)); // 净值 0.9091
        let r = [rule("w", RuleKind::NavWarn { line: dec!(0.92) }, Level::Forbid, Plan::EquityTo { pct: dec!(15) }), rule("s", RuleKind::NavStop { line: dec!(0.85) }, Level::Forbid, Plan::SellAll)];
        let f = evaluate(&r, &b);
        let w = f.iter().find(|x| x.rule_id == "w").unwrap();
        assert!(w.breached && w.value == dec!(0.9091));
        // 权益 300,000 → 150,000：每只卖一半
        assert_eq!(w.suggestion.iter().map(|s| s.qty).collect::<Vec<_>>(), vec![6000, 5000, 4000]);
        assert!(!f.iter().find(|x| x.rule_id == "s").unwrap().breached);
        b.units = None;
        assert!(evaluate(&r, &b).is_empty(), "没有份额不检查净值线");
    }

    #[test]
    fn suggestion_respects_can_use() {
        let mut b = book();
        b.positions[0].can_use = 1000;
        let r = [rule("r1", RuleKind::SingleMax { limit: dec!(10) }, Level::Forbid, Plan::Trim)];
        let a = evaluate(&r, &b).into_iter().find(|x| x.subject == "A").unwrap();
        assert_eq!(a.suggestion[0].qty, 1000);
        assert!(a.suggestion[0].short);
    }

    #[test]
    fn pre_trade_checks() {
        let r = [
            rule("single", RuleKind::SingleMax { limit: dec!(10) }, Level::Forbid, Plan::Trim),
            rule("ind", RuleKind::IndustryMax { limit: dec!(30), industry: None }, Level::Confirm, Plan::Trim),
            rule("st", RuleKind::ForbidSt, Level::Forbid, Plan::SellAll),
        ];
        let buy = |code: &str, qty, ind: Option<&str>, st| Trade { code: code.into(), side: TradeSide::Buy, qty, price: dec!(10), industry: ind.map(String::from), is_st: st };
        // C 家电 8% → 买 1,000 股到 9%：通过
        let res = pre_trade(&r, &book(), &buy("C", 1000, Some("家电"), Some(false))).unwrap();
        assert!(res.iter().all(|i| i.result == CheckResult::Pass), "{res:?}");
        // C 买 3,000 股到 11%：单票禁止
        let res = pre_trade(&r, &book(), &buy("C", 3000, Some("家电"), Some(false))).unwrap();
        assert_eq!(res.iter().find(|i| i.rule_id == "single").unwrap().result, CheckResult::Forbid);
        // B 银行再买 9,000 股：银行到 31%，需放行
        let res = pre_trade(&r, &book(), &buy("B", 9000, Some("银行"), Some(false))).unwrap();
        assert_eq!(res.iter().find(|i| i.rule_id == "ind").unwrap().result, CheckResult::NeedRelease);
        // 新证券缺资料
        let res = pre_trade(&r, &book(), &buy("D", 100, None, None)).unwrap();
        assert_eq!(res.iter().find(|i| i.rule_id == "ind").unwrap().result, CheckResult::Unknown);
        assert_eq!(res.iter().find(|i| i.rule_id == "st").unwrap().result, CheckResult::Unknown);
        // 买入 ST：禁止
        let res = pre_trade(&r, &book(), &buy("E", 100, Some("传媒"), Some(true))).unwrap();
        assert_eq!(res.iter().find(|i| i.rule_id == "st").unwrap().result, CheckResult::Forbid);
        // 现金不足、整手、卖出超可用
        assert!(pre_trade(&r, &book(), &buy("C", 80000, Some("家电"), Some(false))).is_err());
        assert!(pre_trade(&r, &book(), &buy("C", 150, Some("家电"), Some(false))).is_err());
        let sell = Trade { code: "A".into(), side: TradeSide::Sell, qty: 20000, price: dec!(10), industry: None, is_st: None };
        assert!(pre_trade(&r, &book(), &sell).is_err());
    }

    #[test]
    fn signing_gate() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let full = Objective { target_return: Some(dec!(6)), term_end: Some(d(12, 31)), max_drawdown: Some(dec!(10)), cash_needs: Some(vec![]), dividend_pref: Some("现金".into()) };
        let ev: Vec<EvidenceIn> = REQUIRED_EVIDENCE.iter().map(|k| EvidenceIn { kind: k.to_string(), date: d(11, 1), expires_on: (*k == "风险测评").then(|| d(12, 31)) }).collect();
        let ok = sign_check(Some(&full), &ev, "C4", "R3", true, today);
        assert!(ok.iter().all(|i| i.ok), "{ok:?}");
        let mut part = full.clone();
        part.cash_needs = None;
        let r = sign_check(Some(&part), &ev, "C4", "R3", true, today);
        assert!(r[0].text.contains("用钱计划"));
        assert!(!sign_check(Some(&full), &ev, "C2", "R3", true, today)[2].ok);
        assert!(!sign_check(Some(&full), &ev[1..], "C4", "R3", true, today)[1].ok);
        let mut expired = ev.clone();
        expired[0].expires_on = Some(d(11, 29));
        assert!(sign_check(Some(&full), &expired, "C4", "R3", true, today)[1].text.contains("过期"));
        assert!(!sign_check(Some(&full), &ev, "C4", "R3", false, today)[3].ok);
    }

    #[test]
    fn drawdown_and_cash_gap() {
        assert_eq!(drawdown_pct(dec!(0.92), dec!(1.15)), dec!(20.00));
        assert_eq!(drawdown_pct(dec!(1.2), dec!(1.15)), dec!(0));
        let today = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let n = |days, amount| CashNeed { date: today + chrono::Duration::days(days), amount, note: String::new() };
        let needs = vec![n(3, dec!(500000)), n(20, dec!(300000)), n(40, dec!(900000)), n(-1, dec!(100))];
        let g = cash_gap(&needs, dec!(700000), today, 30).unwrap();
        assert_eq!((g.need, g.gap, g.days), (dec!(800000), dec!(100000), 3));
        assert!(cash_gap(&needs, dec!(900000), today, 30).is_none());
    }
}
