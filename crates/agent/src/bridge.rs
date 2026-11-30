//! 通达信接口桥客户端。接口桥可能是单线程的，所以调用串行进行。

use alphahelm_core::tdx::{self, Asset, Order, Position, TdxError};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;

pub struct Bridge {
    url: String,
    http: reqwest::Client,
    seq: AtomicU64,
    lock: Mutex<()>,
}

impl Bridge {
    pub fn new(url: &str, timeout: Duration) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder().timeout(timeout).no_proxy().build()?;
        Ok(Self { url: url.to_string(), http, seq: AtomicU64::new(1), lock: Mutex::new(()) })
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, TdxError> {
        if tdx::FORBIDDEN_METHODS.contains(&method) {
            return Err(TdxError::MethodNotAllowed(format!("{method}（C 端禁止调用：可能卡住接口桥）")));
        }
        let _g = self.lock.lock().await;
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let resp = self
            .http
            .post(&self.url)
            .json(&tdx::request(id, method, params))
            .send()
            .await
            .map_err(|e| TdxError::BridgeDown(if e.is_timeout() { "超时".into() } else { e.to_string() }))?;
        if let Some(err) = tdx::classify_http(resp.status().as_u16()) {
            return Err(err);
        }
        let body: Value = resp.json().await.map_err(|e| TdxError::BadResponse(e.to_string()))?;
        tdx::parse_response(method, &body)
    }

    pub async fn account_handle(&self, account: &str) -> Result<Option<i64>, TdxError> {
        let r = self.call("stock_account", json!({"account": account, "account_type": "STOCK"})).await?;
        Ok(tdx::parse_handle(&r))
    }

    pub async fn asset(&self, handle: i64) -> Result<Asset, TdxError> {
        tdx::parse_asset(&self.call("query_stock_asset", json!({"account_id": handle})).await?)
    }

    pub async fn positions(&self, handle: i64) -> Result<Vec<Position>, TdxError> {
        tdx::parse_list(&self.call("query_stock_positions", json!({"account_id": handle})).await?)
    }

    pub async fn orders(&self, handle: i64) -> Result<Vec<Order>, TdxError> {
        tdx::parse_list(
            &self
                .call("query_stock_orders", json!({"account_id": handle, "stock_code": "", "cancelable_only": false}))
                .await?,
        )
    }

    pub async fn snapshot(&self, code: &str) -> Result<Value, TdxError> {
        self.call("get_market_snapshot", json!({"stock_code": code})).await
    }

    /// 下单。实盘账户一律 notify=1（在通达信里由交易员确认）；price_type=0 自填限价。
    /// 返回 (Value, 委托号, 提示)：Value 0 失败、1 待用户确认、2 成功。
    pub async fn order_stock(&self, handle: i64, code: &str, sell: bool, qty: i64, price: rust_decimal::Decimal) -> Result<(i64, Option<String>, String), TdxError> {
        let px: f64 = price.to_string().parse().unwrap_or(0.0);
        let r = self
            .call("order_stock", json!({"account_id": handle, "stock_code": code, "order_type": if sell { 1 } else { 0 }, "order_volume": qty, "price_type": 0, "price": px, "notify": 1}))
            .await?;
        let value = r.get("Value").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0);
        let wtbh = r.get("Wtbh").map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).filter(|s| !s.is_empty() && s != "null");
        let msg = r.get("Msg").and_then(|v| v.as_str()).unwrap_or("").to_string();
        Ok((value, wtbh, msg))
    }

    /// 撤单。委托号按字符串传，不转成数字（文档提示）。
    pub async fn cancel(&self, handle: i64, code: &str, wtbh: &str) -> Result<(i64, String), TdxError> {
        let r = self.call("cancel_order_stock", json!({"account_id": handle, "stock_code": code, "order_id": wtbh})).await?;
        let value = r.get("Value").and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).unwrap_or(0);
        Ok((value, r.get("Msg").and_then(|v| v.as_str()).unwrap_or("").to_string()))
    }

    /// 证券资料：总股本、ST、行业、最小价位（get_stock_info_batch）+ 涨跌停价、停牌（get_more_info_batch）。
    /// 每批 50 只。
    pub async fn sec_info(&self, codes: &[String]) -> Result<Vec<tdx::SecInfo>, TdxError> {
        let mut out = vec![];
        for chunk in codes.chunks(50) {
            let a = self.call("get_stock_info_batch", json!({"stock_list": chunk, "field_list": ["Name", "IsSTGP", "J_zgb", "ActiveCapital", "MinPrice", "rs_hyname"]})).await?;
            let b = self.call("get_more_info_batch", json!({"stock_list": chunk, "field_list": ["ZTPrice", "DTPrice", "TPFlag", "HqDate"]})).await?;
            out.extend(tdx::parse_sec_batch(&a, &b));
        }
        Ok(out)
    }
}
