//! 服务端运行时状态：数据库连接池 + 内存中的实时状态（C 端、账户、行情）。

use crate::config::Config;
use alphahelm_core::protocol::{CapabilityItem, ServerMsg};
use alphahelm_core::tdx::{Asset, Order, Position};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, RwLock};

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ProductRow {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub kind: String,
    pub holder: String,
    pub custodian: Option<String>,
    #[serde(skip)]
    pub fund_account: String,
    pub agent_id: Option<i64>,
    pub units: Option<Decimal>,
    pub status: String,
    pub risk_level: Option<String>,
}

impl ProductRow {
    /// 界面上只显示资金账号的前 4 位和后 2 位
    pub fn masked_account(&self) -> String {
        let a: Vec<char> = self.fund_account.chars().collect();
        if a.len() <= 6 {
            return "****".into();
        }
        format!("{}****{}", a[..4].iter().collect::<String>(), a[a.len() - 2..].iter().collect::<String>())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentLive {
    pub id: i64,
    pub code: String,
    pub name: String,
    pub connected: bool,
    /// 最近一次连上的时间：重连后给上报留出宽限
    pub connected_at: Option<DateTime<Utc>>,
    pub last_hb: Option<DateTime<Utc>>,
    pub bridge_ok: bool,
    pub bridge_down_since: Option<DateTime<Utc>>,
    pub bridge_error: Option<String>,
    pub bridge_url: Option<String>,
    pub version: Option<String>,
    pub caps: Vec<CapabilityItem>,
    /// C 端上报的、在服务端找不到对应产品的资金账号（脱敏）
    pub unknown_accounts: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AccountLive {
    pub handle: Option<i64>,
    pub ok: bool,
    pub error: Option<String>,
    pub last_report: Option<DateTime<Utc>>,
    pub asset: Option<Asset>,
    pub positions: Vec<Position>,
    pub orders: Vec<Order>,
    #[serde(skip)]
    pub last_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuoteLive {
    pub price: Decimal,
    pub prev_close: Decimal,
    pub at: DateTime<Utc>,
    pub source: &'static str,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct FeedLive {
    pub enabled: bool,
    pub ok: bool,
    pub fails: u32,
    pub last_ok: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub fallback: bool,
    /// 上一次向 C 端请求兜底行情的时间（限频）
    #[serde(skip)]
    pub fallback_at: Option<DateTime<Utc>>,
}

#[derive(Default)]
pub struct Live {
    pub agents: HashMap<i64, AgentLive>,
    pub accounts: HashMap<i64, AccountLive>,
    pub quotes: HashMap<String, QuoteLive>,
    pub feed: FeedLive,
    pub products: HashMap<i64, ProductRow>,
    /// 已存日终快照的业务日期
    pub eod_day: Option<chrono::NaiveDate>,
}

pub struct App {
    /// 服务端启动时间：启动后的宽限期内不判定断线（C 端需要时间重连）
    pub started_at: DateTime<Utc>,
    pub db: PgPool,
    pub cfg: Config,
    pub live: RwLock<Live>,
    /// 约定数据（客户、目标、Mandate、证券资料）的缓存，写入后重新加载
    pub contracts: RwLock<crate::contract::Contracts>,
    /// 状态变化通知（浏览器通过 SSE 订阅后刷新）
    pub events: broadcast::Sender<&'static str>,
    pub agent_tx: RwLock<HashMap<i64, mpsc::Sender<ServerMsg>>>,
    pub http: reqwest::Client,
}

pub type AppState = Arc<App>;

impl App {
    pub fn changed(&self, what: &'static str) {
        let _ = self.events.send(what);
    }

    pub async fn reload_products(&self) -> anyhow::Result<()> {
        let rows: Vec<ProductRow> = sqlx::query_as("SELECT id, code, name, kind, holder, custodian, fund_account, agent_id, units, status, risk_level FROM product ORDER BY code")
            .fetch_all(&self.db)
            .await?;
        let mut live = self.live.write().await;
        live.products = rows.into_iter().map(|p| (p.id, p)).collect();
        Ok(())
    }

    pub async fn reload_agents(&self) -> anyhow::Result<()> {
        let rows: Vec<(i64, String, String, Option<DateTime<Utc>>, Option<bool>, Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT id, code, name, last_heartbeat_at, bridge_ok, bridge_error, bridge_url, version FROM agent ORDER BY code",
        )
        .fetch_all(&self.db)
        .await?;
        let mut live = self.live.write().await;
        for (id, code, name, hb, ok, err, url, ver) in rows {
            let e = live.agents.entry(id).or_insert_with(|| AgentLive {
                id,
                code: code.clone(),
                name: name.clone(),
                connected: false,
                connected_at: None,
                last_hb: hb,
                bridge_ok: ok.unwrap_or(true),
                bridge_down_since: None,
                bridge_error: err,
                bridge_url: url,
                version: ver,
                caps: vec![],
                unknown_accounts: vec![],
            });
            e.code = code;
            e.name = name;
        }
        Ok(())
    }
}
