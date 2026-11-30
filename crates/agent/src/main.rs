//! AlphaHelm C 端 Agent。
//!
//! - `run`：连接通达信接口桥和服务端，上报资产、持仓、委托，发送心跳；收到服务端签名的下单指令时调用 `order_stock(notify=1)`，由交易员在通达信里确认。
//! - `mock-bridge`：模拟接口桥，用于开发、测试和演示断线（全部数据虚构）。

mod bridge;
mod mock;
mod runner;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "alphahelm-agent", version, about = "AlphaHelm C 端 Agent")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 运行 C 端：读取配置，连接接口桥和服务端
    Run {
        #[arg(long, default_value = "agent.toml")]
        config: String,
        /// C 端令牌（服务端新建 C 端时生成）；只从环境变量或命令行传入，不写进配置文件
        #[arg(long, env = "ALPHAHELM_AGENT_TOKEN", hide_env_values = true)]
        token: String,
    },
    /// 启动模拟接口桥
    MockBridge {
        #[arg(long, default_value = "fixtures/mock-bridge.json")]
        scenario: String,
        #[arg(long, default_value = "127.0.0.1:17710")]
        listen: String,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    match Cli::parse().cmd {
        Cmd::Run { config, token } => {
            let cfg = runner::Config::load(&config)?;
            runner::run(cfg, token).await
        }
        Cmd::MockBridge { scenario, listen } => mock::serve(&scenario, &listen).await,
    }
}
