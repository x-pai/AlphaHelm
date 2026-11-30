//! 约定：客户、适当性证据、持有人、目标、Mandate 的内存缓存，以及按当前持仓计算风控结果。
//! 监控（每秒）和接口（委托页、事前检查）用同一套计算，保证页面上看到的和预警一致。

use crate::state::{AppState, Live};
use alphahelm_core::risk::{self, Book, EvidenceIn, Finding, Objective, Pos, Rule};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize)]
pub struct ClientLive {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub kind: String,
    pub risk_level: Option<String>,
    pub status: String,
    pub note: String,
    /// 每类证据的最新一条
    pub evidence: Vec<EvidenceLive>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EvidenceLive {
    pub kind: String,
    pub date: NaiveDate,
    pub expires_on: Option<NaiveDate>,
    pub ref_: String,
}

impl ClientLive {
    pub fn evidence_in(&self) -> Vec<EvidenceIn> {
        self.evidence.iter().map(|e| EvidenceIn { kind: e.kind.clone(), date: e.date, expires_on: e.expires_on }).collect()
    }
    pub fn latest(&self, kind: &str) -> Option<&EvidenceLive> {
        self.evidence.iter().find(|e| e.kind == kind)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HolderLive {
    pub client_id: i64,
    pub signed_on: NaiveDate,
    pub status: String,
    /// 签约操作的时间：此后再改目标才算「约定变更」
    pub signed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ObjectiveLive {
    pub id: i64,
    pub content: Objective,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MandateLive {
    pub id: i64,
    pub version: i32,
    pub effective_on: NaiveDate,
    pub clause: String,
    pub rules: Vec<Rule>,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

/// 证券资料：名称、行业以扶摇为准（行业规则用同花顺行业）；ST、股本、涨跌停、停牌以通达信为准
#[derive(Debug, Clone, Default, Serialize)]
pub struct SecInfo {
    pub name: Option<String>,
    pub industry: Option<String>,
    /// None 表示还没有资料
    pub is_st: Option<bool>,
    pub total_shares: Option<i64>,
    pub min_price: Option<Decimal>,
    pub zt_price: Option<Decimal>,
    pub dt_price: Option<Decimal>,
    pub suspended: Option<bool>,
    pub hq_date: Option<NaiveDate>,
}

impl SecInfo {
    pub fn apply_tdx(&mut self, x: &alphahelm_core::tdx::SecInfo) {
        if self.name.is_none() {
            self.name = x.name.clone();
        }
        if x.is_st.is_some() {
            self.is_st = x.is_st;
        }
        self.total_shares = x.total_shares.or(self.total_shares);
        self.min_price = x.min_price.or(self.min_price);
        self.zt_price = x.zt_price;
        self.dt_price = x.dt_price;
        self.suspended = x.suspended;
        self.hq_date = x.hq_date.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y%m%d").ok());
    }
    /// 涨跌停价只在当天有效
    pub fn limits_today(&self, today: NaiveDate) -> Option<(Decimal, Decimal)> {
        (self.hq_date == Some(today)).then_some(())?;
        Some((self.zt_price?, self.dt_price?))
    }
}

#[derive(Debug, Default)]
pub struct Contracts {
    pub clients: HashMap<i64, ClientLive>,
    /// 产品 → 持有人
    pub holders: HashMap<i64, Vec<HolderLive>>,
    /// （产品，客户）→ 最新目标
    pub objectives: HashMap<(i64, i64), ObjectiveLive>,
    /// 产品 → 当前生效的 Mandate
    pub mandates: HashMap<i64, MandateLive>,
    /// 产品 → 历史最高单位净值（日终快照）
    pub peak_nav: HashMap<i64, Decimal>,
    /// 产品 → 最近一份日终快照的持仓数量（用于判断越界是被动上涨还是买入）
    pub eod_qty: HashMap<i64, HashMap<String, i64>>,
    /// 产品 → 今天之前最近一份日终快照的持仓数量（判断今天的持仓变化是否都有系统决策）
    pub prev_eod_qty: HashMap<i64, HashMap<String, i64>>,
    pub securities: HashMap<String, SecInfo>,
    /// 产品 → 最新托管估值（估值日、单位净值、份额）：份额以托管为准
    pub custody: HashMap<i64, (NaiveDate, Decimal, Decimal)>,
    /// 模型组合：代码 → 当前版本
    pub models: HashMap<String, ModelLive>,
    /// 产品 → 组合方式
    pub follow: HashMap<i64, Follow>,
    /// 产品 → 最近连续偏离超过 3 个点的交易日数（日终记录）
    pub drift_days: HashMap<i64, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelLive {
    pub code: String,
    pub name: String,
    pub version: i32,
    pub weights: std::collections::BTreeMap<String, Decimal>,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Follow {
    pub model: Option<String>,
    pub locked: Vec<String>,
    pub excluded: Vec<String>,
}

/// 偏离模型（个点）：Σ|实际权重 − 模型权重| ÷ 2，锁定的证券不计
pub fn drift(book: &Book, model: &ModelLive, f: &Follow) -> Decimal {
    let asset = book.asset();
    if asset <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let mut codes: std::collections::BTreeSet<&String> = model.weights.keys().collect();
    codes.extend(book.positions.iter().map(|p| &p.code));
    let mut sum = Decimal::ZERO;
    for c in codes {
        if f.locked.contains(c) {
            continue;
        }
        let actual = book.positions.iter().find(|p| &p.code == c).map_or(Decimal::ZERO, |p| p.mv() / asset * Decimal::from(100));
        let target = if f.excluded.contains(c) { Decimal::ZERO } else { model.weights.get(c).copied().unwrap_or_default() };
        sum += (actual - target).abs();
    }
    (sum / Decimal::from(2)).round_dp(2)
}

pub fn today() -> NaiveDate {
    crate::ingest::biz_date()
}

impl Contracts {
    pub fn client_by_code(&self, code: &str) -> Option<&ClientLive> {
        self.clients.values().find(|c| c.code == code)
    }
}

/// 从库里重新加载全部约定数据（数据量小：客户、产品都是几十个量级）
pub async fn reload(st: &AppState) -> anyhow::Result<()> {
    let db = &st.db;
    let clients: Vec<(i64, String, String, String, Option<String>, String, String)> =
        sqlx::query_as("SELECT id, code, name, kind, risk_level, status, note FROM client ORDER BY code").fetch_all(db).await?;
    let ev: Vec<(i64, String, NaiveDate, Option<NaiveDate>, String)> =
        sqlx::query_as("SELECT DISTINCT ON (client_id, kind) client_id, kind, date, expires_on, ref FROM evidence ORDER BY client_id, kind, date DESC, id DESC").fetch_all(db).await?;
    let holders: Vec<(i64, i64, NaiveDate, String, DateTime<Utc>)> = sqlx::query_as("SELECT product_id, client_id, signed_on, status, created_at FROM holding ORDER BY signed_on").fetch_all(db).await?;
    let objs: Vec<(i64, i64, i64, serde_json::Value, DateTime<Utc>)> =
        sqlx::query_as("SELECT DISTINCT ON (product_id, client_id) id, product_id, client_id, content, created_at FROM objective ORDER BY product_id, client_id, id DESC").fetch_all(db).await?;
    let mands: Vec<(i64, i64, i32, NaiveDate, String, serde_json::Value, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT DISTINCT ON (product_id) id, product_id, version, effective_on, clause, rules, note, created_at FROM mandate WHERE effective_on <= $1 ORDER BY product_id, version DESC",
    )
    .bind(today())
    .fetch_all(db)
    .await?;
    let eod: Vec<(i64, serde_json::Value, NaiveDate)> = sqlx::query_as("SELECT product_id, content, biz_date FROM snapshot WHERE kind = 'eod' ORDER BY biz_date").fetch_all(db).await?;
    #[allow(clippy::type_complexity)]
    let secs: Vec<(String, Option<String>, Option<String>, Option<bool>, Option<String>, Option<bool>, Option<i64>, Option<Decimal>, Option<Decimal>, Option<Decimal>, Option<bool>, Option<NaiveDate>)> =
        sqlx::query_as("SELECT code, name, industry, is_st, tdx_name, tdx_is_st, total_shares, min_price, zt_price, dt_price, suspended, hq_date FROM security").fetch_all(db).await?;

    let mut c = Contracts::default();
    for (id, code, name, kind, risk_level, status, note) in clients {
        c.clients.insert(id, ClientLive { id, code, name, kind, risk_level, status, note, evidence: vec![] });
    }
    for (cid, kind, date, expires_on, r) in ev {
        if let Some(cl) = c.clients.get_mut(&cid) {
            cl.evidence.push(EvidenceLive { kind, date, expires_on, ref_: r });
        }
    }
    for (pid, cid, signed_on, status, signed_at) in holders {
        c.holders.entry(pid).or_default().push(HolderLive { client_id: cid, signed_on, status, signed_at });
    }
    for (id, pid, cid, content, created_at) in objs {
        if let Ok(o) = serde_json::from_value::<Objective>(content) {
            c.objectives.insert((pid, cid), ObjectiveLive { id, content: o, created_at });
        }
    }
    for (id, pid, version, effective_on, clause, rules, note, created_at) in mands {
        match serde_json::from_value::<Vec<Rule>>(rules) {
            Ok(rules) => {
                c.mandates.insert(pid, MandateLive { id, version, effective_on, clause, rules, note, created_at });
            }
            Err(e) => tracing::error!("产品 {pid} 的 Mandate v{version} 无法解析：{e}"),
        }
    }
    let units: HashMap<i64, Decimal> = st.live.read().await.products.values().filter_map(|p| p.units.filter(|u| *u > Decimal::ZERO).map(|u| (p.id, u))).collect();
    for (pid, content, day) in eod {
        if let (Some(u), Some(a)) = (units.get(&pid), alphahelm_core::money::parse_decimal(&content["asset"]["Asset"])) {
            let nav = (a / u).round_dp(4);
            let e = c.peak_nav.entry(pid).or_insert(nav);
            *e = (*e).max(nav);
        }
        let q: HashMap<String, i64> = serde_json::from_value::<Vec<alphahelm_core::tdx::Position>>(content["positions"].clone())
            .map(|ps| ps.into_iter().map(|p| (p.code, p.total_vol)).collect())
            .unwrap_or_default();
        if day < today() {
            c.prev_eod_qty.insert(pid, q.clone());
        }
        c.eod_qty.insert(pid, q);
    }
    for (code, name, industry, is_st, tdx_name, tdx_is_st, total_shares, min_price, zt_price, dt_price, suspended, hq_date) in secs {
        // ST：通达信的标志优先；没有时按扶摇名称判断
        let st_flag = tdx_is_st.or(if name.is_some() { is_st.or(Some(false)) } else { None });
        c.securities.insert(code, SecInfo { name: name.or(tdx_name), industry, is_st: st_flag, total_shares, min_price, zt_price, dt_price, suspended, hq_date });
    }
    let vals: Vec<(i64, NaiveDate, Decimal, Decimal)> = sqlx::query_as("SELECT DISTINCT ON (product_id) product_id, val_date, nav, units FROM valuation WHERE source = '托管' ORDER BY product_id, val_date DESC, id DESC").fetch_all(db).await?;
    for (pid, d, nav, units) in vals {
        c.custody.insert(pid, (d, nav, units));
    }
    let peaks: Vec<(i64, Decimal)> = sqlx::query_as("SELECT product_id, max(nav) FROM valuation GROUP BY 1").fetch_all(db).await?;
    for (pid, nav) in peaks {
        let e = c.peak_nav.entry(pid).or_insert(nav);
        *e = (*e).max(nav);
    }
    let models: Vec<(String, String, i32, serde_json::Value, String, DateTime<Utc>)> =
        sqlx::query_as("SELECT DISTINCT ON (code) code, name, version, weights, note, created_at FROM model ORDER BY code, version DESC").fetch_all(db).await?;
    for (code, name, version, weights, note, created_at) in models {
        let weights = weights.as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), alphahelm_core::money::parse_decimal(v)?))).collect()).unwrap_or_default();
        c.models.insert(code.clone(), ModelLive { code, name, version, weights, note, created_at });
    }
    let follows: Vec<(i64, Option<String>, Vec<String>, Vec<String>)> = sqlx::query_as("SELECT product_id, model_code, locked, excluded FROM product_model").fetch_all(db).await?;
    for (pid, model, locked, excluded) in follows {
        c.follow.insert(pid, Follow { model, locked, excluded });
    }
    let logs: Vec<(i64, Decimal)> = sqlx::query_as("SELECT product_id, drift FROM drift_log WHERE biz_date > $1 ORDER BY product_id, biz_date DESC").bind(today() - chrono::Duration::days(20)).fetch_all(db).await?;
    for (pid, d) in logs {
        let e = c.drift_days.entry(pid).or_insert(0);
        // 从最近一天往前数连续超过 3 个点的天数（遇到不超过的就停：用负数标记已停）
        if *e != usize::MAX {
            if d > Decimal::from(3) {
                *e += 1;
            } else {
                c.drift_days.insert(pid, usize::MAX);
            }
        }
    }
    for v in c.drift_days.values_mut() {
        if *v == usize::MAX {
            *v = 0;
        }
    }
    *st.contracts.write().await = c;
    Ok(())
}

/// 用实时持仓和行情构建风控计算的输入；没有上报数据时返回 None
pub fn book_of(live: &Live, c: &Contracts, pid: i64) -> Option<Book> {
    let p = live.products.get(&pid)?;
    let acc = live.accounts.get(&pid)?;
    let asset = acc.asset.as_ref()?;
    let positions = acc
        .positions
        .iter()
        .filter(|x| x.total_vol > 0)
        .map(|x| {
            let price = live.quotes.get(&x.code).map(|q| q.price).filter(|v| *v > Decimal::ZERO).unwrap_or(x.cost);
            let s = c.securities.get(&x.code);
            Pos { code: x.code.clone(), qty: x.total_vol, can_use: x.can_use_vol, price, industry: s.and_then(|s| s.industry.clone()), is_st: s.and_then(|s| s.is_st) }
        })
        .collect();
    // 份额：最新托管估值表的实收资本优先，其次产品资料里人工维护的份额
    let units = c.custody.get(&pid).map(|x| x.2).or(p.units);
    Some(Book { cash: asset.cash, positions, units })
}

/// 一份委托的「守得怎么样」：当前 Mandate 的计算结果和派生指标
#[derive(Debug, Clone, Serialize)]
pub struct Keep {
    pub mandate_version: Option<i32>,
    pub findings: Vec<Finding>,
    pub nav: Option<Decimal>,
    pub peak_nav: Option<Decimal>,
    pub drawdown: Option<Decimal>,
    /// 持有人里最严的可承受回撤
    pub max_drawdown: Option<Decimal>,
    pub cash_gap: Option<risk::CashGap>,
    /// 首页一句话
    pub level: &'static str,
    pub text: String,
}

pub fn keep_of(live: &Live, c: &Contracts, pid: i64) -> Keep {
    let mandate = c.mandates.get(&pid);
    let book = book_of(live, c, pid);
    let findings = match (mandate, &book) {
        (Some(m), Some(b)) => risk::evaluate(&m.rules, b),
        _ => vec![],
    };
    let nav = book.as_ref().and_then(|b| b.nav());
    let peak = match (c.peak_nav.get(&pid).copied(), nav) {
        (Some(p), Some(n)) => Some(p.max(n)),
        (p, n) => p.or(n),
    };
    let drawdown = match (nav, peak) {
        (Some(n), Some(p)) => Some(risk::drawdown_pct(n, p)),
        _ => None,
    };
    let holders: Vec<&HolderLive> = c.holders.get(&pid).map(|v| v.iter().filter(|h| h.status == "存续").collect()).unwrap_or_default();
    let objectives: Vec<&Objective> = holders.iter().filter_map(|h| c.objectives.get(&(pid, h.client_id)).map(|o| &o.content)).collect();
    let max_drawdown = objectives.iter().filter_map(|o| o.max_drawdown).min();
    let needs: Vec<risk::CashNeed> = objectives.iter().flat_map(|o| o.cash_needs.clone().unwrap_or_default()).collect();
    let cash_gap = book.as_ref().and_then(|b| risk::cash_gap(&needs, b.cash, today(), 30));

    // 一句话：越界 > 净值线 > 回撤 > 缺口 > 最高利用率
    let worst = findings.iter().filter(|f| f.breached).max_by_key(|f| (f.level, f.utilization.unwrap_or_default()));
    let (level, text) = if mandate.is_none() {
        ("需处理", "没有生效的 Mandate".to_string())
    } else if book.is_none() {
        ("正常", "等待上报".to_string())
    } else if let Some(f) = worst {
        (if f.level == risk::Level::Forbid || f.rule.starts_with("净值") || f.rule.starts_with("禁投") { "紧急" } else if f.level == risk::Level::Confirm { "需处理" } else { "关注" }, f.text.clone())
    } else if let Some((d, m)) = drawdown.zip(max_drawdown).filter(|(d, m)| *d >= *m * Decimal::new(8, 1)) {
        ("需处理", format!("回撤 {d}% / 可承受 {m}%"))
    } else if let Some(g) = &cash_gap {
        (if g.days <= 5 { "紧急" } else { "需处理" }, format!("{} 天后用钱，缺 {} 元", g.days, yuan(g.gap)))
    } else {
        let top = findings.iter().filter_map(|f| f.utilization.map(|u| (u, f))).max_by_key(|(u, _)| *u);
        match top {
            Some((_, f)) if f.near => ("关注", format!("接近上限：{}", f.text)),
            Some((u, _)) => ("正常", format!("最高利用率 {u}%")),
            None => ("正常", "正常".to_string()),
        }
    };
    Keep { mandate_version: mandate.map(|m| m.version), findings, nav, peak_nav: peak, drawdown, max_drawdown, cash_gap, level, text }
}

// ---------- 预警（第 2 阶段规则） ----------

use crate::monitor::Desired;
use serde_json::json;
use std::collections::HashSet;

/// 千分位：12345678.9 → 12,345,678.90（金额）；股数用 thousands(qty)
pub fn yuan(v: Decimal) -> String {
    let s = format!("{:.2}", alphahelm_core::money::round_amount(v));
    let (neg, s) = s.strip_prefix('-').map_or((false, s.as_str()), |x| (true, x));
    let (int, frac) = s.split_once('.').unwrap_or((s, "00"));
    format!("{}{}.{frac}", if neg { "-" } else { "" }, thousands_str(int))
}

pub fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    format!("{}{}", if n < 0 { "-" } else { "" }, thousands_str(&s))
}

fn thousands_str(int: &str) -> String {
    let b = int.as_bytes();
    let mut out = String::new();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c as char);
    }
    out
}

