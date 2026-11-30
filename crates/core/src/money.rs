//! 定点金额。金额精确到 0.01 元，价格保留 4 位；全程不经过浮点。

use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Deserializer};
use std::str::FromStr;

/// 金额按「四舍五入」保留 2 位。
pub fn round_amount(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

/// 价格保留 4 位。
pub fn round_price(v: Decimal) -> Decimal {
    v.round_dp_with_strategy(4, RoundingStrategy::MidpointAwayFromZero)
}

/// 把通达信返回的字段解析为定点数。通达信的金额字段是字符串（如 "1000000.00"），
/// 个别字段可能是数字；数字一律先转成字符串再解析，避免浮点误差进入账本。
pub fn parse_decimal(v: &serde_json::Value) -> Option<Decimal> {
    match v {
        serde_json::Value::String(s) => {
            let s = s.trim().replace(',', "");
            if s.is_empty() || s == "-" {
                return None;
            }
            Decimal::from_str(&s).or_else(|_| Decimal::from_scientific(&s)).ok()
        }
        serde_json::Value::Number(n) => {
            let s = n.to_string();
            Decimal::from_str(&s).or_else(|_| Decimal::from_scientific(&s)).ok()
        }
        _ => None,
    }
}

/// serde 反序列化：字符串或数字都接受，缺失或无法解析时为 0。
pub fn de_decimal<'de, D: Deserializer<'de>>(d: D) -> Result<Decimal, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_decimal(&v).unwrap_or(Decimal::ZERO))
}

/// serde 反序列化：整数股数，字符串或数字都接受。
pub fn de_shares<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(parse_decimal(&v).map(|x| x.trunc().try_into().unwrap_or(0)).unwrap_or(0))
}

/// serde 反序列化：任意值转为字符串（委托号等不能转成数字，以免丢失前导零）。
pub fn de_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::String(s) => s,
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use serde_json::json;

    #[test]
    fn parses_tdx_amount_strings_exactly() {
        assert_eq!(parse_decimal(&json!("1000000.00")), Some(dec!(1000000.00)));
        assert_eq!(parse_decimal(&json!("0.10")), Some(dec!(0.10)));
        assert_eq!(parse_decimal(&json!(" 1,234.56 ")), Some(dec!(1234.56)));
        assert_eq!(parse_decimal(&json!("")), None);
    }

    #[test]
    fn numbers_do_not_pick_up_float_noise() {
        // 0.1 + 0.2 在浮点里是 0.30000000000000004；定点数必须精确。
        let a = parse_decimal(&json!(0.1)).unwrap();
        let b = parse_decimal(&json!(0.2)).unwrap();
        assert_eq!(a + b, dec!(0.3));
    }

    #[test]
    fn rounds_half_away_from_zero() {
        assert_eq!(round_amount(dec!(2.345)), dec!(2.35));
        assert_eq!(round_amount(dec!(-2.345)), dec!(-2.35));
        assert_eq!(round_price(dec!(12.34565)), dec!(12.3457));
    }
}
