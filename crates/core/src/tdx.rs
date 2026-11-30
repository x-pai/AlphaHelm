//! 通达信 TQ 接口桥（JSON-RPC 风格：`{"id","method","params"}`）的请求与返回解析。
//! 字段名依据官方文档和 2026-11-29 的实测：金额是字符串，句柄大于 0 才有效。

use crate::money::{de_decimal, de_shares, de_string};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// 第 1 阶段 C 端必须能用的方法；启动自检逐个试调。
pub const REQUIRED_METHODS: &[&str] = &[
    "stock_account",
    "query_stock_asset",
    "query_stock_positions",
    "query_stock_orders",
];
/// 可选方法：失败不影响上报，只影响兜底行情和通达信弹窗。
pub const OPTIONAL_METHODS: &[&str] = &["get_market_snapshot", "send_warn", "get_stock_info_batch", "get_more_info_batch"];
/// 已知会卡住接口桥的方法，C 端一律不调用。
pub const FORBIDDEN_METHODS: &[&str] = &["query_history_trade"];

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TdxError {
    /// 网络错误、超时或 HTTP 502：接口桥（或其后的通达信客户端）不可用。
    #[error("接口桥不可用：{0}")]
    BridgeDown(String),
    /// 接口桥不放行该方法（-32601）。
    #[error("接口桥不支持方法 {0}")]
    MethodNotAllowed(String),
    /// 通达信返回了非 0 的 ErrorId。
    #[error("通达信错误 {code}：{msg}")]
    Tdx { code: String, msg: String },
    #[error("返回格式无法解析：{0}")]
    BadResponse(String),
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "id": id, "method": method, "params": params })
}

/// 检查一次调用的返回：顶层 error、`result.ErrorId`，成功时返回 `result`。
pub fn parse_response(method: &str, body: &Value) -> Result<Value, TdxError> {
    if let Some(err) = body.get("error") {
        let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
        let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("").to_string();
        if code == -32601 {
            return Err(TdxError::MethodNotAllowed(method.to_string()));
        }
        return Err(TdxError::Tdx { code: code.to_string(), msg });
    }
    let result = body
        .get("result")
        .ok_or_else(|| TdxError::BadResponse("缺少 result".into()))?;
    let code = match result.get("ErrorId") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => "0".into(),
    };
    if code != "0" {
        let msg = result
            .get("Msg")
            .or_else(|| result.get("ErrorMsg"))
            .or_else(|| result.get("Error"))
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        return Err(TdxError::Tdx { code, msg });
    }
    Ok(result.clone())
}

/// HTTP 状态码到错误的映射：502/503/504 视为接口桥不可用。
pub fn classify_http(status: u16) -> Option<TdxError> {
    match status {
        200 => None,
        502..=504 => Some(TdxError::BridgeDown(format!("HTTP {status}"))),
        s => Some(TdxError::BadResponse(format!("HTTP {s}"))),
    }
}

