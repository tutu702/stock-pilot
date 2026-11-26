<div align="center">

<a id="top"></a>

# 股小二 · Stock Pilot

**自托管 · A 股个人投资者的智能量化工作台**


[核心功能](#features)　**[快速开始](#quick-start)**　[整体架构](#architecture)　[配置](#config)　[致谢](#acknowledgements)　[许可与数据](#license)

</div>

---

> [!IMPORTANT]
> **股小二面向 A 股个人投资者的本地研究与投研辅助。** 项目走自托管工作台路线，不对标同花顺、通达信等投资及看盘软件，不提供 AI 荐股与涨停预测。行情数据由 TickFlow 上游提供，AI 输出仅供研究参考，不构成投资建议。

---

<a id="features"></a>

## 核心功能

| 模块 | 能力 |
| :--- | :--- |
| **AI 对话** | 按大盘复盘 / 个股分析 / 行业研究 / 策略生成 / 自由提问五个场景开新会话，SSE 流式返回，支持挂载自选股与个股卡片，可随时中止并保留半截内容。 |
| **市场看板** | 上证指数 / 深证成指 / 创业板指 / 科创50 四张指数卡片，全市场涨跌家数、平盘家数、涨停跌停与成交额，板块涨幅榜与个股涨跌幅 / 成交额榜，各接口独立轮询，单块失败不拖垮整页。 |
| **自选股** | 多分组并存，分组统计（平均涨跌、涨跌幅分布），列自定义与列注册表，代码 / 拼音 / 包含三段式搜索，图片 OCR、CSV 与代码文本三种批量导入。 |
| **个股详情** | 日 K 与分时图、实时报价窗口、基本面、十一组关键价位（成交密集区 / 枢轴点 / 前高前低 / 布林带 / Keltner 三档 / ATR 通道 / 缺口 / 斐波那契 / 整数关口）。 |
| **策略引擎** | 策略是磁盘上的 JSON 文档，声明式描述参数、基本过滤、入场 / 出场条件树与打分权重；引擎在全市场日线上求值并给出评分排序，结果按交易日缓存。 |
| **回测** | 走 AKQuant 适配器，按手续费、印花税与滑点撮合，输出净值曲线、回撤、成交明细与持仓汇总，可导出 PDF 报告。 |
| **资讯与消息** | 快讯 / 公告 / 研报三类资讯与关键词订阅，站内通知中心带未读徽标。 |
| **账户与设置** | 注册登录、验证码、找回密码、JWT 轮换；主题、刷新频率、默认自选分组、AI 模型配置（密钥加密落库）与风险声明。 |

<a id="quick-start"></a>

## 快速开始

### Docker Compose（推荐）

一条命令拉起 Postgres + Redis + 后端 + 前端 + nginx：

```bash
docker compose up --build
```

服务只对本机暴露（`127.0.0.1:80` / `:443` / `:5432` / `:6379`），nginx 是唯一对外入口。

| 目标 | 地址 |
| :--- | :--- |
| Web 界面 | <http://localhost> |
| 后端 API | <http://localhost/api/v1> |
| WebSocket 行情 | `ws://localhost/api/v1/ws/market` |

首次启动时后端会引导建表。生产环境请关闭启动自建表，改为显式执行 `make migrate`（见 [数据库](#database)）。

### 源码运行

需要 Rust 1.82+、Node.js 20+、pnpm，以及一个可用的 PostgreSQL 16 与 Redis 7。

```bash
# 1. 后端依赖与配置
cd backend
cp .env.example .env          # 按需修改 DATABASE_URL / REDIS_URL / JWT_SECRET / ENCRYPTION_KEY
cargo run

# 2. 前端（另开一个终端）
cd frontend
cp .env.example .env          # 让 VITE_BACKEND_URL 指向后端的 APP_PORT
pnpm install
pnpm dev
```

前端开发服务器默认 `http://localhost:5173`，并把 `/api` 与 `/api/v1/ws` 代理到 `VITE_BACKEND_URL`。

<a id="database"></a>

### 数据库

整个 schema 是**一个引导文件** [`backend/init_db.sql`](./backend/init_db.sql)，不再拆分成迁移链。

| 环境 | 行为 |
| :--- | :--- |
| 开发 / 测试 | 后端启动时自动应用（幂等），并追加执行 `state.rs` 里的 `SCHEMA_PATCHES`（`ADD COLUMN IF NOT EXISTS`）。 |
| 生产 | 关闭启动自建表，用 `make migrate` 显式应用；`make migrate-status` 查看是否已应用。 |

```bash
export DATABASE_URL=postgres://stock_pilot:stock_pilot@localhost:5432/stock_pilot
make migrate
make migrate-status
```

<a id="architecture"></a>

## 整体架构

```mermaid
flowchart TB
    SPA["浏览器 SPA<br/>看板 · 自选 · 策略 · 回测 · AI 对话"]
    CLI["外部脚本客户端<br/>REST 调用 · SSE 订阅"]
    NGX["nginx 反向代理<br/>TLS 终止 · /api/v1 反代 · WS/SSE 升级 · SPA 静态资源"]
    APP["应用层 · Axum 路由<br/>REST · SSE 事件流 · WS 推送"]

    subgraph CORE["核心领域 · 股小二后端服务"]
        direction LR
        Q1["① 行情服务<br/>快照 · 指数 · 榜单<br/>自选与个股数据"]
        Q2["② 策略与执行<br/>策略引擎 · 条件树求值<br/>回测引擎 · 撮合记账"]
        Q3["③ 会话与事件<br/>AI 流式 SSE · 资讯<br/>站内通知"]
        Q1 -->|快照 · 日线宽表| Q2
        Q2 -->|选股结果 · 回测报告| Q3
    end

    subgraph DATA["存储与数据资产"]
        direction LR
        D1["PostgreSQL 16<br/>行情宽表 · 会话 · 回测"]
        D2["Redis 7<br/>行情快照 · 限流 · 黑名单"]
        D3["策略 JSON 目录<br/>builtin · custom · ai · composite"]
    end

    subgraph EXT["适配与扩展域 · 经 trait 契约接入"]
        direction LR
        E1["数据源适配<br/>MarketSource trait"]
        E2["策略扩展<br/>JSON 文档 · 不执行用户代码"]
        E3["回测引擎适配<br/>BacktestEngine trait"]
        E4["LLM 供应商适配<br/>LlmProvider trait"]
    end

    SPA -->|HTTPS| NGX
    CLI -->|REST / SSE| NGX
    NGX -->|契约访问| APP
    APP -->|数据流向| Q1
    Q3 -->|持久化| DATA
    Q2 -->|trait 契约| EXT

    classDef tier fill:#f5f7fa,stroke:#d4dce7,color:#1b263a
    classDef core fill:#ffffff,stroke:#93afd6,color:#214f8c
    classDef data fill:#ffffff,stroke:#d4dce7,color:#1b263a
    classDef ext fill:#f5f7fa,stroke:#d4dce7,color:#1b263a
    class SPA,CLI,NGX,APP tier
    class Q1,Q2,Q3 core
    class D1,D2,D3 data
    class E1,E2,E3,E4 ext
    style CORE fill:#eef4ff,stroke:#93afd6,color:#214f8c
    style DATA fill:#f5f7fa,stroke:#d4dce7,color:#4d5d74
    style EXT fill:#ffffff,stroke:#6a7a91,stroke-dasharray:5,color:#4d5d74
```

**后端**是 Rust / Axum 单体服务。路由按 `public`（`/health`、`/auth/*`、行情 WebSocket）与 `protected`（其余）两个作用域切分，受保护侧统一挂 JWT 校验与 60 次 / 分钟 / 用户的 Redis 滑动窗口限流。

**数据流**分两条：

- **实时行情** — `jobs/market_sampler.rs` 在交易时段（09:30–11:30 / 13:00–15:00 CST）每 3 秒刷新一次内存 `DashMap<code, Quote>` 与 Redis 快照（`market:snapshot:{code}`，TTL 5s），非交易时段退避到 60 秒。连续 3 次上游失败后共享健康标志翻成 `Degraded`，市场接口返回上次缓存值并标记 `data_source: "degraded"`，前端显示“数据滞后”而不是整页报错。
- **日线与基础资料** — `jobs/daily_sync.rs` 把全市场行情、股本资料与最近 250 根日线写入 Postgres（`daily_bars` / `instrument_profile`），策略的全市场扫描基于本地宽表，不逐只打上游。

**前端**是 React 19 + TypeScript + Vite 单页应用，React Router 6 负责路由，TanStack Query 5 管服务端状态，Zustand 存会话。登录后 SSE 行情流在 `AppShell` 内单点挂载，避免重复连接。

<a id="ai"></a>

## AI 对话

后端对接 **OpenAI 兼容** 接口，供应商、Base URL 与模型名在「设置 → AI 模型」里配置，API Key 用 AES-256-GCM 加密后落库。

`POST /api/v1/ai/conversations/:id/stream` 返回 `text/event-stream`，事件顺序为 `message.start → message.delta* → message.done | error → done`。`POST .../stream/stop` 通过 `CancellationToken` 中止，已生成的部分内容保留并标记为 `error`。

限流分三层：通用 60 次 / 分钟 / 用户，登录 5 次 / 5 分钟 / 邮箱，AI 流式 20 次 / 小时 / 用户 与 100 次 / 天 / 用户。每条助手消息下方固定渲染免责声明“本回答由 AI 生成，仅供参考，不构成投资建议。”

<a id="config"></a>

## 配置

后端读 `backend/.env`（生产读进程环境变量），前端读 `frontend/.env`。

| 变量 | 默认值 | 说明 |
| :--- | :--- | :--- |
| `APP_HOST` / `APP_PORT` | `0.0.0.0` / `8080` | 监听地址 |
| `APP_ENV` | `development` | `production` 时关闭启动自建表并切 JSON 日志 |
| `DATABASE_URL` | — | Postgres 连接串，必填 |
| `DATABASE_MAX_CONNECTIONS` | `20` | 连接池上限 |
| `REDIS_URL` | — | Redis 连接串，必填 |
| `JWT_SECRET` | — | HS256 密钥，**至少 32 字符**，否则启动失败 |
| `JWT_ACCESS_TTL_SECONDS` | `900` | 访问令牌有效期 |
| `JWT_REFRESH_TTL_SECONDS` | `604800` | 刷新令牌有效期 |
| `ENCRYPTION_KEY` | — | 32 字节 hex（64 字符），用于加密用户填写的 API Key |
| `CORS_ALLOWED_ORIGINS` | `http://localhost:5173` | 逗号分隔的允许来源 |
| `TICKFLOW_BASE_URL` / `TICKFLOW_API_KEY` | — | 行情上游 |
| `TICKFLOW_PROXY` | — | 上游 HTTP(S) 代理，直连不通时才需要 |
| `FEATURE_AI` / `FEATURE_BACKTEST` | `true` | 功能开关 |
| `STRATEGY_DIR` | `data/strategies` | 策略文档根目录 |
| `VITE_API_PREFIX` | `/api/v1` | 前端 API 前缀 |
| `VITE_BACKEND_URL` | — | 前端开发服务器的代理目标 |
| `VITE_PORT` | `5173` | 前端开发服务器端口 |

<a id="acknowledgements"></a>

## 致谢


本项目在产品形态与功能规划上参考了 [shy3130/tick-stock-panel](https://github.com/shy3130/tick-stock-panel)。项目构建了完整的 A 股量化工作台形态——看板、选股引擎、回测、监控中心、资讯与 AI 助手——为本项目的功能取舍与交互设计提供了重要参照。

### 第三方声明

- 本项目依赖 [TickFlow](https://tickflow.org/) 提供行情数据，使用前请遵守其服务条款。**本项目非 TickFlow 官方项目。**
- 回测能力参考 AKQuant 引擎的接口形态，默认实现为仓内自带的进程内模拟器。
- 上游项目以 MIT 协议开源，其版权声明与许可证同样以 MIT 为基础。

<a id="license"></a>

## 许可与数据

股小二采用 [MIT 许可](./LICENSE)。分发副本或实质部分须保留原版权声明和许可文本。

本项目仅供学习与量化研究，回测结果不代表未来收益，AI 输出不构成投资建议。使用数据前请阅读供应商条款。

行情数据来自 [TickFlow](https://tickflow.org/)，使用前请阅读其服务条款。