fn diag(what: impl Into<String>, cause: impl Into<String>, steps: &[String], rule: &str) -> serde_json::Value {
    json!({ "what": what.into(), "cause": cause.into(), "steps": steps, "rule": rule })
}

fn steps_of(f: &Finding) -> Vec<String> {
    let mut s: Vec<String> = f
        .suggestion
        .iter()
        .map(|x| format!("建议卖出 {} {} 股（约 {} 元）{}", x.code, thousands(x.qty), yuan(x.amount), if x.short { "，可用数量不足，余下 T+1 再卖" } else { "" }))
        .collect();
    if !f.plan_note.is_empty() {
        s.push(format!("预案：{}", f.plan_note));
    }
    if s.is_empty() {
        s.push("按 Mandate 处置；处理后系统自动核验".into());
    }
    s
}

/// 按约定数据和实时持仓算出「应该存在的」风控、适当性、现金、约定类预警。
/// 返回值第二项：没有上报数据的产品代码，它们已有的风控、现金预警保持原状（不因数据缺失而关闭）。
pub fn desired(live: &Live, c: &Contracts, today: NaiveDate) -> (Vec<Desired>, HashSet<String>) {
    let mut out = vec![];
    let mut frozen = HashSet::new();
    for p in live.products.values().filter(|p| p.status == "存续") {
        let pid = p.id;
        let who = format!("{} {}", p.code, p.name);
        let Some(m) = c.mandates.get(&pid) else {
            out.push(Desired {
                rule: "mandate.missing",
                object_kind: "product",
                object_ref: p.code.clone(),
                subject: String::new(),
                level: "需处理",
                category: "约定",
                title: format!("{who} 没有生效的 Mandate"),
                detail: json!({"trigger": "存续产品没有生效的 Mandate，无法做风控检查", "diag": diag("这只产品还没有录入 Mandate，或新版本尚未生效。", "盘中风控和事前检查都依赖 Mandate。", &["在委托页按合同录入 Mandate（规则与处置预案）".into()], "约定 · 缺少 Mandate")}),
                roles: vec!["经理"],
            });
            continue;
        };
        if book_of(live, c, pid).is_none() {
            frozen.insert(p.code.clone());
            continue;
        }
        let k = keep_of(live, c, pid);
        let eod = c.eod_qty.get(&pid);
        for f in k.findings.iter().filter(|f| f.breached || f.near) {
            let (rule, level, roles): (&'static str, &'static str, Vec<&'static str>) = if f.rule.starts_with("净值") {
                (if f.rule == "净值预警线" { "risk.nav_warn" } else { "risk.nav_stop" }, "紧急", vec!["经理", "风控"])
            } else if !f.breached {
                ("risk.near", "关注", vec!["经理"])
            } else if f.rule.starts_with("禁投") {
                ("risk.forbid", if f.level == risk::Level::Forbid { "紧急" } else { "需处理" }, vec!["经理", "风控"])
            } else {
                match f.level {
                    risk::Level::Forbid => ("risk.limit", "紧急", vec!["经理", "风控"]),
                    risk::Level::Confirm => ("risk.limit", "需处理", vec!["经理", "风控"]),
                    risk::Level::Hint => ("risk.limit", "关注", vec!["经理"]),
                }
            };
            // 原因：与最近一份日终快照比，数量没变就是价格变动导致（被动），否则是买入导致
            let cause = match (f.rule, eod) {
                ("单票上限", Some(q)) => {
                    let now_qty = live.accounts.get(&pid).and_then(|a| a.positions.iter().find(|x| x.code == f.subject)).map_or(0, |x| x.total_vol);
                    match q.get(&f.subject) {
                        Some(prev) if *prev == now_qty => "持仓数量与上一交易日相同：价格上涨导致的被动越界".to_string(),
                        Some(prev) => format!("持仓数量由 {prev} 股变为 {now_qty} 股：交易导致"),
                        None => "上一交易日没有这只证券：今日买入导致".to_string(),
                    }
                }
                _ if f.rule.starts_with("净值") => format!("单位净值按 资产 ÷ 份额 估算；历史最高 {}", k.peak_nav.map(|x| x.to_string()).unwrap_or("—".into())),
                _ => String::new(),
            };
            let title = if f.breached { format!("{who} {}", f.text) } else { format!("{who} 接近上限：{}", f.text) };
            out.push(Desired {
                rule,
                object_kind: "product",
                object_ref: p.code.clone(),
                subject: format!("{}:{}", f.rule_id, f.subject),
                level,
                category: "风控",
                title,
                detail: json!({
                    "trigger": format!("Mandate v{} · {}级 · {}", m.version, f.level.label(),
                        if f.suggestion.is_empty() { if f.breached { "没有预案建议，按规则处置".to_string() } else { "尚未越界".to_string() } }
                        else { format!("预案建议卖出 {}", f.suggestion.iter().map(|x| format!("{} {} 股", x.code, thousands(x.qty))).collect::<Vec<_>>().join("、")) }),
                    "value": f.value, "limit": f.limit, "utilization": f.utilization,
                    "mandate_version": m.version, "rule_id": f.rule_id, "rule_level": f.level.label(),
                    "suggestion": f.suggestion,
                    "diag": diag(format!("触发 Mandate v{} 的规则「{}」（{}级）。", m.version, f.rule, f.level.label()), cause, &steps_of(f), &format!("风控 · {}", f.rule)),
                }),
                roles,
            });
        }
        if let (Some(f), Some(b)) = (c.follow.get(&pid), book_of(live, c, pid)) {
            if let Some(model) = f.model.as_ref().and_then(|m| c.models.get(m)) {
                let dv = drift(&b, model, f);
                if dv > Decimal::from(3) {
                    let days = c.drift_days.get(&pid).copied().unwrap_or(0);
                    out.push(Desired {
                        rule: "exec.drift",
                        object_kind: "product",
                        object_ref: p.code.clone(),
                        subject: model.code.clone(),
                        level: if days >= 3 { "需处理" } else { "关注" },
                        category: "执行",
                        title: if days >= 3 { format!("{who} 偏离模型 {} {} 个点，已持续 {days} 个交易日", model.code, dv) } else { format!("{who} 偏离模型 {} {} 个点", model.code, dv) },
                        detail: json!({"trigger": format!("偏离 = Σ|实际 − 模型| ÷ 2 = {dv} 个点（阈值 3）；模型 {} v{}", model.name, model.version), "diag": diag("账户持仓偏离跟随的模型组合。", "常见原因：模型调仓后这份委托没有执行、Mandate 裁剪、价格变动。", &["在委托页「调仓到模型」，预览后确认".into()], "执行 · 偏离目标组合（3 个点；持续 3 个交易日为需处理）")}),
                        roles: vec!["经理"],
                    });
                }
            }
        }
        if let Some((d, mx)) = k.drawdown.zip(k.max_drawdown).filter(|(d, mx)| *d >= *mx * Decimal::new(8, 1)) {
            out.push(Desired {
                rule: "risk.drawdown",
                object_kind: "product",
                object_ref: p.code.clone(),
                subject: String::new(),
                level: "需处理",
                category: "风控",
                title: format!("{who} 回撤 {d}%，接近客户可承受的 {mx}%"),
                detail: json!({"trigger": format!("回撤 {d}%（估算）/ 可承受 {mx}%，达到 80%"), "diag": diag("回撤接近签约时客户可承受的水平。", "回撤 = 1 − 当前单位净值 ÷ 历史最高（估算，托管净值接入后以托管为准）。", &["与客户沟通当前情况和后续安排".into(), "评估是否按预案降低权益仓位".into()], "风控 · 回撤接近客户底线（80%）")}),
                roles: vec!["经理"],
            });
        }
        if let Some(g) = &k.cash_gap {
            out.push(Desired {
                rule: "cash.gap",
                object_kind: "product",
                object_ref: p.code.clone(),
                subject: String::new(),
                level: if g.days <= 5 { "紧急" } else { "需处理" },
                category: "现金",
                title: format!("{who} 现金缺口 {} 元：{} 天后用钱", yuan(g.gap), g.days),
                detail: json!({"trigger": format!("未来 30 天用钱 {} 元，现金 {} 元，缺 {} 元；最早 {}", yuan(g.need), yuan(g.cash), yuan(g.gap), g.earliest), "gap": g, "diag": diag("客户的用钱计划在 30 天内到期，现金不够。", "用钱计划来自签约目标；现金取券商上报的可用资金。", &["安排卖出以备足现金（第 3 阶段可直接生成订单）".into(), "如计划有变，更新客户目标".into()], "现金 · 现金缺口（30 天；5 天内为紧急）")}),
                roles: vec!["经理", "运营"],
            });
        }
        // 签约之后又修改了目标，而 Mandate 没有在那之后出新版本
        if let Some(hs) = c.holders.get(&pid) {
            for h in hs.iter().filter(|h| h.status == "存续") {
                if let Some(o) = c.objectives.get(&(pid, h.client_id)).filter(|o| o.created_at > m.created_at.max(h.signed_at)) {
                    let cl = c.clients.get(&h.client_id).map_or("客户".to_string(), |c| c.name.clone());
                    out.push(Desired {
                        rule: "mandate.stale",
                        object_kind: "product",
                        object_ref: p.code.clone(),
                        subject: h.client_id.to_string(),
                        level: "需处理",
                        category: "约定",
                        title: format!("{who}：{cl} 的目标已修改，Mandate 还是 v{}", m.version),
                        detail: json!({"trigger": format!("目标修改于 {}，Mandate v{} 录入于 {}", o.created_at.format("%Y-%m-%d"), m.version, m.created_at.format("%Y-%m-%d")), "diag": diag("客户目标或限制变了，Mandate 还没有对应的新版本。", "", &["核对目标变化是否影响投资限制，录入 Mandate 新版本（没有影响也录入一版并写明）".into()], "约定 · 约定变更未落实")}),
                        roles: vec!["经理"],
                    });
                }
            }
        }
    }
    // 证券层面：全部产品合计持股（总股本来自通达信）、停牌、涨跌停
    let mut held: std::collections::BTreeMap<String, Vec<(String, i64)>> = Default::default();
    for p in live.products.values().filter(|p| p.status == "存续") {
        if let Some(a) = live.accounts.get(&p.id) {
            for x in a.positions.iter().filter(|x| x.total_vol > 0) {
                held.entry(x.code.clone()).or_default().push((p.code.clone(), x.total_vol));
            }
        }
    }
    for (code, hs) in &held {
        let Some(sec) = c.securities.get(code) else { continue };
        let name = sec.name.clone().unwrap_or_else(|| code.clone());
        let total: i64 = hs.iter().map(|h| h.1).sum();
        let who = hs.iter().map(|(p, q)| format!("{p} {}", thousands(*q))).collect::<Vec<_>>().join("、");
        if let Some(ts) = sec.total_shares.filter(|t| *t > 0) {
            let pct = (Decimal::from(total) * Decimal::from(100) / Decimal::from(ts)).round_dp(3);
            if pct >= Decimal::from(4) {
                let to5 = (Decimal::from(ts) * Decimal::new(5, 2)).trunc() - Decimal::from(total);
                out.push(Desired {
                    rule: "risk.combined",
                    object_kind: "security",
                    object_ref: code.clone(),
                    subject: String::new(),
                    level: if pct >= Decimal::from(5) { "紧急" } else { "需处理" },
                    category: "风控",
                    title: format!("全部产品合计持有 {name} {pct}%（总股本），{}", if pct >= Decimal::from(5) { "已达到 5% 披露线".to_string() } else { format!("距 5% 还差 {} 股", thousands(i64::try_from(to5).unwrap_or(0))) }),
                    detail: json!({"trigger": format!("合计 {} 股 / 总股本 {} 股；持有：{who}", thousands(total), thousands(ts)), "diag": diag("全部产品合计持有一家上市公司的股份接近或达到 5%。", "达到 5% 需要按规定披露并遵守限售等要求；总股本来自通达信。", &["暂停各产品继续买入这只证券".into(), "与合规确认是否需要披露或减持".into()], "风控 · 合计持股（4% 需处理，5% 紧急）")}),
                    roles: vec!["经理", "风控"],
                });
            }
        }
        if sec.suspended == Some(true) {
            out.push(Desired {
                rule: "risk.halt",
                object_kind: "security",
                object_ref: code.clone(),
                subject: String::new(),
                level: "关注",
                category: "风控",
                title: format!("{name} 停牌，{} 只产品持有", hs.len()),
                detail: json!({"trigger": format!("持有：{who}"), "diag": diag("持仓证券停牌，期间无法卖出。", "停牌标志来自通达信。", &["关注复牌时间和公告；涉及的调仓订单顺延".into()], "风控 · 标的异动（停牌）")}),
                roles: vec!["经理"],
            });
        } else if let (Some((zt, dt)), Some(q)) = (sec.limits_today(today), live.quotes.get(code)) {
            let hit = if q.price >= zt { Some("涨停") } else if q.price <= dt { Some("跌停") } else { None };
            if let Some(h) = hit {
                out.push(Desired {
                    rule: "risk.price_limit",
                    object_kind: "security",
                    object_ref: code.clone(),
                    subject: String::new(),
                    level: "关注",
                    category: "风控",
                    title: format!("{name} {h}（{}），{} 只产品持有", q.price, hs.len()),
                    detail: json!({"trigger": format!("现价 {}，涨停价 {zt}，跌停价 {dt}；持有：{who}", q.price), "diag": diag(format!("持仓证券{h}。"), if h == "跌停" { "跌停时卖出可能无法成交。" } else { "涨停时买入可能无法成交。" }, &["涉及这只证券的订单可能部分成交或无法成交，按需顺延或改价".into()], "风控 · 标的异动（涨跌停）")}),
                    roles: vec!["经理"],
                });
            }
        }
    }

    // 适当性：测评到期、回访缺失
    for cl in c.clients.values().filter(|c| c.status == "存续") {
        if let Some(exp) = cl.latest("风险测评").and_then(|e| e.expires_on) {
            let days = (exp - today).num_days();
            if days <= 30 {
                out.push(Desired {
                    rule: "kyc.test_expiring",
                    object_kind: "client",
                    object_ref: cl.code.clone(),
                    subject: String::new(),
                    level: "需处理",
                    category: "约定",
                    title: if days < 0 { format!("{} {} 风险测评已过期 {} 天", cl.code, cl.name, -days) } else { format!("{} {} 风险测评 {days} 天后到期", cl.code, cl.name) },
                    detail: json!({"trigger": format!("风险测评到期日 {exp}"), "diag": diag("风险测评到期后，客户不能再认购或追加。", "", &["联系客户重新测评，录入新的测评记录".into()], "约定 · 测评到期（30 天）")}),
                    roles: vec!["运营"],
                });
            }
        }
    }
    for (pid, hs) in &c.holders {
        let Some(p) = live.products.get(pid) else { continue };
        for h in hs.iter().filter(|h| h.status == "存续" && (today - h.signed_on).num_days() >= 15) {
            let Some(cl) = c.clients.get(&h.client_id) else { continue };
            if cl.latest("回访").is_none_or(|v| v.date < h.signed_on) {
                out.push(Desired {
                    rule: "kyc.visit_missing",
                    object_kind: "client",
                    object_ref: cl.code.clone(),
                    subject: p.code.clone(),
                    level: "需处理",
                    category: "约定",
                    title: format!("{} {} 签约 {} 已 {} 天，还没有回访记录", cl.code, cl.name, p.code, (today - h.signed_on).num_days()),
                    detail: json!({"trigger": format!("签约日 {}", h.signed_on), "diag": diag("签约后应完成回访并留存记录。", "", &["完成回访后录入回访记录".into()], "约定 · 回访缺失（签约 15 天后）")}),
                    roles: vec!["运营"],
                });
            }
        }
    }
    (out, frozen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn number_format() {
        assert_eq!(yuan(dec!(1234567.891)), "1,234,567.89");
        assert_eq!(yuan(dec!(-400000)), "-400,000.00");
        assert_eq!(yuan(dec!(12)), "12.00");
        assert_eq!(thousands(42700), "42,700");
        assert_eq!(thousands(100), "100");
    }
}

/// 日终：记录跟随模型的委托当天的偏离（用于「持续 3 个交易日」）
pub async fn record_drift(st: &AppState) -> anyhow::Result<usize> {
    let rows: Vec<(i64, String, Decimal)> = {
        let live = st.live.read().await;
        let c = st.contracts.read().await;
        c.follow
            .iter()
            .filter_map(|(pid, f)| {
                let m = c.models.get(f.model.as_ref()?)?;
                let b = book_of(&live, &c, *pid)?;
                Some((*pid, m.code.clone(), drift(&b, m, f)))
            })
            .collect()
    };
    for (pid, m, d) in &rows {
        sqlx::query("INSERT INTO drift_log(product_id, biz_date, model_code, drift) VALUES ($1,$2,$3,$4) ON CONFLICT (product_id, biz_date) DO UPDATE SET model_code = $3, drift = $4")
            .bind(pid)
            .bind(today())
            .bind(m)
            .bind(d)
            .execute(&st.db)
            .await?;
    }
    reload(st).await?;
    Ok(rows.len())
}
