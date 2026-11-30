//! C 端与服务端之间的消息（WebSocket，JSON，用 `type` 区分）。

use crate::tdx::{Asset, Order, Position, SecInfo};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CapabilityItem {
    pub method: String,
    pub ok: bool,
    pub required: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Quote {
    pub code: String,
    pub price: Decimal,
    pub prev_close: Decimal,
    /// 成交量（股）
    pub volume: i64,
}

/// C 端 → 服务端
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMsg {
    Hello {
        agent: String,
        version: String,
        protocol: u32,
        bridge_url: String,
        /// 配置里的资金账号（明文只在内网传输；界面上脱敏显示）
        accounts: Vec<String>,
    },
    Capability { items: Vec<CapabilityItem> },
    Heartbeat { ts: i64, bridge_ok: bool, bridge_error: Option<String> },
    AccountStatus { account: String, handle: Option<i64>, ok: bool, error: Option<String> },
    Report {
        account: String,
        ts: i64,
        asset: Asset,
        positions: Vec<Position>,
        orders: Vec<Order>,
    },
    Quotes { quotes: Vec<Quote> },
    /// 持仓证券的资料：总股本、ST、涨跌停价、停牌（新证券出现时、每 5 分钟）
    SecInfo { items: Vec<SecInfo> },
    /// 下单、撤单的回执。value：order_stock 的 Value（0 失败、1 待用户确认、2 成功）
    OrderAck { cmd_id: String, ok: bool, value: Option<i64>, wtbh: Option<String>, msg: String },
}

/// 下单指令。签名覆盖全部字段；有效期内才执行（防止断线重连后执行过期指令）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OrderCmd {
    pub cmd_id: String,
    pub account: String,
    pub code: String,
    /// buy / sell
    pub side: String,
    pub qty: i64,
    pub price: Decimal,
    /// 毫秒时间戳
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CancelCmd {
    pub cmd_id: String,
    pub account: String,
    pub code: String,
    pub wtbh: String,
    pub expires_at: i64,
}

/// 服务端 → C 端
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    HelloAck { server_time: i64, report_ms: u64, heartbeat_ms: u64 },
    Resync,
    QuoteReq { codes: Vec<String> },
    Error { message: String },
    Order { cmd: OrderCmd, sig: String },
    Cancel { cmd: CancelCmd, sig: String },
}

/// 指令签名：HMAC-SHA256，密钥为 C 端令牌的 SHA-256（十六进制）。服务端只存令牌哈希，也能签名；
/// 不知道令牌的人无法伪造指令。
pub fn sign<T: Serialize>(token_hash_hex: &str, cmd: &T) -> String {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(token_hash_hex.as_bytes()).expect("任意长度密钥");
    mac.update(serde_json::to_string(cmd).unwrap_or_default().as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn verify<T: Serialize>(token_hash_hex: &str, cmd: &T, sig: &str) -> bool {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(token_hash_hex.as_bytes()).expect("任意长度密钥");
    mac.update(serde_json::to_string(cmd).unwrap_or_default().as_bytes());
    hex::decode(sig).is_ok_and(|s| mac.verify_slice(&s).is_ok())
}

pub fn token_hash(token: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(token.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_and_verifies_commands() {
        let key = token_hash("agent-token");
        let cmd = OrderCmd { cmd_id: "c1".into(), account: "8800".into(), code: "601398.SH".into(), side: "sell".into(), qty: 100, price: Decimal::new(730, 2), expires_at: 1 };
        let sig = sign(&key, &cmd);
        assert!(verify(&key, &cmd, &sig));
        let mut forged = cmd.clone();
        forged.qty = 100000;
        assert!(!verify(&key, &forged, &sig), "改了数量签名就不对");
        assert!(!verify(&token_hash("other"), &cmd, &sig), "别的令牌不能验证");
    }

    #[test]
    fn round_trips_with_type_tag() {
        let m = AgentMsg::Heartbeat { ts: 1, bridge_ok: false, bridge_error: Some("HTTP 502".into()) };
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains("\"type\":\"heartbeat\""));
        assert_eq!(serde_json::from_str::<AgentMsg>(&s).unwrap(), m);
    }
}
