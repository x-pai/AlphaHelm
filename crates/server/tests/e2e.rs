//! 端到端集成测试：真实启动 服务端 + 模拟接口桥 + C 端 三个进程，用一个临时数据库，走通
//! 「上报（持仓、现金以券商为准）→ 成交后持仓跟随 → 委托成交量滞后时持仓仍正确 → 断线预警（有未完成委托为紧急）
//!  → 恢复后核验关闭 → 接口桥失联预警 → 恢复 → 快照只追加」。
//!
//! 需要一个 PostgreSQL（`docker compose up -d`），通过环境变量给出有建库权限的连接：
//!   ALPHAHELM_E2E_DATABASE_URL=postgres://alphahelm:alphahelm@127.0.0.1:5432/postgres cargo test -p alphahelm-server --test e2e
//! 没有设置时跳过。测试会新建并在结束时删除 `alphahelm_e2e_<进程号>` 库。

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const ACCOUNT: &str = "880010000101";
const ADMIN_PW: &str = "e2e-admin-password";

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn urlencode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn agent_bin() -> PathBuf {
    let server = PathBuf::from(env!("CARGO_BIN_EXE_alphahelm-server"));
    let p = server.with_file_name(format!("alphahelm-agent{}", std::env::consts::EXE_SUFFIX));
    // 总是构建一次（已是最新时很快），避免用到旧的 C 端和模拟接口桥
    let ok = Command::new(env!("CARGO")).args(["build", "-p", "alphahelm-agent"]).current_dir(root()).status().unwrap().success();
    assert!(ok && p.exists(), "构建 alphahelm-agent 失败");
    p
}

fn log_file(dir: &Path, name: &str) -> Stdio {
    Stdio::from(std::fs::File::create(dir.join(format!("{name}.log"))).unwrap())
}

struct Client {
    base: String,
    http: reqwest::Client,
    cookie: String,
}

impl Client {
    async fn get(&self, path: &str) -> Value {
        let r = self.http.get(format!("{}/api{path}", self.base)).header("cookie", &self.cookie).send().await.unwrap();
        let s = r.status();
        let v: Value = r.json().await.unwrap();
        assert!(s.is_success(), "GET {path} → {s}: {v}");
        v
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self.http.post(format!("{}/api{path}", self.base)).header("cookie", &self.cookie).json(&body).send().await.unwrap();
        let s = r.status().as_u16();
        (s, r.json().await.unwrap_or(Value::Null))
    }
    async fn ok(&self, path: &str, body: Value) -> Value {
        let (s, v) = self.post(path, body).await;
        assert!((200..300).contains(&s), "POST {path} → {s}: {v}");
        v
    }
}

