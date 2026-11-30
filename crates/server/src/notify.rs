//! 通知。渠道：
//! - 钉钉群机器人（DINGTALK_WEBHOOK）：markdown 消息，正文必须带关键字（DINGTALK_KEYWORD，默认 Helm）；
//!   可选加签（DINGTALK_SECRET）。
//! - Apprise API（APPRISE_URL）：按标签分发，渠道密钥配置在 Apprise 一侧。
//! 都没配置时只写日志和待办流。
//!
//! 投递走后台队列，不阻塞监控循环。钉钉机器人每分钟最多 20 条：两次发送至少间隔 3.5 秒，
//! 间隔内积压的消息合并成一条。投递结果另记一条预警日志（动作「投递」）。

use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use tokio::sync::mpsc;

use crate::state::AppState;

const MIN_GAP: Duration = Duration::from_millis(3500);
const MAX_MERGE: usize = 10;

#[derive(Debug, Clone)]
pub struct Msg {
    pub alert_id: Option<i64>,
    pub level: String,
    pub roles: Vec<String>,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    /// 预警带预案的卖出建议（消息里加「一次批准预案」链接）
    pub has_plan: bool,
}

static TX: OnceLock<mpsc::UnboundedSender<Msg>> = OnceLock::new();

pub fn spawn(st: AppState) {
    let (tx, rx) = mpsc::unbounded_channel();
    let _ = TX.set(tx);
    tokio::spawn(worker(st, rx));
}

fn channels(st: &AppState) -> Vec<&'static str> {
    let mut c = vec![];
    if st.cfg.dingtalk_webhook.is_some() {
        c.push("钉钉");
    }
    if st.cfg.apprise_url.is_some() {
        c.push("Apprise");
    }
    c
}

/// 提交通知，立即返回说明（写入预警日志「通知」）；实际投递结果由后台记「投递」。
pub async fn send(st: &AppState, alert_id: Option<i64>, level: &str, roles: &[String], title: &str, body: &str) -> String {
    let tags: Vec<String> = match sqlx::query_scalar::<_, String>("SELECT DISTINCT tag FROM notify_route WHERE level = $1 AND role = ANY($2)")
        .bind(level)
        .bind(roles)
        .fetch_all(&st.db)
        .await
    {
        Ok(t) => t,
        Err(e) => return format!("读取通知路由失败：{e}"),
    };
    if tags.is_empty() {
        return format!("{level}：没有配置 {} 的通知路由，只进待办流", roles.join("、"));
    }
    let ch = channels(st);
    if ch.is_empty() {
        tracing::info!("[通知·未配置渠道] {level} {title} → {}", tags.join(","));
        return format!("未配置通知渠道，只记日志（{}）", roles.join("、"));
    }
    let has_plan = match alert_id {
        Some(id) => sqlx::query_scalar::<_, bool>("SELECT COALESCE(jsonb_array_length(detail->'suggestion'), 0) > 0 FROM alert WHERE id = $1").bind(id).fetch_optional(&st.db).await.ok().flatten().unwrap_or(false),
        None => false,
    };
    let m = Msg { alert_id, level: level.into(), roles: roles.to_vec(), title: title.into(), body: body.into(), tags, has_plan };
    match TX.get().map(|tx| tx.send(m)) {
        Some(Ok(())) => format!("已提交{}（{}）", ch.join("、"), roles.join("、")),
        _ => "通知队列不可用".into(),
    }
}

async fn worker(st: AppState, mut rx: mpsc::UnboundedReceiver<Msg>) {
    let mut last: Option<tokio::time::Instant> = None;
    while let Some(first) = rx.recv().await {
        if let Some(t) = last {
            tokio::time::sleep_until(t + MIN_GAP).await;
        }
        let mut batch = vec![first];
        while batch.len() < MAX_MERGE {
            match rx.try_recv() {
                Ok(m) => batch.push(m),
                Err(_) => break,
            }
        }
        last = Some(tokio::time::Instant::now());
        let mut results = vec![];
        if let Some(hook) = &st.cfg.dingtalk_webhook {
            results.push(("钉钉", dingtalk(&st, hook, &batch).await));
        }
        if st.cfg.apprise_url.is_some() {
            for m in &batch {
                results.push(("Apprise", apprise(&st, m).await));
            }
        }
        let note = results.iter().map(|(c, r)| format!("{c}：{}", r.as_ref().err().map_or("已送达", |e| e.as_str()))).collect::<Vec<_>>().join("；");
        let note = if batch.len() > 1 { format!("{note}（合并 {} 条）", batch.len()) } else { note };
        for (c, r) in &results {
            if let Err(e) = r {
                tracing::warn!("通知投递失败（{c}）：{e}");
            }
        }
        for m in &batch {
            if let Some(id) = m.alert_id {
                let _ = sqlx::query("INSERT INTO alert_log(alert_id, action, note) VALUES ($1,'投递',$2)").bind(id).bind(&note).execute(&st.db).await;
            }
        }
    }
}

