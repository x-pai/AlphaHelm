//! 托管估值表解析（纯函数）：输入是表格的行（CSV 或 Excel 读出的单元格文本），
//! 输出估值日、单位净值、累计净值、资产净值、实收资本（份额）、现金和股票持仓行。
//!
//! 各托管行格式不同，但结构相近（见 docs/40-第4阶段实施.md 第 4 节）：
//! - 表头行含「科目代码」「科目名称」「数量」「成本」「市值」（列名可能带「-本币」等后缀）；
//! - 股票投资科目 1102 开头，科目代码末尾是 6 位证券代码（如 11020101600519、1102.01.01.600519 SH）；
//! - 银行存款 1002、结算备付金 1021、存出保证金 1031 的一级科目合计为现金；
//! - 表尾有「单位净值」「累计单位净值」「资产净值」「实收资本」等行。
//! 拿不到单位净值、份额或资产净值时报错，不猜。

use crate::money::parse_decimal;
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Line {
    pub subject: String,
    pub code: Option<String>,
    pub name: String,
    pub qty: Option<Decimal>,
    pub cost: Option<Decimal>,
    pub mv: Option<Decimal>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Parsed {
    pub date: Option<NaiveDate>,
    pub nav: Decimal,
    pub cum_nav: Option<Decimal>,
    pub net_asset: Decimal,
    pub units: Decimal,
    pub cash: Option<Decimal>,
    /// 股票持仓行（有证券代码）
    pub stocks: Vec<Line>,
    pub product_name: Option<String>,
    pub warnings: Vec<String>,
}

fn num(s: &str) -> Option<Decimal> {
    let t = s.trim().replace([',', '，', ' '], "");
    let t = t.trim_end_matches('%');
    if t.is_empty() {
        return None;
    }
    parse_decimal(&serde_json::Value::String(t.to_string()))
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 证券代码：科目 1102 开头，末尾 6 位数字；交易所取文本里的 SH/SZ/BJ，没有就按代码首位推断
pub fn stock_code(subject: &str) -> Option<String> {
    let up = subject.to_uppercase();
    let digits: String = up.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digits.starts_with("1102") || digits.len() < 10 {
        return None;
    }
    let code = &digits[digits.len() - 6..];
    let ex = if up.contains("SH") {
        "SH"
    } else if up.contains("SZ") {
        "SZ"
    } else if up.contains("BJ") {
        "BJ"
    } else {
        match code.as_bytes()[0] {
            b'6' | b'9' | b'5' => "SH",
            b'0' | b'3' | b'1' | b'2' => "SZ",
            b'4' | b'8' => "BJ",
            _ => return None,
        }
    };
    Some(format!("{code}.{ex}"))
}

fn parse_date(s: &str) -> Option<NaiveDate> {
    let t: String = s.chars().map(|c| if "年月/.".contains(c) { '-' } else { c }).filter(|c| *c != '日').collect();
    // 找出第一个 YYYY-MM-DD 或 YYYYMMDD
    let bytes: Vec<char> = t.chars().collect();
    for i in 0..bytes.len() {
        let rest: String = bytes[i..].iter().collect();
        for fmt in ["%Y-%m-%d", "%Y%m%d"] {
            for len in [10usize, 9, 8] {
                if rest.chars().count() >= len {
                    let cand: String = rest.chars().take(len).collect();
                    if let Ok(d) = NaiveDate::parse_from_str(&cand, fmt) {
                        if (2000..2100).contains(&chrono::Datelike::year(&d)) {
                            return Some(d);
                        }
                    }
                }
            }
        }
    }
    None
}

pub fn parse(rows: &[Vec<String>]) -> Result<Parsed, String> {
    // 1. 表头
    let hi = rows.iter().position(|r| r.iter().any(|c| norm(c).contains("科目代码")) && r.iter().any(|c| norm(c).contains("市值"))).ok_or("找不到表头（需要「科目代码」和「市值」两列）")?;
    let head: Vec<String> = rows[hi].iter().map(|c| norm(c)).collect();
    let col = |keys: &[&str], not: &[&str]| head.iter().position(|h| keys.iter().any(|k| h.contains(k)) && !not.iter().any(|n| h.contains(n)));
    let c_code = col(&["科目代码"], &[]).ok_or("缺少「科目代码」列")?;
    let c_name = col(&["科目名称"], &[]).ok_or("缺少「科目名称」列")?;
    let c_qty = col(&["数量"], &[]);
    let c_cost = col(&["成本"], &["单位成本", "占"]);
    let c_mv = col(&["市值"], &["占", "增值"]).ok_or("缺少「市值」列")?;
    let cell = |r: &Vec<String>, i: usize| r.get(i).map(|s| s.trim().to_string()).unwrap_or_default();

    // 2. 表头之前：产品名称、估值日
    let mut date = None;
    let mut product_name = None;
    for r in &rows[..hi] {
        let line = r.join(" ");
        if date.is_none() && (line.contains("日期") || line.contains("估值日")) {
            date = parse_date(&line);
        }
        if product_name.is_none() {
            if let Some(c) = r.iter().find(|c| c.contains("私募") || c.contains("产品") || c.contains("基金")) {
                product_name = Some(c.trim().trim_end_matches("估值表").trim_end_matches("证券投资基金").trim().to_string());
            }
        }
    }
    if date.is_none() {
        date = rows[..hi].iter().find_map(|r| parse_date(&r.join(" ")));
    }

    // 3. 表体：股票行、现金科目；表尾：净值、份额
    let mut stocks = vec![];
    let mut cash = Decimal::ZERO;
    let mut has_cash = false;
    let (mut nav, mut cum_nav, mut net_asset, mut units) = (None, None, None, None);
    let mut warnings = vec![];
    for r in &rows[hi + 1..] {
        let subject = cell(r, c_code);
        let name = cell(r, c_name);
        let label = norm(&format!("{subject}{name}"));
        let value_of_row = || {
            // 表尾的值可能在任一数值列；优先市值列，其次成本列，再其次本行第一个数
            num(&cell(r, c_mv)).or_else(|| c_cost.and_then(|i| num(&cell(r, i)))).or_else(|| r.iter().skip(1).find_map(|c| num(c)))
        };
        if label.contains("累计单位净值") || label.contains("累计净值") {
            cum_nav = cum_nav.or_else(value_of_row);
            continue;
        }
        if label.contains("单位净值") || label == "今日单位净值" {
            nav = nav.or_else(value_of_row);
            continue;
        }
        if label.contains("资产净值") && !label.contains("单位") {
            net_asset = net_asset.or_else(value_of_row);
            continue;
        }
        if label.contains("实收资本") || label.contains("实收基金") || (label.contains("份额") && label.contains("总")) {
            // 实收资本行：份额常在数量列或市值列
            units = units.or_else(|| c_qty.and_then(|i| num(&cell(r, i)))).or_else(value_of_row);
            continue;
        }
        let digits: String = subject.chars().filter(|c| c.is_ascii_digit()).collect();
        if ["1002", "1021", "1031"].contains(&digits.as_str()) {
            if let Some(v) = num(&cell(r, c_mv)).or_else(|| c_cost.and_then(|i| num(&cell(r, i)))) {
                cash += v;
                has_cash = true;
            }
            continue;
        }
        if let Some(code) = stock_code(&subject) {
            let qty = c_qty.and_then(|i| num(&cell(r, i)));
            if qty.is_none() {
                warnings.push(format!("{code} 没有数量"));
            }
            stocks.push(Line { subject, code: Some(code), name, qty, cost: c_cost.and_then(|i| num(&cell(r, i))), mv: num(&cell(r, c_mv)) });
        }
    }
    let nav = nav.ok_or("找不到「单位净值」")?;
    let units = units.ok_or("找不到「实收资本」（份额）")?;
    let net_asset = net_asset.ok_or("找不到「资产净值」")?;
    // 自洽检查：资产净值 ≈ 单位净值 × 份额（单位净值保留 4 位，允许 0.01% 的误差）
    let implied = nav * units;
    if net_asset > Decimal::ZERO && ((implied - net_asset).abs() / net_asset) > Decimal::new(1, 4) {
        warnings.push(format!("单位净值 × 份额 = {} 与资产净值 {net_asset} 不一致，请核对", implied.round_dp(2)));
    }
    if date.is_none() {
        warnings.push("没有识别出估值日期，请手工选择".into());
    }
    Ok(Parsed { date, nav, cum_nav, net_asset, units, cash: has_cash.then_some(cash), stocks, product_name, warnings })
}

/// CSV 文本 → 行（容忍 UTF-8 BOM；GBK 由调用方先转码）
pub fn csv_rows(text: &str) -> Vec<Vec<String>> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(|l| {
            let mut out = vec![];
            let mut cur = String::new();
            let mut q = false;
            let mut chars = l.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '"' if q && chars.peek() == Some(&'"') => {
                        cur.push('"');
                        chars.next();
                    }
                    '"' => q = !q,
                    ',' if !q => out.push(std::mem::take(&mut cur)),
                    _ => cur.push(c),
                }
            }
            out.push(cur);
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    const SAMPLE: &str = include_str!("../../../fixtures/valuation/示例估值表-P01-20261127.csv");

    #[test]
    fn parses_sample_valuation() {
        let p = parse(&csv_rows(SAMPLE)).unwrap();
        assert_eq!(p.date, NaiveDate::from_ymd_opt(2026, 11, 27));
        assert_eq!(p.nav, dec!(1.8326));
        assert_eq!(p.units, dec!(10000000.00));
        assert_eq!(p.net_asset, dec!(18326000.00));
        assert_eq!(p.cash, Some(dec!(3500000.00)));
        let codes: Vec<&str> = p.stocks.iter().filter_map(|l| l.code.as_deref()).collect();
        assert_eq!(codes, vec!["600036.SH", "600900.SH", "601398.SH"]);
        assert_eq!(p.stocks[2].qty, Some(dec!(800000)));
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
    }

    #[test]
    fn stock_code_formats() {
        assert_eq!(stock_code("11020101600519").as_deref(), Some("600519.SH"));
        assert_eq!(stock_code("1102.01.01.600519 SH").as_deref(), Some("600519.SH"));
        assert_eq!(stock_code("11023101000333").as_deref(), Some("000333.SZ"));
        assert_eq!(stock_code("110201").as_deref(), None);
        assert_eq!(stock_code("1002").as_deref(), None);
    }

    #[test]
    fn rejects_without_nav() {
        let rows = csv_rows("科目代码,科目名称,数量,成本,市值\n1002,银行存款,,100,100\n");
        assert!(parse(&rows).unwrap_err().contains("单位净值"));
    }
}