/// 反复检查直到条件成立；超时则带上最后一次的数据失败。
async fn wait_for<F, Fut>(what: &str, secs: u64, mut f: F) -> Value
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = (bool, Value)>,
{
    let t0 = Instant::now();
    loop {
        let (ok, v) = f().await;
        if ok {
            return v;
        }
        if t0.elapsed() > Duration::from_secs(secs) {
            panic!("等待超时（{secs} 秒）：{what}\n最后一次数据：{v:#}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

fn alerts_of<'a>(p: &'a Value, rule: &str) -> Vec<&'a Value> {
    p["alerts"].as_array().unwrap().iter().filter(|a| a["rule"] == rule).collect()
}


#[tokio::test(flavor = "multi_thread")]
async fn report_ledger_alerts_recovery() {
    let Ok(admin_url) = std::env::var("ALPHAHELM_E2E_DATABASE_URL") else {
        eprintln!("跳过：未设置 ALPHAHELM_E2E_DATABASE_URL");
        return;
    };
    let dbname = format!("alphahelm_e2e_{}", std::process::id());
    let admin = sqlx::PgPool::connect(&admin_url).await.expect("连接 PostgreSQL 失败");
    sqlx::query(&format!("DROP DATABASE IF EXISTS {dbname}")).execute(&admin).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {dbname}")).execute(&admin).await.unwrap();
    let db_url = match admin_url.rsplit_once('/') {
        Some((head, _)) => format!("{head}/{dbname}"),
        None => panic!("连接串格式不对"),
    };

    let tmp = std::env::temp_dir().join(&dbname);
    std::fs::create_dir_all(&tmp).unwrap();
    let (sp, bp) = (free_port(), free_port());
    let agent = agent_bin();

    // ---------- 模拟模型（OpenAI 兼容）：主模型 bad 一律失败，备用模型 good 按任务返回固定内容 ----------
    let lp = free_port();
    {
        use axum::{routing::post, Json as AJ, Router};
        async fn chat(AJ(b): AJ<Value>) -> axum::response::Response {
            use axum::response::IntoResponse;
            if b["model"] == "bad" {
                return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, AJ(json!({"error": {"message": "模拟故障"}}))).into_response();
            }
            let u = b["messages"][1]["content"].as_str().unwrap_or("");
            let text = if u.contains("解释这条预警") {
                "持仓超过 Mandate 上限，系统已按预案算出卖出建议，建议先认领再查看预案。".to_string()
            } else if u.contains("管理人观点") && u.contains("起草") {
                "本月组合收益 12.34%，我们保证收益，下月继续持有。".to_string()
            } else if u.contains("抽取客户投资目标") {
                r#"{"target_return": 6, "term_end": "2029-12-31", "max_drawdown": 10, "cash_needs": [], "dividend_pref": "现金"}"#.to_string()
            } else if u.contains("翻译成下面三种指令") {
                "减仓 T01 10%".to_string()
            } else {
                "未发现问题".to_string()
            };
            AJ(json!({"choices": [{"message": {"content": text}}], "usage": {"total_tokens": 100}})).into_response()
        }
        let app = Router::new().route("/v1/chat/completions", post(chat));
        let l = tokio::net::TcpListener::bind(format!("127.0.0.1:{lp}")).await.unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    }

    // ---------- 服务端（阈值调小，便于测试） ----------
    let server = Proc(
        Command::new(env!("CARGO_BIN_EXE_alphahelm-server"))
            .current_dir(root())
            .env("DATABASE_URL", &db_url)
            .env("ALPHAHELM_BIND", format!("127.0.0.1:{sp}"))
            .env("ALPHAHELM_ADMIN_PASSWORD", ADMIN_PW)
            .env("FUYAO_API_KEY", "")
            .env("DINGTALK_WEBHOOK", "")
            .env("APPRISE_URL", "")
            .env("AI_BASE_URL", format!("http://127.0.0.1:{lp}/v1"))
            .env("AI_MODEL", "bad")
            .env("AI_MODEL_BACKUP", "good")
            .env_remove("AI_PRIVATE")
            .env_remove("ALPHAHELM_PUBLIC_URL")
            .envs([("T_STALE", "3"), ("T_OFFLINE", "6"), ("T_BRIDGE_DOWN", "3"), ("T_REPORT_DELAY", "8"), ("T_REPORT_DELAY_HARD", "30"), ("T_UNCONFIRMED", "4"), ("T_UNCONFIRMED_ESCALATE", "8"), ("T_EXPIRE_HM", "23:59"), ("T_SLOW_HM", "23:59"), ("T_LATE_HM", "23:59")])
            .stdout(log_file(&tmp, "server"))
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap()
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("http://127.0.0.1:{sp}");
    let t0 = Instant::now();
    let login = loop {
        if let Ok(r) = http.post(format!("{base}/api/login")).json(&json!({"username": "admin", "password": ADMIN_PW})).send().await {
            break r;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "服务端没有启动，日志：{}", tmp.display());
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert!(login.status().is_success(), "登录失败");
    let cookie = login.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let c = Client { base, http: http.clone(), cookie };

    // ---------- 建 C 端和产品 ----------
    let token = c.ok("/agents", json!({"code": "E2E-01", "name": "测试交易机"})).await["token"].as_str().unwrap().to_string();
    c.ok("/products", json!({"code": "T01", "name": "测试产品", "kind": "一对一", "holder": "测试", "fund_account": ACCOUNT, "agent_code": "E2E-01"})).await;

    // ---------- 模拟接口桥 + C 端 ----------
    let bridge = Proc(
        Command::new(&agent)
            .args(["mock-bridge", "--scenario", "fixtures/mock-bridge-a.json", "--listen", &format!("127.0.0.1:{bp}")])
            .current_dir(root())
            .stdout(log_file(&tmp, "bridge"))
            .spawn()
            .unwrap()
    );
    let cfg = tmp.join("agent.toml");
    std::fs::write(
        &cfg,
        format!("agent = \"E2E-01\"\nserver = \"ws://127.0.0.1:{sp}/agent/ws\"\nbridge = \"http://127.0.0.1:{bp}/\"\naccounts = [\"{ACCOUNT}\"]\nreport_ms = 500\nheartbeat_ms = 1000\n"),
    )
    .unwrap();
    let start_agent = || {
        Proc(
            Command::new(&agent).args(["run", "--config", cfg.to_str().unwrap()]).env("ALPHAHELM_AGENT_TOKEN", &token).stdout(log_file(&tmp, "agent")).spawn().unwrap()
        )
    };
    let mut agent_proc = Some(start_agent());
    let control = |body: Value| {
        let http = http.clone();
        async move {
            let r = http.post(format!("http://127.0.0.1:{bp}/_control")).json(&body).send().await.unwrap();
            assert!(r.status().is_success());
        }
    };
    let product = || c.get("/products/T01");

    let qty = |p: &Value, code: &str| -> i64 { p["holdings"].as_array().unwrap().iter().find(|h| h["code"] == code).map_or(0, |h| h["qty"].as_i64().unwrap()) };
    let dec = |v: &Value| -> f64 { v.as_str().unwrap_or("0").parse().unwrap() };

    // 1. 第一次上报：持仓、现金直接来自券商；资产 = 现金 + 现价 × 持仓
    let p = wait_for("上报到达，持仓显示券商数据", 30, || async {
        let p = product().await;
        (p["summary"]["data_state"] == "实时" && qty(&p, "601398.SH") == 800_000, p)
    })
    .await;
    let s = &p["summary"];
    let mv: f64 = p["holdings"].as_array().unwrap().iter().map(|h| dec(&h["market_value"])).sum();
    assert!((dec(&s["asset"]) - dec(&s["cash"]) - mv).abs() < 0.05, "资产应为现金加市值：{s}");

    // 1b. C 端随账户信息上报证券资料：总股本（模拟接口桥为 100 亿股）、当日涨跌停价
    let sec = wait_for("证券资料上报", 20, || async {
        let v = c.get("/securities/601398.SH").await;
        (v["total_shares"].as_i64() == Some(10_000_000_000) && v["limits"]["zt"].is_string(), v)
    })
    .await;
    assert!(sec["held_pct"].is_string());

    // 2. 挂单成交（每秒 100 股）：持仓跟随券商变化，委托状态最终为「全部成交」(3)
    control(json!({"place": {"account": ACCOUNT, "code": "601398.SH", "side": "买入", "vol": 300, "price": "7.30"}})).await;
    wait_for("持仓增加 300 股、委托全部成交", 30, || async {
        let p = product().await;
        let done = p["orders"].as_array().unwrap().iter().any(|o| o["code"] == "601398.SH" && o["status"] == "3" && o["open"] == false);
        (qty(&p, "601398.SH") == 800_300 && done, p)
    })
    .await;

    // 2b. 实测现象：委托列表的成交量不更新。持仓仍按券商显示，不因委托滞后而出错
    control(json!({"stale_orders": true})).await;
    control(json!({"place": {"account": ACCOUNT, "code": "601398.SH", "side": "买入", "vol": 200, "price": "7.30"}})).await;
    wait_for("委托滞后时持仓仍按券商更新", 30, || async {
        let p = product().await;
        let lagging = p["orders"].as_array().unwrap().iter().any(|o| o["code"] == "601398.SH" && o["status"] == "1" && o["filled_vol"] == 0);
        (qty(&p, "601398.SH") == 800_500 && lagging, p)
    })
    .await;
    control(json!({"stale_orders": false})).await;

    // 3. 有未完成委托时断线：紧急
    control(json!({"place": {"account": ACCOUNT, "code": "600036.SH", "side": "卖出", "vol": 1000, "price": "39.20"}})).await;
    wait_for("委托出现在上报里", 15, || async {
        let p = product().await;
        (p["orders"].as_array().unwrap().iter().any(|o| o["code"] == "600036.SH" && o["open"] == true), p)
    })
    .await;
    drop(agent_proc.take());
    let p = wait_for("断线预警（紧急）", 30, || async {
        let p = product().await;
        (alerts_of(&p, "conn.agent_offline").iter().any(|a| a["status"] == "打开" && a["level"] == "紧急"), p)
    })
    .await;
    let offline_id = alerts_of(&p, "conn.agent_offline")[0]["id"].as_i64().unwrap();

    // 4. 恢复：预警核验关闭；断线期间的成交在恢复后的上报里体现
    agent_proc = Some(start_agent());
    wait_for("断线预警核验关闭、卖出 1000 股后的持仓", 40, || async {
        let p = product().await;
        let closed = alerts_of(&p, "conn.agent_offline").iter().any(|a| a["id"] == offline_id && a["status"] == "已关闭");
        (closed && qty(&p, "600036.SH") == 99_000, p)
    })
    .await;
    let detail = c.get(&format!("/alerts/{offline_id}")).await;
    let actions: Vec<&str> = detail["log"].as_array().unwrap().iter().map(|l| l["action"].as_str().unwrap()).collect();
    assert!(actions.contains(&"触发") && actions.contains(&"核验关闭"), "预警日志：{actions:?}");

    // 5. 接口桥失联 → 预警；恢复 → 核验关闭
    control(json!({"down": true})).await;
    wait_for("接口桥失联预警", 30, || async {
        let p = product().await;
        (alerts_of(&p, "conn.bridge_down").iter().any(|a| a["status"] == "打开"), p)
    })
    .await;
    control(json!({"down": false})).await;
    wait_for("接口桥失联预警核验关闭", 30, || async {
        let p = product().await;
        (!alerts_of(&p, "conn.bridge_down").is_empty() && alerts_of(&p, "conn.bridge_down").iter().all(|a| a["status"] == "已关闭"), p)
    })
    .await;

    // ---------- 第 2 阶段：守得住 ----------
    // 7. 签约检查：缺目标、缺证据、没有 Mandate 时不能签约
    let r = c.http.put(format!("{}/api/products/T01", c.base)).header("cookie", &c.cookie).json(&json!({"risk_level": "R3"})).send().await.unwrap();
    assert!(r.status().is_success());
    c.ok("/clients", json!({"code": "E01", "name": "测试客户", "kind": "个人", "risk_level": "C4"})).await;
    let (s, v) = c.post("/products/T01/sign", json!({"client": "E01"})).await;
    assert!(s >= 400 && v["error"].as_str().unwrap().contains("目标"), "缺项应拦截签约：{v}");
    let obj = json!({"target_return": "6", "term_end": "2029-12-31", "max_drawdown": "10", "cash_needs": [], "dividend_pref": "现金"});
    c.ok("/products/T01/objective", json!({"client": "E01", "objective": obj})).await;
    for k in ["风险测评", "资产证明", "合同", "双录", "冷静期确认"] {
        c.ok("/clients/E01/evidence", json!({"kind": k, "date": "2026-11-01", "expires_on": if k == "风险测评" { json!("2027-11-01") } else { Value::Null }, "ref": "测试"})).await;
    }
    let pv = c.ok("/products/T01/sign/preview", json!({"client": "E01"})).await;
    assert_eq!(pv["ok"], false, "还没有 Mandate：{pv}");

    // 8. Mandate：单票上限 30%（禁止级，预案卖到 95%）。601398 约占 31%，立即越界 → 紧急，附卖出建议
    let rules = json!([{"id": "single", "type": "single_max", "limit": "30", "level": "禁止", "plan": {"kind": "trim"}, "source": "测试合同 12.3"},
                      {"id": "st", "type": "forbid_st", "level": "禁止", "plan": {"kind": "sell_all"}}]);
    let (s, _) = c.post("/products/T01/mandate", json!({"rules": rules, "note": ""})).await;
    assert!(s >= 400, "Mandate 必须写说明");
    c.ok("/products/T01/mandate", json!({"rules": rules, "note": "测试录入"})).await;
    let pv = c.ok("/products/T01/sign/preview", json!({"client": "E01"})).await;
    assert_eq!(pv["ok"], true, "补齐后应能签约：{pv}");
    c.ok("/products/T01/sign", json!({"client": "E01"})).await;
    let p = wait_for("单票越界紧急预警", 20, || async {
        let p = product().await;
        (alerts_of(&p, "risk.limit").iter().any(|a| a["status"] == "打开" && a["level"] == "紧急" && a["subject"] == "single:601398.SH"), p)
    })
    .await;
    let a = alerts_of(&p, "risk.limit").into_iter().find(|a| a["status"] == "打开").unwrap().clone();
    let sell = &a["detail"]["suggestion"][0];
    assert_eq!(sell["code"], "601398.SH");
    let sell_qty = sell["qty"].as_i64().unwrap();
    assert!(sell_qty > 0 && sell_qty % 100 == 0, "建议卖出数量应为整手：{sell}");
    assert_eq!(a["detail"]["mandate_version"], 1);
    // 紧急预警不能静默
    let (s, _) = c.post(&format!("/alerts/{}/mute", a["id"]), json!({"hours": 1, "reason": "测试"})).await;
    assert!(s >= 400, "紧急预警不能静默");

    // 9. 事前检查：再买 601398 → 禁止
    let ck = c.ok("/products/T01/check", json!({"code": "601398.SH", "side": "买入", "qty": 1000, "price": "7.30"})).await;
    assert_eq!(ck["result"], "禁止", "{ck}");

    // 10. 按建议卖出（模拟接口桥每秒成交 100 股，这里一次挂单）→ 越界消失 → 核验关闭
    control(json!({"place": {"account": ACCOUNT, "code": "601398.SH", "side": "卖出", "vol": sell_qty, "price": "7.20"}})).await;
    control(json!({"fast": true})).await;
    wait_for("卖出后单票预警核验关闭", 60, || async {
        let p = product().await;
        (alerts_of(&p, "risk.limit").iter().all(|x| x["status"] == "已关闭"), p)
    })
    .await;

    // 11. 签约后修改目标 → 约定变更未落实；Mandate 新版本 → 关闭
    let obj2 = json!({"target_return": "8", "term_end": "2029-12-31", "max_drawdown": "15", "cash_needs": [], "dividend_pref": "现金"});
    tokio::time::sleep(Duration::from_millis(1100)).await;
    c.ok("/products/T01/objective", json!({"client": "E01", "objective": obj2})).await;
    wait_for("约定变更预警", 20, || async {
        let p = product().await;
        (alerts_of(&p, "mandate.stale").iter().any(|a| a["status"] == "打开"), p)
    })
    .await;
    c.ok("/products/T01/mandate", json!({"rules": rules, "note": "目标调整后复核，规则不变"})).await;
    wait_for("约定变更预警关闭", 20, || async {
        let p = product().await;
        (alerts_of(&p, "mandate.stale").iter().all(|a| a["status"] == "已关闭"), p)
    })
    .await;

    // ---------- 第 3 阶段：做得到 ----------
    c.ok("/users", json!({"username": "risk1", "display_name": "测试风控", "role": "风控", "password": "risk-password-1"})).await;
    let rl = http.post(format!("{}/api/login", c.base)).json(&json!({"username": "risk1", "password": "risk-password-1"})).send().await.unwrap();
    let risk = Client { base: c.base.clone(), http: http.clone(), cookie: rl.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string() };
    let trade = |kind: &str, instruction: &str, target: Value| {
        let body = json!({"kind": kind, "instruction": instruction, "items": [{"product": "T01", "target": target}]});
        let c = &c;
        async move {
            let pv = c.ok("/trade/preview", body).await;
            let (s, _) = c.post("/trade/confirm", json!({"preview_id": pv["preview_id"], "confirm_code": "0000x", "reason": "测试"})).await;
            assert!(s >= 400, "确认码不对应拒绝");
            let r = c.ok("/trade/confirm", json!({"preview_id": pv["preview_id"], "confirm_code": pv["confirm_code"], "reason": "测试决策理由"})).await;
            (pv, r["decision"].as_str().unwrap().to_string())
        }
    };
    let decision = |code: String| {
        let c = &c;
        async move { c.get(&format!("/decisions/{code}")).await }
    };

    // 12. 降风险快道：减仓 10% → 经理确认即下发 → 通达信确认（模拟 2 秒后）→ 成交 → 风控事后复核
    let (pv, d1) = trade("减仓", "减仓 T01 10%", json!({"kind": "reduce", "pct": "10"})).await;
    assert_eq!(pv["reduces_risk"], true);
    assert!(pv["plans"][0]["orders"].as_array().unwrap().len() >= 3, "{pv}");
    let d = wait_for("减仓订单全部成交", 40, || async {
        let d = decision(d1.clone()).await;
        (d["progress"]["pct"] == "100.0" || d["progress"]["pct"] == "100", d)
    })
    .await;
    assert!(d["orders"].as_array().unwrap().iter().all(|o| o["status"] == "全部成交" && o["wtbh"].is_string()), "{d}");
    assert!(d["events"].as_array().unwrap().iter().any(|e| e["action"] == "待交易员确认"));
    let (s, _) = c.post(&format!("/decisions/{d1}/review"), json!({"note": "经理不能复核"})).await;
    assert!(s >= 400, "只有风控可以复核");
    wait_for("风控复核待办", 10, || async {
        let o = risk.get("/overview").await;
        (o["alerts"].as_array().unwrap().iter().any(|a| a["rule"] == "exec.review"), o)
    })
    .await;
    risk.ok(&format!("/decisions/{d1}/review"), json!({"note": "减仓合理"})).await;
    wait_for("复核后待办关闭", 10, || async {
        let o = risk.get("/overview").await;
        (!o["alerts"].as_array().unwrap().iter().any(|a| a["rule"] == "exec.review"), o)
    })
    .await;

    // 13. 被拒：作废后预警关闭
    control(json!({"reject_next": "可用资金不足（模拟）"})).await;
    let (_, d2) = trade("卖出", "卖出 600900.SH T01", json!({"kind": "sell_code", "code": "600900.SH"})).await;
    let p = wait_for("被拒预警", 20, || async {
        let p = product().await;
        (alerts_of(&p, "exec.rejected").iter().any(|a| a["status"] == "打开"), p)
    })
    .await;
    let oid = p["trade_orders"].as_array().unwrap().iter().find(|o| o["status"] == "被拒").unwrap()["id"].as_i64().unwrap();
    c.ok(&format!("/orders/{oid}/cancel"), json!({"note": "知道了"})).await;
    wait_for("被拒预警关闭", 10, || async {
        let p = product().await;
        (alerts_of(&p, "exec.rejected").iter().all(|a| a["status"] == "已关闭"), p)
    })
    .await;
    // 结束决策：要写原因；结束后状态为「已结束」
    let (s, _) = c.post(&format!("/decisions/{d2}/close"), json!({"note": ""})).await;
    assert!(s >= 400, "结束决策要写原因");
    c.ok(&format!("/decisions/{d2}/close"), json!({"note": "测试：券商拒单，放弃"})).await;
    assert_eq!(decision(d2.clone()).await["decision"]["status"], "已结束");

    // 14. 通达信里迟迟不确认 → 未确认预警；确认后成交、预警关闭
    control(json!({"auto_confirm": false})).await;
    let (_, d3) = trade("卖出", "卖出 600900.SH T01", json!({"kind": "sell_code", "code": "600900.SH"})).await;
    wait_for("未确认预警", 20, || async {
        let p = product().await;
        (alerts_of(&p, "exec.unconfirmed").iter().any(|a| a["status"] == "打开"), p)
    })
    .await;
    control(json!({"confirm": true, "auto_confirm": true})).await;
    wait_for("确认后成交、未确认预警关闭", 30, || async {
        let p = product().await;
        let d = decision(d3.clone()).await;
        (alerts_of(&p, "exec.unconfirmed").iter().all(|a| a["status"] == "已关闭") && d["progress"]["open"] == 0, d)
    })
    .await;

    // 15. C 端断线：订单暂存（降风险为紧急）→ 恢复后重新下发 → 成交
    drop(agent_proc.take());
    wait_for("C 端断线", 30, || async {
        let o = c.get("/overview").await;
        (o["agents"][0]["online"] == false, o)
    })
    .await;
    let (_, d4) = trade("卖出", "卖出 600036.SH T01", json!({"kind": "sell_code", "code": "600036.SH"})).await;
    let p = wait_for("暂存预警（紧急）", 20, || async {
        let p = product().await;
        (alerts_of(&p, "exec.held").iter().any(|a| a["status"] == "打开" && a["level"] == "紧急"), p)
    })
    .await;
    let oid = p["trade_orders"].as_array().unwrap().iter().find(|o| o["status"] == "暂存").unwrap()["id"].as_i64().unwrap();
    agent_proc = Some(start_agent());
    wait_for("C 端恢复", 30, || async {
        let o = c.get("/overview").await;
        (o["agents"][0]["online"] == true, o)
    })
    .await;
    c.ok(&format!("/orders/{oid}/redispatch"), json!({})).await;
    wait_for("重新下发后成交", 40, || async {
        let d = decision(d4.clone()).await;
        (d["progress"]["open"] == 0 && d["orders"][0]["status"] == "全部成交", d)
    })
    .await;
    assert_eq!(qty(&product().await, "600036.SH"), 0, "已全部卖出");

    // 16. 模型组合：新建模型 → 委托跟随 → 调仓到模型 → 成交后偏离不超过 3 个点
    let (s, _) = c.post("/models", json!({"code": "S1", "name": "测试模型", "weights": {"601398.SH": "120"}, "note": "x"})).await;
    assert!(s >= 400, "合计超过 100% 应拒绝");
    c.ok("/models", json!({"code": "S1", "name": "测试模型", "weights": {"601398.SH": "25"}, "note": "首版"})).await;
    let r = c.http.put(format!("{}/api/products/T01/model", c.base)).header("cookie", &c.cookie).json(&json!({"model": "S1"})).send().await.unwrap();
    assert!(r.status().is_success());
    let w = json!({"kind": "weights", "weights": {"601398.SH": "25"}});
    let (pv, d5) = trade("模型调仓", "调仓 S1", w).await;
    assert!(!pv["plans"][0]["orders"].as_array().unwrap().is_empty(), "应生成调仓订单：{pv}");
    wait_for("调仓到模型完成", 40, || async {
        let d = decision(d5.clone()).await;
        (d["progress"]["open"] == 0, d)
    })
    .await;
    let drift = wait_for("偏离不超过 3 个点", 20, || async {
        let k = c.get("/products/T01/contract").await;
        let d: f64 = k["follow"]["drift"].as_str().unwrap_or("99").parse().unwrap();
        (d <= 3.0, k["follow"].clone())
    })
    .await;
    assert_eq!(drift["model"], "S1");

    // ---------- 第 4 阶段：算得准 ----------
    // 17. 费率、认购 → 份额批次
    c.ok("/products/T01/fees", json!({"mgmt_rate": "0.015", "custody_rate": "0.0005", "perf_rate": "0.2", "perf_months": [12], "note": "测试"})).await;
    c.ok("/products/T01/flows", json!({"client": "E01", "kind": "认购", "confirm_on": "2026-01-05", "units": "10000000", "amount": "10000000", "nav": "1.0000", "ref": "测试认购"})).await;

    // 18. 估值表：按当前券商持仓生成（与券商一致）→ 预览 → 确认 → 无差异
    let p = product().await;
    let cash: rust_decimal::Decimal = p["summary"]["cash"].as_str().unwrap().parse().unwrap();
    let mut mv = rust_decimal::Decimal::ZERO;
    let mut lines = String::new();
    for h in p["holdings"].as_array().unwrap() {
        let code = h["code"].as_str().unwrap();
        let m: rust_decimal::Decimal = h["market_value"].as_str().unwrap().parse().unwrap();
        mv += m;
        lines += &format!("11020101{},{},{},,{},{}\n", &code[..6], code, h["qty"], m, m);
    }
    let units = rust_decimal::Decimal::from(10_000_000);
    let nav = ((cash + mv) / units).round_dp(4);
    let net = (nav * units).round_dp(2);
    let today = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Shanghai).format("%Y-%m-%d").to_string();
    let csv = |lines: &str| format!("测试私募基金估值表\n估值日期：{today}\n科目代码,科目名称,数量,单位成本,成本-本币,市值-本币\n1002,银行存款,,,{cash},{cash}\n{lines},资产净值,,,,{net}\n,实收资本,{units},,,{units}\n,今日单位净值,,,,{nav}\n");
    use base64::Engine;
    let b64 = |s: String| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
    let pv = c.ok("/products/T01/valuation", json!({"file_name": "测试估值表.csv", "content": b64(csv(&lines))})).await;
    assert_eq!(pv["preview"]["units"].as_str().unwrap().parse::<rust_decimal::Decimal>().unwrap(), units);
    assert!(pv.get("ok").is_none(), "预览不入库");
    let r = c.ok("/products/T01/valuation", json!({"file_name": "测试估值表.csv", "content": b64(csv(&lines)), "confirm": true})).await;
    assert_eq!(r["diffs"], 0, "与券商一致时没有差异：{r}");

    // 19. 故意改错一行数量 → 核对差异预警 → 写明原因 → 关闭
    let bad_lines = lines.replacen(&format!(",{},", p["holdings"][0]["qty"]), &format!(",{},", p["holdings"][0]["qty"].as_i64().unwrap() + 100), 1);
    let r = c.ok("/products/T01/valuation", json!({"file_name": "测试估值表-2.csv", "content": b64(csv(&bad_lines)), "confirm": true})).await;
    assert_eq!(r["diffs"], 1, "{r}");
    wait_for("核对差异预警", 20, || async {
        let p = product().await;
        (alerts_of(&p, "recon.diff").iter().any(|a| a["status"] == "打开"), p)
    })
    .await;
    let acc = c.get("/products/T01/accounting").await;
    let rid = acc["recon"].as_array().unwrap().iter().find(|x| x["status"] == "待查").unwrap()["id"].as_i64().unwrap();
    c.ok(&format!("/recon/{rid}/explain"), json!({"note": "测试：托管行录入错误，已联系更正"})).await;
    wait_for("核对差异预警关闭", 20, || async {
        let p = product().await;
        (alerts_of(&p, "recon.diff").iter().all(|a| a["status"] == "已关闭"), p)
    })
    .await;

    // 20. 赚得怎么样：托管净值、客户实得
    let acc = c.get("/products/T01/accounting").await;
    assert_eq!(acc["latest"]["nav"].as_str().unwrap().parse::<rust_decimal::Decimal>().unwrap(), nav);
    let cl = &acc["clients"][0];
    assert_eq!(cl["client"], "E01");
    let dec = |v: &Value| -> rust_decimal::Decimal { v.as_str().unwrap_or("0").parse().unwrap() };
    assert_eq!(dec(&cl["result"]["invested"]), units);
    assert_eq!(cl["result"]["value"].as_str().unwrap().parse::<rust_decimal::Decimal>().unwrap(), (units * nav).round_dp(2));

    // 21. 分红：每份 0.1（不超过净值 − 1），客户偏好现金 → 现金分红；高水位扣减
    let (s, _) = c.post("/products/T01/dividend", json!({"per_unit": nav.to_string(), "date": today})).await;
    assert!(s >= 400, "超过可分配应拒绝");
    let pv = c.ok("/products/T01/dividend", json!({"per_unit": "0.1", "date": today})).await;
    assert_eq!(pv["preview"]["shares"][0]["mode"], "现金");
    assert_eq!(dec(&pv["preview"]["cash_need"]), rust_decimal::Decimal::from(1_000_000));
    c.ok("/products/T01/dividend", json!({"per_unit": "0.1", "date": today, "confirm": true})).await;
    let acc = c.get("/products/T01/accounting").await;
    assert_eq!(dec(&acc["lots"][0]["hwm"]), rust_decimal::Decimal::new(9, 1), "高水位扣减每份分红");
    assert!(acc["flows"].as_array().unwrap().iter().any(|f| f["kind"] == "现金分红" && dec(&f["amount"]) == rust_decimal::Decimal::from(1_000_000)));

    // ---------- 第 5 阶段：说得清 ----------
    // 22. 没有估值表时的替代：自算净值（券商数据 − 计提费用）÷ 份额批次；同一天托管优先
    let sv = c.ok("/products/T01/valuation/self", json!({})).await;
    let self_nav = dec(&sv["valuation"]["nav"]);
    assert!(((self_nav - nav) / nav).abs() < rust_decimal::Decimal::new(5, 3), "自算 {self_nav} 与托管 {nav} 应接近");
    assert_eq!(sv["valuation"]["detail"]["units_from"], "份额批次");
    let acc = c.get("/products/T01/accounting").await;
    assert_eq!(acc["latest"]["source"], "托管", "同一天托管优先");

    // 23. 复盘：判断（决策时价格 → 现价）与落地（完成率）；经理记录结论
    let rv = c.get(&format!("/decisions/{d1}/retro")).await;
    assert!(rv["judgement"].as_array().unwrap().len() >= 3, "{rv}");
    assert_eq!(dec(&rv["execution"]["pct"]), rust_decimal::Decimal::from(100));
    c.ok(&format!("/decisions/{d1}/retro"), json!({"verdict": "对", "lesson": "测试：降风险及时"})).await;
    assert_eq!(c.get(&format!("/decisions/{d1}/retro")).await["reviews"][0]["verdict"], "对");

    // 24. 月报：生成初稿 → 经理观点含禁用词，合规不通过、不能发送 → 修改后发送；可打印页面含风险提示
    let period = chrono::Utc::now().with_timezone(&chrono_tz::Asia::Shanghai).format("%Y-%m").to_string();
    let g = c.ok("/reports/generate", json!({"period": period})).await;
    assert_eq!(g["made"], 1);
    let rid = c.get(&format!("/reports?period={period}")).await[0]["id"].as_i64().unwrap();
    let rep = c.get(&format!("/reports/{rid}")).await;
    assert_eq!(rep["data"]["client"]["code"], "E01");
    assert_eq!(rep["data"]["nav"]["source"], "托管", "{}", rep["data"]);
    assert!(rep["data"]["since_inception"].is_null(), "只有一个净值点时不算区间统计");
    assert!(!rep["data"]["holdings"]["top"].as_array().unwrap().is_empty(), "持仓取自托管估值表：{}", rep["data"]["holdings"]);
    let put = |body: Value| {
        let c = &c;
        async move { assert!(c.http.put(format!("{}/api/reports/{rid}", c.base)).header("cookie", &c.cookie).json(&body).send().await.unwrap().status().is_success()) }
    };
    put(json!({"view_text": "本月稳健，我们保证收益。"})).await;
    let ck = c.ok(&format!("/reports/{rid}/check"), json!({})).await;
    assert_eq!(ck["ok"], false);
    let (s, _) = c.post(&format!("/reports/{rid}/send"), json!({"via": "邮件"})).await;
    assert!(s >= 400, "合规不通过不能发送");
    put(json!({"view_text": "本月以控制回撤为主，下月维持现有仓位。"})).await;
    c.ok(&format!("/reports/{rid}/send"), json!({"via": "邮件"})).await;
    let html = c.http.get(format!("{}/api/reports/{rid}/html", c.base)).header("cookie", &c.cookie).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("风险提示") && html.contains("不承诺"), "可打印页面应含风险提示");

    // 25. 助理：主模型失败自动切备用；起草里编造的数字被标为未核实、禁用词被合规检查拦下；抽取、翻译指令；关闭后其他功能照常
    let s0 = c.get("/ai/status").await;
    assert_eq!(s0["enabled"], true);
    let aid = product().await["alerts"][0]["id"].as_i64().unwrap();
    let ex = c.ok("/ai/explain", json!({"alert_id": aid})).await;
    assert_eq!(ex["model"], "good", "主模型失败应切到备用");
    let dr = c.ok("/ai/draft", json!({"report_id": rid})).await;
    assert!(dr["unverified"].as_array().unwrap().iter().any(|n| n == "12.34"), "编造的数字应标为未核实：{dr}");
    assert!(dr["checks"].as_array().unwrap().iter().any(|x| x["ok"] == false), "禁用词应被合规检查拦下");
    let et = c.ok("/ai/extract", json!({"text": "客户希望年化 6% 左右，最多能承受 10% 的回撤，2029 年 12 月 31 日到期，没有用钱计划，分红拿现金。"})).await;
    assert_eq!(et["fields"]["target_return"], 6);
    assert!(et["unverified"].as_array().unwrap().is_empty(), "{et}");
    let cm = c.ok("/ai/command", json!({"text": "把 T01 减一成仓位"})).await;
    assert_eq!(cm["command"], "减仓 T01 10%");
    let pool = sqlx::PgPool::connect(&db_url).await.unwrap();
    let runs: (i64, i64) = sqlx::query_as("SELECT count(*) FILTER (WHERE error IS NOT NULL), count(*) FILTER (WHERE output IS NOT NULL) FROM ai_run").fetch_one(&pool).await.unwrap();
    assert!(runs.0 >= 4 && runs.1 >= 4, "每次调用都应有记录（含主模型失败）：{runs:?}");
    let leaked: bool = sqlx::query_scalar("SELECT bool_or(input LIKE '%测试客户%' OR input LIKE '%880010000101%') FROM ai_run").fetch_one(&pool).await.unwrap();
    assert!(!leaked, "非私有部署不应发送客户姓名，任何时候都不应发送资金账号");
    pool.close().await;
    c.ok("/ai/switch", json!({"on": false})).await;
    let (s, _) = c.post("/ai/explain", json!({"alert_id": aid})).await;
    assert_eq!(s, 503, "关闭后助理不可用");
    assert!(product().await["summary"]["code"] == "T01", "关闭助理后其他功能照常");
    c.ok("/ai/switch", json!({"on": true})).await;

    // 26. 账号安全：连续输错 5 次锁定（输对也进不去）→ 经理解锁 → 自己改密码（太短被拒；改后旧密码失效）
    let login = |u: &str, p: &str| {
        let http = http.clone();
        let url = format!("{}/api/login", c.base);
        let body = json!({"username": u, "password": p});
        async move { http.post(url).json(&body).send().await.unwrap() }
    };
    for _ in 0..5 {
        assert_eq!(login("risk1", "wrong-password").await.status(), 401);
    }
    let r = login("risk1", "risk-password-1").await;
    assert_eq!(r.status(), 401);
    assert!(r.text().await.unwrap().contains("锁定"), "第 5 次后应锁定");
    let rid1 = c.get("/users").await.as_array().unwrap().iter().find(|u| u["username"] == "risk1").unwrap()["id"].as_i64().unwrap();
    assert!(c.http.put(format!("{}/api/users/{rid1}", c.base)).header("cookie", &c.cookie).json(&json!({"unlock": true})).send().await.unwrap().status().is_success());
    let r = login("risk1", "risk-password-1").await;
    assert!(r.status().is_success(), "解锁后可以登录");
    let ck = r.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let rc = Client { base: c.base.clone(), http: http.clone(), cookie: ck };
    let (s, _) = rc.post("/me/password", json!({"old": "risk-password-1", "new": "short"})).await;
    assert!(s >= 400, "新密码太短应拒绝");
    let r = rc.http.post(format!("{}/api/me/password", rc.base)).header("cookie", &rc.cookie).json(&json!({"old": "risk-password-1", "new": "risk-password-2026"})).send().await.unwrap();
    assert!(r.status().is_success());
    assert_eq!(login("risk1", "risk-password-1").await.status(), 401, "旧密码失效");
    assert!(login("risk1", "risk-password-2026").await.status().is_success());

    // 27. 输入框的「查」与收盘报预览、托管估值新鲜度
    let q = |s: &str| {
        let c = &c;
        let s = s.to_string();
        async move { c.get(&format!("/query?q={}", urlencode(&s))).await }
    };
    let acc_rows = q("E2E-01 的账户").await;
    assert_eq!(acc_rows["rows"][0]["go"][1], "T01", "{acc_rows}");
    assert_eq!(q("S1 的委托").await["rows"].as_array().unwrap().len(), 1);
    assert!(q("执行不到位").await["rows"].is_array());
    let (s, _) = c.post("/query", json!({})).await;
    assert!(s >= 400);
    let dg = c.get(&format!("/digest/preview?kind={}", urlencode("收盘报"))).await;
    assert!(dg["text"].as_str().unwrap().contains("今日决策"), "{dg}");
    assert_eq!(c.get("/overview").await["custody"]["products"], 1);

    // 6. 快照只追加：数据库层禁止修改和删除
    let pool = sqlx::PgPool::connect(&db_url).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM snapshot").fetch_one(&pool).await.unwrap();
    assert!(n > 0, "数据变化时应追加快照");
    assert!(sqlx::query("UPDATE snapshot SET content_hash = ''").execute(&pool).await.is_err(), "快照应禁止 UPDATE");
    assert!(sqlx::query("DELETE FROM snapshot").execute(&pool).await.is_err(), "快照应禁止 DELETE");
    pool.close().await;

    // ---------- 清理 ----------
    drop(agent_proc);
    drop(bridge);
    drop(server);
    sqlx::query(&format!("DROP DATABASE IF EXISTS {dbname} WITH (FORCE)")).execute(&admin).await.unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}
