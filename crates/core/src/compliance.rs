//! 客户报告的合规检查（确定性，不依赖 AI）：禁用词、必含的风险提示、经理手写部分里的数字需人工确认。
//! 以及 AI 输出的数字溯源检查：输出里的每个数字必须出现在提供给它的数据里。

use serde::Serialize;

/// 不得出现在客户报告里的用语（承诺收益、保本类）
pub const BANNED: [&str; 14] = ["保本", "保证收益", "保证本金", "稳赚", "稳赢", "无风险", "零风险", "承诺收益", "承诺回报", "肯定上涨", "一定上涨", "必涨", "包赚", "收益有保障"];

pub const RISK_NOTICE: &str = "本报告仅供持有人参考，不构成投资建议。私募基金投资有风险，过往业绩不代表未来表现，管理人不承诺投资本金不受损失，也不承诺最低收益。";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Check {
    pub item: String,
    pub ok: bool,
    pub text: String,
}

/// 从文本里取出数字（含小数、千分位、负号），返回规范化后的字符串（去掉千分位）
pub fn numbers(text: &str) -> Vec<String> {
    let mut out = vec![];
    let cs: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].is_ascii_digit() {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || ((cs[i] == '.' || cs[i] == ',') && i + 1 < cs.len() && cs[i + 1].is_ascii_digit())) {
                i += 1;
            }
            let neg = start > 0 && (cs[start - 1] == '-' || cs[start - 1] == '−');
            let raw: String = cs[start..i].iter().filter(|c| **c != ',').collect();
            out.push(if neg { format!("-{raw}") } else { raw });
        } else {
            i += 1;
        }
    }
    out
}

/// 报告的合规检查。view：经理手写的观点。
pub fn check_report(view: &str) -> Vec<Check> {
    let mut out = vec![];
    let hits: Vec<&str> = BANNED.iter().copied().filter(|w| view.contains(w)).collect();
    out.push(Check { item: "禁用词".into(), ok: hits.is_empty(), text: if hits.is_empty() { "没有承诺收益、保本类用语".into() } else { format!("出现：{}", hits.join("、")) } });
    out.push(Check { item: "经理观点".into(), ok: !view.trim().is_empty(), text: if view.trim().is_empty() { "请补写市场观点和下月计划".into() } else { format!("{} 字", view.chars().count()) } });
    // 手写部分的数字不来自系统数据，发送前须人工确认（只提示，不阻止）
    let ns: Vec<String> = numbers(view).into_iter().filter(|n| n.len() > 1 || view.contains(&format!("{n}%"))).collect();
    out.push(Check { item: "手写数字".into(), ok: true, text: if ns.is_empty() { "观点里没有数字".into() } else { format!("观点里有数字 {}，不来自系统数据，请确认无误", ns.join("、")) } });
    out.push(Check { item: "风险提示".into(), ok: true, text: "报告末尾自动附上风险提示".into() });
    out
}

/// 数字溯源：输出中的数字必须在数据里出现过（按数值比较，允许按输出的精度四舍五入）。
/// 返回未通过的数字。年份、日期里的数字、1 到 12 的序号、小于 10 的整数不检查（常见于措辞）。
pub fn unverified(output: &str, data: &str) -> Vec<String> {
    let known: Vec<f64> = numbers(data).iter().filter_map(|n| n.parse::<f64>().ok()).collect();
    let mut bad = vec![];
    for n in numbers(output) {
        let Ok(v) = n.parse::<f64>() else { continue };
        let is_small_int = !n.contains('.') && v.abs() < 10.0;
        let is_year = !n.contains('.') && (1990.0..2100.0).contains(&v);
        if is_small_int || is_year {
            continue;
        }
        let dp = n.split('.').nth(1).map_or(0, |f| f.len()) as i32;
        let scale = 10f64.powi(dp);
        let round = |x: f64| (x * scale).round() / scale;
        // 允许「万、亿」换算（两个方向）：数据里的 12,345,678 写成 1234.57 万；原文的「50 万」写成 500000
        let ok = known.iter().any(|k| round(*k) == v || round(k / 1e4) == v || round(k / 1e8) == v || round(k * 1e4) == v || round(k * 1e8) == v || round(-*k) == v);
        if !ok && !bad.contains(&n) {
            bad.push(n);
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_checks() {
        let c = check_report("本月市场震荡，我们保证收益，预计下月必涨 15%。");
        assert!(!c[0].ok && c[0].text.contains("保证收益") && c[0].text.contains("必涨"));
        assert!(c[2].text.contains("15"));
        let c = check_report("本月以控制回撤为主，下月维持权益仓位。");
        assert!(c.iter().all(|x| x.ok));
        assert!(!check_report("  ")[1].ok);
    }

    #[test]
    fn numbers_and_provenance() {
        assert_eq!(numbers("净值 1.0523，资产 18,326,000.00 元，回撤 -3.5%"), vec!["1.0523", "18326000.00", "-3.5"]);
        let data = r#"{"nav":"1.0523","ret":"5.23","asset":"18326000.00","dd":"3.51"}"#;
        assert!(unverified("本月收益 5.23%，单位净值 1.0523，资产约 1832.60 万元，回撤 3.5%", data).is_empty());
        assert_eq!(unverified("本月收益 7.80%，年化 12.5%", data), vec!["7.80", "12.5"]);
        assert!(unverified("第 3 季度，2026 年", data).is_empty(), "小整数和年份不检查");
        assert!(unverified(r#"{"amount": 500000}"#, "明年 6 月要用 50 万").is_empty(), "原文的「50 万」换算成元");
    }
}