/// `stock_account` 的返回：句柄大于 0 才有效（文档样本出现过 0，不视为有效）。
pub fn parse_handle(result: &Value) -> Option<i64> {
    let v = result.get("Value")?;
    let h = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))?;
    (h > 0).then_some(h)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Asset {
    #[serde(rename = "Currency", default, deserialize_with = "de_string")]
    pub currency: String,
    #[serde(rename = "Balance", default, deserialize_with = "de_decimal")]
    pub balance: Decimal,
    #[serde(rename = "Cash", default, deserialize_with = "de_decimal")]
    pub cash: Decimal,
    #[serde(rename = "Asset", default, deserialize_with = "de_decimal")]
    pub asset: Decimal,
    #[serde(rename = "MarketValue", default, deserialize_with = "de_decimal")]
    pub market_value: Decimal,
    #[serde(rename = "TotalFreeze", default, deserialize_with = "de_decimal")]
    pub total_freeze: Decimal,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Position {
    #[serde(rename = "Code", default, deserialize_with = "de_string")]
    pub code: String,
    /// 成本价
    #[serde(rename = "Cbj", default, deserialize_with = "de_decimal")]
    pub cost: Decimal,
    /// 持仓（股）
    #[serde(rename = "TotalVol", default, deserialize_with = "de_shares")]
    pub total_vol: i64,
    /// 可用（股）
    #[serde(rename = "CanUseVol", default, deserialize_with = "de_shares")]
    pub can_use_vol: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Order {
    /// 委托号：保持字符串，不转数字
    #[serde(rename = "Wtbh", default, deserialize_with = "de_string")]
    pub wtbh: String,
    #[serde(rename = "Code", default, deserialize_with = "de_string")]
    pub code: String,
    #[serde(rename = "Time", default, deserialize_with = "de_string")]
    pub time: String,
    #[serde(rename = "WtDate", default, deserialize_with = "de_string")]
    pub date: String,
    #[serde(rename = "BSFlag", default, deserialize_with = "de_string")]
    pub bs_flag: String,
    #[serde(rename = "Status", default, deserialize_with = "de_string")]
    pub status: String,
    #[serde(rename = "WtPrice", default, deserialize_with = "de_decimal")]
    pub price: Decimal,
    #[serde(rename = "WtVol", default, deserialize_with = "de_shares")]
    pub volume: i64,
    /// 成交均价
    #[serde(rename = "CjPrice", default, deserialize_with = "de_decimal")]
    pub filled_price: Decimal,
    /// 累计成交（股）
    #[serde(rename = "CjVol", default, deserialize_with = "de_shares")]
    pub filled_vol: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

impl Order {
    /// 买卖方向。通达信不同版本可能返回 0/1、B/S 或中文。
    pub fn side(&self) -> Option<Side> {
        let f = self.bs_flag.trim();
        if f == "0" || f.eq_ignore_ascii_case("b") || f.contains('买') {
            Some(Side::Buy)
        } else if f == "1" || f.eq_ignore_ascii_case("s") || f.contains('卖') {
            Some(Side::Sell)
        } else {
            None
        }
    }

    /// 是否仍未完成：未全部成交，且状态不是已撤、废单、拒绝。
    /// 实测和文档：Status 为数字，0 无效单、1 未成交、2 部分成交、3 全部成交、4 部成部撤、5 全部撤单；
    /// 也兼容文字状态。撤单记录（BSFlag = -1）本身不是委托。
    pub fn is_open(&self) -> bool {
        if self.side().is_none() {
            return false;
        }
        let s = self.status.trim();
        let closed = match s {
            "1" | "2" => false,
            "0" | "3" | "4" | "5" => true,
            _ => ["已成", "全部成交", "已撤", "部撤", "废", "拒", "撤单", "无效"].iter().any(|k| s.contains(k)),
        };
        !closed && self.filled_vol < self.volume
    }
}

/// `query_stock_positions` / `query_stock_orders` 的 `Value` 数组。
pub fn parse_list<T: for<'de> Deserialize<'de>>(result: &Value) -> Result<Vec<T>, TdxError> {
    match result.get("Value") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| serde_json::from_value(i.clone()).map_err(|e| TdxError::BadResponse(e.to_string())))
            .collect(),
        Some(Value::Null) | None => Ok(vec![]),
        Some(other) => Err(TdxError::BadResponse(format!("Value 不是数组：{other}"))),
    }
}

/// `query_stock_asset` 的返回：字段平铺在 result 里。
pub fn parse_asset(result: &Value) -> Result<Asset, TdxError> {
    // 2026-11-30 实测：客户端重启后、交易未登录时返回 {"ErrorId":"0","Value":[]}
    if result.get("Value").is_some_and(|v| v.as_array().is_some_and(|a| a.is_empty())) && result.get("Cash").is_none() {
        return Err(TdxError::Tdx { code: "empty".into(), msg: "资产查询返回空：交易账户可能未登录".into() });
    }
    serde_json::from_value(result.clone()).map_err(|e| TdxError::BadResponse(e.to_string()))
}

/// 证券资料（`get_stock_info_batch` + `get_more_info_batch`，2026-11-30 实测字段）
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SecInfo {
    pub code: String,
    pub name: Option<String>,
    pub is_st: Option<bool>,
    /// 总股本（股）：`J_zgb` 单位为万股
    pub total_shares: Option<i64>,
    /// 流通股本（股）：`ActiveCapital` 单位为万股
    pub float_shares: Option<i64>,
    /// 通达信行业（`rs_hyname`）
    pub industry: Option<String>,
    pub min_price: Option<Decimal>,
    pub zt_price: Option<Decimal>,
    pub dt_price: Option<Decimal>,
    pub suspended: Option<bool>,
    /// 涨跌停价对应的行情日期 YYYYMMDD
    pub hq_date: Option<String>,
}

fn wan_to_shares(v: &Value) -> Option<i64> {
    crate::money::parse_decimal(v).filter(|d| *d > Decimal::ZERO).and_then(|d| (d * Decimal::from(10_000)).trunc().try_into().ok())
}

/// 合并两个批量接口的结果（`Value` 是 证券代码 → 字段 的对象）
pub fn parse_sec_batch(stock_info: &Value, more_info: &Value) -> Vec<SecInfo> {
    let empty = serde_json::Map::new();
    let si = stock_info.get("Value").and_then(|v| v.as_object()).unwrap_or(&empty);
    let mi = more_info.get("Value").and_then(|v| v.as_object()).unwrap_or(&empty);
    let mut codes: Vec<&String> = si.keys().chain(mi.keys()).collect();
    codes.sort();
    codes.dedup();
    codes
        .into_iter()
        .map(|code| {
            let a = si.get(code).cloned().unwrap_or(Value::Null);
            let b = mi.get(code).cloned().unwrap_or(Value::Null);
            let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty()).map(String::from);
            let d = |v: &Value, k: &str| v.get(k).and_then(crate::money::parse_decimal).filter(|x| *x > Decimal::ZERO);
            let flag = |v: &Value, k: &str| s(v, k).map(|x| x != "0");
            SecInfo {
                code: code.clone(),
                name: s(&a, "Name"),
                is_st: flag(&a, "IsSTGP"),
                total_shares: a.get("J_zgb").and_then(wan_to_shares),
                float_shares: a.get("ActiveCapital").and_then(wan_to_shares),
                industry: s(&a, "rs_hyname"),
                min_price: d(&a, "MinPrice"),
                zt_price: d(&b, "ZTPrice"),
                dt_price: d(&b, "DTPrice"),
                suspended: flag(&b, "TPFlag"),
                hq_date: s(&b, "HqDate").filter(|x| x.len() == 8),
            }
        })
        .collect()
}