fn rank(l: &str) -> usize {
    ["紧急", "需处理", "待审批", "关注", "知会"].iter().position(|x| *x == l).unwrap_or(9)
}

fn level_mark(level: &str) -> &'static str {
    match level {
        "紧急" => "🔴",
        "需处理" => "🟠",
        "知会" => "🟢",
        _ => "🔵",
    }
}

/// 钉钉 markdown 正文。关键字放在标题和正文开头，保证通过机器人的关键字校验。
pub fn dingtalk_markdown(keyword: &str, public_url: Option<&str>, batch: &[Msg]) -> (String, String) {
    let link = |m: &Msg| match (public_url, m.alert_id) {
        (Some(u), Some(id)) => {
            let u = u.trim_end_matches('/');
            // 有预案卖出建议的：手机上一次批准（打开交易预览，仍需确认码和通达信确认）
            let plan = if m.has_plan { format!(" · [一次批准预案]({u}/#plan/{id})") } else { String::new() };
            format!("\n\n[打开预警]({u}/#alert/{id}){plan}")
        }
        _ => String::new(),
    };
    if let [m] = batch {
        let title = format!("{keyword}·{} {}", m.level, m.title);
        let mut text = format!("### {} 【{keyword}·{}】{}\n\n", level_mark(&m.level), m.level, m.title);
        if !m.body.is_empty() {
            text += &format!("{}\n\n", m.body);
        }
        text += &format!("> 处理人：{}{}", m.roles.join("、"), link(m));
        (title, text)
    } else {
        let worst = batch.iter().map(|m| rank(&m.level)).min().unwrap_or(9);
        let lv = batch.iter().find(|m| rank(&m.level) == worst).map_or("关注", |m| m.level.as_str());
        let title = format!("{keyword}·{} 等 {} 条", lv, batch.len());
        let mut text = format!("### 【{keyword}】{} 条通知\n\n", batch.len());
        for m in batch {
            text += &format!("- {} **{}** {}（{}）{}\n", level_mark(&m.level), m.level, m.title, m.roles.join("、"), link(m).replace("\n\n", " "));
        }
        (title, text)
    }
}

