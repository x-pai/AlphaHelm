<p align="center"><img src="web/public/logo.svg" width="80" alt="私募多产品投资管理系统"></p>

<h1 align="center">私募多产品投资管理系统</h1>

<p align="center"><b>看得见 · 守得住 · 做得到 · 算得准 · 说得清</b></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-2453a6" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/Rust-1.95-18212f" alt="Rust 1.95">
  <img src="https://img.shields.io/badge/React-18-18212f" alt="React 18">
  <img src="https://img.shields.io/badge/PostgreSQL-16-18212f" alt="PostgreSQL 16">
  <img src="https://img.shields.io/badge/deploy-Docker-18212f" alt="Docker">
</p>

<p align="center">为同时管理多只产品的私募基金管理人设计：每只产品的持仓、约定、交易、估值和报告在一个系统里，<br>每只产品都守在自己的约定以内。</p>

---

## 为什么

产品一多，管理人每天面对的是几台交易机、几份合同、几张估值表和一沓要写的报告。哪只产品偏离了约定、哪笔指令没有执行到位、给投资者的数字和托管能不能对上，往往要靠人记、靠表格对。

这个系统把这些事放在一处：数据以券商和托管为准，系统负责盯、负责算、负责留痕，人负责判断和确认。

## 功能

**看得见**：每只产品此刻的状态
- 交易机上的 C 端每 3 秒上报资金、持仓、委托，行情实时估值
- C 端断线、账户掉线、行情中断即时预警，推送钉钉，按时限逐级升级

**守得住**：不越过约定
- 投资者适当性、产品目标、Mandate 条款，按版本生效
- 交易前检查、盘中风控；问题消失后系统核验关闭，规则类预警不能人工关掉

**做得到**：决策在每只产品落地
- 一个决策按各产品的约定分配，预览、确认、分级审批（减风险先做后审，放行需风控）
- 服务端签名指令，60 秒有效；交易员在通达信里逐笔确认，系统跟踪成交与执行质量

**算得准**：每一分钱对得上
- 托管估值表导入（CSV、XLSX），持仓、资金、托管三方核对
- 份额批次、管理费与托管费、高水位业绩报酬、分红；没有估值表时自算净值

**说得清**：向投资者交代
- 月报按月生成并冻结数字，经理补写观点，合规用语检查通过才能发送
- 管理人名称、logo、登记编号在「设置 → 品牌」里配置
- 可选 AI 助理协助解释、起草与审查，每个数字都核对来源

## 截图

以下截图全部使用虚构的示例数据。

**总览**：所有产品的资产、约定状态和待处理预警一屏看完

![总览](docs/images/overview.png)

**产品详情**：持仓、约定、执行和估值都在一页

![产品详情](docs/images/product.png)

**交易预览**：一个决策按产品分配，逐只检查约定，确认后才下发

![交易预览](docs/images/trade.png)

**客户月报**：数字由系统生成并冻结，经理补写观点，合规检查通过才能发送

![客户月报](docs/images/report.png)

设计原则：
- **券商为准**：持仓和资金以券商上报为准，不另记一套账。
- **人工确认**：所有下单都要交易员在通达信里确认，系统不会自动成交。
- **留痕**：关键操作进审计日志，报告数字生成后冻结。

## 快速开始

需要 Docker。

```bash
git clone https://github.com/x-pai/AlphaHelm.git && cd AlphaHelm
cp .env.example .env        # 至少填 POSTGRES_PASSWORD、ALPHAHELM_ADMIN_PASSWORD；有域名再填 DOMAIN、ACME_EMAIL
docker compose -f docker-compose.prod.yml up -d --build
```

打开 `http://服务器地址`（填了域名则是 `https://域名`），用 `admin` 和 `.env` 里的管理员密码登录。之后：

1. 在「设置 → C 端」新建 C 端，记下令牌。
2. 在交易机上安装 C 端（Windows 用 `deploy/agent/` 的安装包），或者在服务器上用容器托管（`--profile agent`）。
3. 在「设置 → 产品」里建产品，填资金账号，挂到对应的 C 端。