/// 快照成交量单位是「手」，统一换算成股。
pub fn hands_to_shares(hands: Decimal) -> i64 {
    (hands * Decimal::from(100)).trunc().try_into().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn parses_real_asset_response() {
        // 2026-11-29 实测原样
        let body = json!({"id":2,"result":{"Asset":"1000000.00","Balance":"1000000.00","Cash":"1000000.00","CloseProfit":"0.00","Currency":"人民币","CurrentEquity":"0.00","ErrorId":"0","MarketValue":"0.00","PreviousEquity":"0.00","ProfitLoss":"0.00","TotalFreeze":"0.00","TotalMargin":"0.00"}});
        let r = parse_response("query_stock_asset", &body).unwrap();
        let a = parse_asset(&r).unwrap();
        assert_eq!(a.cash, dec!(1000000.00));
        assert_eq!(a.currency, "人民币");
    }

    #[test]
    fn parses_security_batches() {
        // 2026-11-30 实测原样（节选）
        let si = json!({"ErrorId":"0","StockBatchPaged":true,"Value":{"601398.SH":{"ActiveCapital":"26961222.00","IsSTGP":"0","J_zgb":"35640624.00","MinPrice":"0.01","Name":"工商银行","rs_hyname":"全国性银行"}}});
        let mi = json!({"ErrorId":"0","Value":{"601398.SH":{"ZTPrice":"10.01","DTPrice":"8.19","TPFlag":"0","HqDate":"20261130"}}});
        let v = parse_sec_batch(&si, &mi);
        assert_eq!(v.len(), 1);
        let x = &v[0];
        assert_eq!(x.total_shares, Some(356_406_240_000));
        assert_eq!(x.float_shares, Some(269_612_220_000));
        assert_eq!((x.is_st, x.suspended), (Some(false), Some(false)));
        assert_eq!(x.zt_price, Some(Decimal::new(1001, 2)));
        assert_eq!(x.industry.as_deref(), Some("全国性银行"));
        assert_eq!(x.hq_date.as_deref(), Some("20261130"));
    }

    #[test]
    fn numeric_status_open_or_closed() {
        let o = |status: &str, bs: &str, filled: i64| Order { wtbh: "1".into(), code: "601398.SH".into(), time: String::new(), date: String::new(), bs_flag: bs.into(), status: status.into(), price: Decimal::ZERO, volume: 200, filled_price: Decimal::ZERO, filled_vol: filled };
        assert!(o("1", "0", 0).is_open());
        assert!(o("2", "0", 100).is_open());
        for s in ["0", "3", "4", "5"] {
            assert!(!o(s, "0", 0).is_open(), "状态 {s} 不应视为未完成");
        }
        assert!(!o("0", "-1", 0).is_open(), "撤单记录不是委托");
        assert!(o("已报", "0", 0).is_open());
        assert!(!o("已撤", "0", 0).is_open());
    }

    #[test]
    fn empty_asset_and_error_field() {
        // 2026-11-30 实测原样
        let r = parse_response("query_stock_asset", &json!({"id":1,"result":{"ErrorId":"0","Value":[]}})).unwrap();
        assert!(matches!(parse_asset(&r), Err(TdxError::Tdx { code, .. }) if code == "empty"));
        let e = parse_response("stock_account", &json!({"id":1,"result":{"Error":"资金账户未登录或不存在。","ErrorId":"9","run_id":"0"}})).unwrap_err();
        assert_eq!(e, TdxError::Tdx { code: "9".into(), msg: "资金账户未登录或不存在。".into() });
    }

    #[test]
    fn handle_must_be_positive() {
        assert_eq!(parse_handle(&json!({"ErrorId":"0","Value":1})), Some(1));
        assert_eq!(parse_handle(&json!({"ErrorId":"0","Value":0})), None);
        assert_eq!(parse_handle(&json!({"ErrorId":"0","Value":-1})), None);
    }

    #[test]
    fn classifies_errors() {
        let e = parse_response("x", &json!({"id":1,"error":{"code":-32601,"message":"MCP不支持该tqcenter方法名"}}));
        assert_eq!(e, Err(TdxError::MethodNotAllowed("x".into())));
        let e = parse_response("stock_account", &json!({"id":1,"result":{"ErrorId":"9","Msg":"资金账户未登录或不存在"}}));
        assert!(matches!(e, Err(TdxError::Tdx { code, .. }) if code == "9"));
        assert!(matches!(classify_http(502), Some(TdxError::BridgeDown(_))));
        assert_eq!(classify_http(200), None);
    }

    #[test]
    fn parses_positions_and_orders_with_mixed_types() {
        let r = json!({"ErrorId":"0","Value":[{"Code":"600519.SH","Cbj":"1460.5000","TotalVol":"300","CanUseVol":200}]});
        let p: Vec<Position> = parse_list(&r).unwrap();
        assert_eq!(p[0].total_vol, 300);
        assert_eq!(p[0].can_use_vol, 200);
        let r = json!({"ErrorId":"0","Value":[{"Wtbh":"0012","Code":"600519.SH","BSFlag":"1","Status":"部成","WtPrice":"1470.00","WtVol":"300","CjPrice":"1469.80","CjVol":"100","WtDate":"20261127","Time":"10:01:02"}]});
        let o: Vec<Order> = parse_list(&r).unwrap();
        assert_eq!(o[0].wtbh, "0012");
        assert_eq!(o[0].side(), Some(Side::Sell));
        assert!(o[0].is_open());
    }

    #[test]
    fn converts_hands() {
        assert_eq!(hands_to_shares(dec!(39808.35)), 3980835);
    }
}