/// 加签：sign = urlencode(base64(HmacSHA256(secret, "{timestamp}\n{secret}")))
pub fn dingtalk_sign(secret: &str, ts_ms: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac 接受任意长度密钥");
    mac.update(format!("{ts_ms}\n{secret}").as_bytes());
    let b64 = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
    b64.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

async fn dingtalk(st: &AppState, hook: &str, batch: &[Msg]) -> Result<(), String> {
    let c = &st.cfg;
    let (title, text) = dingtalk_markdown(&c.dingtalk_keyword, c.public_url.as_deref(), batch);
    let mut url = hook.to_string();
    if let Some(secret) = &c.dingtalk_secret {
        let ts = chrono::Utc::now().timestamp_millis();
        url += &format!("&timestamp={ts}&sign={}", dingtalk_sign(secret, ts));
    }
    let body = serde_json::json!({
        "msgtype": "markdown",
        "markdown": { "title": title, "text": text },
        "at": { "isAtAll": false }
    });
    let resp = st.http.post(&url).timeout(Duration::from_secs(10)).json(&body).send().await.map_err(|e| format!("网络错误 {e}"))?;
    let status = resp.status();
    let v: serde_json::Value = resp.json().await.map_err(|e| format!("HTTP {status}，响应无法解析：{e}"))?;
    match v["errcode"].as_i64() {
        Some(0) => Ok(()),
        Some(310000) => Err(format!("钉钉拒收（关键字或加签不匹配）：{}", v["errmsg"])),
        Some(130101) => Err("钉钉限流（每分钟超过 20 条）".into()),
        _ => Err(format!("HTTP {status}：{v}")),
    }
}

async fn apprise(st: &AppState, m: &Msg) -> Result<(), String> {
    let base = st.cfg.apprise_url.as_deref().unwrap_or_default();
    let url = format!("{}/notify/{}", base.trim_end_matches('/'), st.cfg.apprise_key);
    let r = st
        .http
        .post(&url)
        .json(&serde_json::json!({ "tag": m.tags.join(","), "title": format!("[AlphaHelm·{}] {}", m.level, m.title), "body": m.body, "type": if m.level == "紧急" { "failure" } else { "warning" } }))
        .send()
        .await;
    match r {
        Ok(resp) if resp.status().is_success() => Ok(()),
        Ok(resp) => Err(format!("HTTP {}", resp.status())),
        Err(e) => Err(e.to_string()),
    }
}

/// 直接发一条钉钉 markdown（晨报、收盘报）。标题和正文都带关键字。
pub async fn send_markdown(st: &AppState, title: &str, text: &str) -> Result<(), String> {
    let hook = st.cfg.dingtalk_webhook.as_deref().ok_or("未配置 DINGTALK_WEBHOOK")?;
    let c = &st.cfg;
    let mut url = hook.to_string();
    if let Some(secret) = &c.dingtalk_secret {
        let ts = chrono::Utc::now().timestamp_millis();
        url += &format!("&timestamp={ts}&sign={}", dingtalk_sign(secret, ts));
    }
    let body = serde_json::json!({"msgtype": "markdown", "markdown": {"title": format!("{} {title}", c.dingtalk_keyword), "text": format!("### 【{}】{title}\n\n{text}", c.dingtalk_keyword)}});
    let resp = st.http.post(&url).timeout(Duration::from_secs(10)).json(&body).send().await.map_err(|e| format!("网络错误 {e}"))?;
    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if v["errcode"].as_i64() == Some(0) {
        Ok(())
    } else {
        Err(format!("钉钉返回 {v}"))
    }
}

/// 发一条测试消息（设置页「发送测试通知」）。同步等待结果，不走队列。
pub async fn test(st: &AppState, by: &str) -> Result<String, String> {
    let hook = st.cfg.dingtalk_webhook.as_deref().ok_or("未配置 DINGTALK_WEBHOOK")?;
    let m = Msg { alert_id: None, level: "知会".into(), roles: vec![by.into()], title: "测试通知".into(), body: format!("由 {by} 在设置页发起，收到即表示钉钉通道可用。"), tags: vec![], has_plan: false };
    dingtalk(st, hook, &[m]).await.map(|_| "钉钉：已送达".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(level: &str, title: &str, id: i64) -> Msg {
        Msg { alert_id: Some(id), level: level.into(), roles: vec!["交易员".into(), "经理".into()], title: title.into(), body: "60 秒无心跳".into(), tags: vec![], has_plan: id == 7 }
    }

    #[test]
    fn markdown_carries_keyword() {
        let (t, x) = dingtalk_markdown("Helm", Some("http://h:8080/"), &[m("紧急", "TRD-03 断线", 7)]);
        assert!(t.contains("Helm") && x.contains("Helm"));
        assert!(x.contains("http://h:8080/#alert/7"));
        assert!(x.contains("http://h:8080/#plan/7"), "带预案的预警有一次批准链接");
        let (t, x) = dingtalk_markdown("Helm", None, &[m("需处理", "a", 1), m("紧急", "b", 2)]);
        assert_eq!(t, "Helm·紧急 等 2 条");
        assert!(x.contains("【Helm】2 条通知"));
    }

    #[test]
    fn sign_matches_reference() {
        // 期望值由钉钉文档的 Python 示例算法（hmac-sha256 → base64 → quote_plus）算出
        let s = dingtalk_sign("SECxxx", 1_700_000_000_000);
        assert_eq!(s, "plK5HYD7pW0AMQz3PBPzNXBlZe9ZIHa2a52gMYB3lHs%3D");
    }
}