完整步骤见 [部署文档](docs/60-部署.md)。

## 配置

都写在 `.env` 里，完整列表和说明见 [.env.example](.env.example)。

| 变量 | 必填 | 说明 |
|---|---|---|
| `POSTGRES_PASSWORD`、`ALPHAHELM_ADMIN_PASSWORD` | 是 | 数据库密码；首次启动时创建管理员 admin |
| `DOMAIN`、`ACME_EMAIL` | 否 | 填了就自动签发和续期 HTTPS 证书 |
| `FUYAO_API_KEY` | 否 | 行情和交易日历；不填时按成本价估值、按工作日推算交易日 |
| `DINGTALK_WEBHOOK`、`DINGTALK_KEYWORD` | 否 | 钉钉群机器人推送 |
| `AI_BASE_URL`、`AI_API_KEY`、`AI_MODEL` | 否 | AI 助理（OpenAI 兼容接口）；不填则不显示 |

## 开发

需要 Rust 1.95+、Node 24 + pnpm、Docker。

```bash
docker compose up -d db                          # PostgreSQL
cd web && pnpm install && pnpm build && cd ..     # 网页，服务端托管 web/dist
ALPHAHELM_ADMIN_PASSWORD=... cargo run -p alphahelm-server   # http://127.0.0.1:8080
```

| 目录 | 内容 |
|---|---|
| `crates/core` | 金额、风控规则、指令分配、业绩、估值、合规检查、交易日历。纯函数，不连数据库 |
| `crates/server` | 服务端（axum、sqlx），每秒一轮预警监控，同时托管网页 |
| `crates/agent` | C 端：读通达信接口桥、上报、执行签名指令；附带模拟接口桥用于开发 |
| `web/` | 网页（React、TypeScript、Vite） |
| `migrations/` | 数据库迁移，服务端启动时自动执行 |
| `deploy/` | nginx、证书、备份、看门狗、Windows C 端安装包 |

没有真实交易机也能跑：模拟接口桥、模拟 C 端和全套示例数据（全部虚构）见 [第 1 阶段实施](docs/10-第1阶段实施.md)。

```bash
cargo test --workspace                           # 单元测试
ALPHAHELM_E2E_DATABASE_URL=postgres://alphahelm:alphahelm@127.0.0.1:5432/postgres \
  cargo test --workspace                         # 加上端到端测试（约 80 秒）
cd web && pnpm typecheck
```

## 文档

| | |
|---|---|
| [系统设计](docs/00-系统设计.md) | 目标、角色、数据模型、各阶段范围 |
| [看得见](docs/10-第1阶段实施.md) · [守得住](docs/20-第2阶段实施.md) · [做得到](docs/30-第3阶段实施.md) · [算得准](docs/40-第4阶段实施.md) · [说得清](docs/50-第5阶段实施.md) | 五个阶段的实施记录 |
| [部署](docs/60-部署.md) | Docker 部署、证书、C 端安装与托管、备份、监控 |
| [通达信接口实测](docs/reference/tdx/实测记录.md) | 接口桥各方法的实测结果与限制 |

## 安全

- 仓库里没有密钥，示例数据全部虚构。密钥只放在 `.env`、`.dev/` 或交易机的环境变量里。
- 发现安全问题请私下联系维护者，不要公开提 issue。

## 免责声明

本项目是投资管理的辅助工具，不构成投资建议。使用者应自行确认系统的计算结果、风控规则和对外材料符合所适用的法律法规和监管要求，并对交易和对外披露承担责任。

## 开源协议

[GNU Affero General Public License v3.0](LICENSE)。

你可以自由使用、修改和分发本项目。如果你修改后通过网络向他人提供服务，需要按协议向这些用户提供修改后的源代码：登录页有「源代码」链接，部署修改版时把 `.env` 里的 `ALPHAHELM_SOURCE_URL` 设成你的仓库地址。

项目代号 AlphaHelm。
