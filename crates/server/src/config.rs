//! 配置全部来自环境变量；密钥不写进任何文件。

use std::env;

#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind: String,
    /// 初始管理员（经理角色）的密码；只在库里还没有用户时使用
    pub admin_password: Option<String>,
    pub fuyao_api_key: Option<String>,
    pub fuyao_base: String,
    pub feed_interval_ms: u64,
    /// Apprise API 地址，如 http://127.0.0.1:8000；不配置时只记日志
    pub apprise_url: Option<String>,
    pub apprise_key: String,
    /// 钉钉群机器人 Webhook（含 access_token，属于密钥）
    pub dingtalk_webhook: Option<String>,
    /// 机器人安全设置里的关键字
    pub dingtalk_keyword: String,
    /// 机器人加签密钥（可选）
    pub dingtalk_secret: Option<String>,
    /// 通知里「打开预警」链接的前缀，如 http://10.0.0.5:8080
    pub public_url: Option<String>,
    /// 源代码地址（AGPL-3.0 第 13 条：通过网络提供服务时向用户提供源代码）。部署修改版时改成你自己的仓库
    pub source_url: String,
    /// 晨报、收盘报的时间（上海时间 HH:MM）
    pub digest_morning: String,
    pub digest_close: String,
    pub web_dir: String,
    pub t: Thresholds,
}

/// 监控阈值（秒），默认值见 docs/10-第1阶段实施.md 第 5 节
#[derive(Debug, Clone)]
pub struct Thresholds {
    pub stale: i64,
    pub offline: i64,
    pub bridge_down: i64,
    pub report_delay: i64,
    pub report_delay_hard: i64,
    pub feed_fails: u32,
    pub escalate_1: i64,
    pub escalate_2: i64,
    /// 下发后多久还没在通达信里确认就预警；多久后加上经理
    pub unconfirmed: i64,
    pub unconfirmed_escalate: i64,
    /// 时点（上海时间 HH:MM）：未完成订单过期、成交不足提醒、调仓未完成提醒
    pub expire_hm: String,
    pub slow_hm: String,
    pub late_hm: String,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self { stale: 15, offline: 60, bridge_down: 15, report_delay: 30, report_delay_hard: 120, feed_fails: 3, escalate_1: 300, escalate_2: 900, unconfirmed: 120, unconfirmed_escalate: 300, expire_hm: "15:05".into(), slow_hm: "14:45".into(), late_hm: "14:30".into() }
    }
}

fn num<T: std::str::FromStr>(k: &str, d: T) -> T {
    env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let d = Thresholds::default();
        Ok(Self {
            database_url: env::var("DATABASE_URL").unwrap_or_else(|_| "postgres://alphahelm:alphahelm@127.0.0.1:5432/alphahelm".into()),
            bind: env::var("ALPHAHELM_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into()),
            admin_password: env::var("ALPHAHELM_ADMIN_PASSWORD").ok(),
            fuyao_api_key: env::var("FUYAO_API_KEY").ok().filter(|s| !s.is_empty()),
            fuyao_base: env::var("FUYAO_BASE").unwrap_or_else(|_| "https://fuyao.aicubes.cn".into()),
            feed_interval_ms: num("FEED_INTERVAL_MS", 3000),
            apprise_url: env::var("APPRISE_URL").ok().filter(|s| !s.is_empty()),
            apprise_key: env::var("APPRISE_KEY").unwrap_or_else(|_| "alphahelm".into()),
            dingtalk_webhook: env::var("DINGTALK_WEBHOOK").ok().filter(|s| !s.is_empty()),
            dingtalk_keyword: env::var("DINGTALK_KEYWORD").unwrap_or_else(|_| "Helm".into()),
            dingtalk_secret: env::var("DINGTALK_SECRET").ok().filter(|s| !s.is_empty()),
            public_url: env::var("ALPHAHELM_PUBLIC_URL").ok().filter(|s| !s.is_empty()),
            source_url: env::var("ALPHAHELM_SOURCE_URL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "https://github.com/x-pai/AlphaHelm".into()),
            digest_morning: env::var("DIGEST_MORNING").unwrap_or_else(|_| "09:00".into()),
            digest_close: env::var("DIGEST_CLOSE").unwrap_or_else(|_| "15:30".into()),
            web_dir: env::var("ALPHAHELM_WEB_DIR").unwrap_or_else(|_| "web/dist".into()),
            t: Thresholds {
                stale: num("T_STALE", d.stale),
                offline: num("T_OFFLINE", d.offline),
                bridge_down: num("T_BRIDGE_DOWN", d.bridge_down),
                report_delay: num("T_REPORT_DELAY", d.report_delay),
                report_delay_hard: num("T_REPORT_DELAY_HARD", d.report_delay_hard),
                feed_fails: num("T_FEED_FAILS", d.feed_fails),
                escalate_1: num("T_ESCALATE_1", d.escalate_1),
                escalate_2: num("T_ESCALATE_2", d.escalate_2),
                unconfirmed: num("T_UNCONFIRMED", d.unconfirmed),
                unconfirmed_escalate: num("T_UNCONFIRMED_ESCALATE", d.unconfirmed_escalate),
                expire_hm: env::var("T_EXPIRE_HM").unwrap_or(d.expire_hm),
                slow_hm: env::var("T_SLOW_HM").unwrap_or(d.slow_hm),
                late_hm: env::var("T_LATE_HM").unwrap_or(d.late_hm),
            },
        })
    }
}
