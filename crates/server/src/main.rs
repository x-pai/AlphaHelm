//! AlphaHelm 服务端（第 1 阶段：看得见）。

mod account;
mod ai;
mod agent_ws;
mod api;
mod api_contract;
mod auth;
mod brand;
mod config;
mod digest;
mod contract;
mod feed;
mod ingest;
mod monitor;
mod notify;
mod py;
mod query;
mod report;
mod state;
mod trade;
mod tradingcal;

use axum::routing::{get, post};
use axum::Router;
use state::{App, AppState, Live};
use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};
use tower_http::services::{ServeDir, ServeFile};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `alphahelm-server health`：容器健康检查（不需要在镜像里装 curl）
    if std::env::args().nth(1).as_deref() == Some("health") {
        let bind = std::env::var("ALPHAHELM_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
        let port = bind.rsplit(':').next().unwrap_or("8080");
        let r = reqwest::Client::builder().no_proxy().timeout(std::time::Duration::from_secs(5)).build()?.get(format!("http://127.0.0.1:{port}/api/health")).send().await;
        match r {
            Ok(r) if r.status().is_success() => std::process::exit(0),
            Ok(r) => {
                eprintln!("不健康：HTTP {} {}", r.status(), r.text().await.unwrap_or_default());
                std::process::exit(1)
            }
            Err(e) => {
                eprintln!("连不上：{e}");
                std::process::exit(1)
            }
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()))
        .init();
    let cfg = config::Config::from_env()?;
    let db = sqlx::postgres::PgPoolOptions::new().max_connections(10).connect(&cfg.database_url).await?;
    sqlx::migrate!("../../migrations").run(&db).await?;
    let (events, _) = broadcast::channel(256);
    let http = reqwest::Client::builder().no_proxy().build()?;
    let bind = cfg.bind.clone();
    let web_dir = cfg.web_dir.clone();
    let st: AppState = Arc::new(App { started_at: chrono::Utc::now(), db, cfg, live: RwLock::new(Live::default()), contracts: RwLock::new(Default::default()), events, agent_tx: RwLock::new(Default::default()), http });
    st.reload_products().await?;
    st.reload_agents().await?;
    contract::reload(&st).await?;
    tradingcal::load(&st).await?;
    auth::seed_admin(&st).await?;
    notify::spawn(st.clone());
    monitor::spawn(st.clone());
    feed::spawn(st.clone());

    let api = Router::new()
        .route("/health", get(api::health))
        .route("/about", get(api::about))
        .route("/login", post(api::login))
        .route("/logout", post(api::logout))
        .route("/me", get(api::me))
        .route("/me/password", post(api::change_password))
        .route("/overview", get(api::overview))
        .route("/events", get(api::events))
        .route("/products", post(api::create_product))
        .route("/products/{code}", get(api::product).put(api::update_product))
        .route("/notify/test", post(api::notify_test))
        .route("/clients", get(api_contract::clients).post(api_contract::create_client))
        .route("/clients/{code}", get(api_contract::client).put(api_contract::update_client))
        .route("/clients/{code}/evidence", post(api_contract::add_evidence))
        .route("/products/{code}/contract", get(api_contract::contract_of))
        .route("/products/{code}/objective", post(api_contract::set_objective))
        .route("/products/{code}/sign/preview", post(api_contract::sign_preview))
        .route("/products/{code}/sign", post(api_contract::sign))
        .route("/products/{code}/mandate", post(api_contract::add_mandate))
        .route("/products/{code}/check", post(api_contract::pre_check))
        .route("/alerts/{id}/mute", post(api_contract::mute_alert))
        .route("/trade/preview", post(trade::preview))
        .route("/trade/confirm", post(trade::confirm))
        .route("/decisions", get(trade::decisions))
        .route("/decisions/{code}", get(trade::decision))
        .route("/decisions/{code}/release", post(trade::release))
        .route("/decisions/{code}/review", post(trade::review))
        .route("/decisions/{code}/cancel", post(trade::cancel_decision))
        .route("/decisions/{code}/retro", get(trade::review_view).post(trade::add_review))
        .route("/decisions/{code}/close", post(trade::close_decision))
        .route("/orders/{id}/cancel", post(trade::cancel_order))
        .route("/orders/{id}/redispatch", post(trade::redispatch))
        .route("/products/{code}/attribute", post(trade::attribute))
        .route("/models", get(trade::models).post(trade::save_model))
        .route("/products/{code}/fees", post(account::set_fees))
        .route("/products/{code}/flows", post(account::add_flow))
        .route("/products/{code}/valuation", post(account::import_valuation).layer(axum::extract::DefaultBodyLimit::max(8 * 1024 * 1024)))
        .route("/products/{code}/accounting", get(account::accounting))
        .route("/recon/{id}/explain", post(account::explain_recon))
        .route("/products/{code}/dividend", post(account::dividend))
        .route("/products/{code}/valuation/self", post(account::self_now))
        .route("/query", get(query::run))
        .route("/digest/preview", get(digest::preview))
        .route("/digest/send", post(digest::send_now))
        .route("/ai/status", get(ai::status))
        .route("/ai/switch", post(ai::switch))
        .route("/ai/explain", post(ai::explain))
        .route("/ai/draft", post(ai::draft))
        .route("/ai/review", post(ai::review))
        .route("/ai/extract", post(ai::extract))
        .route("/ai/command", post(ai::command))
        .route("/reports", get(report::list))
        .route("/reports/generate", post(report::generate))
        .route("/brand", get(brand::get).put(brand::put))
        .route("/reports/export", get(report::export))
        .route("/reports/{id}", get(report::get).put(report::save_view))
        .route("/reports/{id}/check", post(report::check))
        .route("/reports/{id}/send", post(report::send))
        .route("/reports/{id}/html", get(report::html))
        .route("/products/{code}/model", axum::routing::put(trade::set_follow))
        .route("/notify/status", get(api::notify_status))
        .route("/agents", get(api::agents).post(api::create_agent))
        .route("/agents/{code}", get(api::agent))
        .route("/agents/{code}/token", post(api::rotate_agent_token))
        .route("/securities/{code}", get(api::security))
        .route("/search", get(api::search))
        .route("/alerts/{id}", get(api::alert_detail))
        .route("/alerts/{id}/claim", post(api::claim_alert))
        .route("/alerts/{id}/close", post(api::close_alert))
        .route("/users", get(api::users).post(api::create_user))
        .route("/users/{id}", axum::routing::put(api::update_user))
        .route("/audit", get(api::audit_list));
    let spa = ServeDir::new(&web_dir).not_found_service(ServeFile::new(format!("{web_dir}/index.html")));
    let app = Router::new()
        .nest("/api", api)
        .route("/agent/ws", get(agent_ws::handler))
        .fallback_service(spa)
        .with_state(st);
    tracing::info!("AlphaHelm 服务端监听 http://{bind}");
    axum::serve(tokio::net::TcpListener::bind(&bind).await?, app).await?;
    Ok(())
}
