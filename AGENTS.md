# AI 开发入口

修改、调试或审查本仓库前，先读根目录的 [`README.md`](README.md)（产品定位、部署方式、功能范围、配置项）。本文件是**代码契约**：说明改动时必须遵守的硬性约束，以及去哪里找现行实现。

所有契约都在代码里，下面列出的文件路径就是契约来源。不要根据设计意图虚构尚不存在的 API、字段或脚本。

同时遵守以下规则：

- 先理解调用链和现有测试，再进行修改。
- 保持实现简单、改动范围最小，不处理无关问题。
- 不覆盖工作区已有修改，不虚构测试或审查结果。
- 以实际验证结果作为完成标准；跑不了的测试要说明原因，不要假装通过。

---

## 1. 仓库结构

```
backend/      Rust / Axum 单体服务（src/{routes,services,adapters,models,middleware,jobs}/）
  init_db.sql   唯一的 schema 引导文件
  data/strategies/{builtin,custom,ai,composite}/  策略 JSON 文档
  tests/        集成测试，全部 #[ignore]
frontend/     React 19 + TypeScript + Vite 单页应用
  src/{pages,components,api,hooks,lib,styles,auth}/
  src/styles/tokens.css   设计 token 唯一来源
  docs/design-system.md   设计系统规范
nginx/        反向代理与自签证书脚本
docker-compose.yml  PG + Redis + 后端 + 前端 + nginx
Makefile      全部开发命令入口
```

后端分层是固定的，不要跨层调用：

```
routes  →  services  →  adapters  →  外部依赖
             ↓
          models / repositories（数据契约与 SQL）
```

路由层只做校验与序列化；业务逻辑在 `services/`；外部依赖（TickFlow、LLM、AKQuant）一律包在 `adapters/` 的 trait 后面，调用方只依赖 trait。

---

## 2. 按任务找现行契约

| 要改什么 | 去哪读 | 注意 |
| :--- | :--- | :--- |
| 新增 / 修改接口 | `backend/src/routes/`、`backend/src/routes/api_v1.rs` | 路由按 `public` / `protected` 两个作用域切分，见下文第 3 节 |
| 行情接入与降级 | `backend/src/adapters/tickflow.rs`、`backend/src/jobs/market_sampler.rs`、`backend/src/services/market.rs` | 符号格式桥接、健康状态、采样节奏都在这里 |
| 策略引擎与因子 | `backend/src/services/strategy/` | `types` 文档格式 · `factors` 因子注册表 · `eval` 条件树 · `filters` 基线 · `scoring` 打分 · `registry` 加载 |
| 回测 | `backend/src/adapters/akquant.rs`、`backend/src/services/backtest.rs` | 引擎契约是 `BacktestEngine` trait，路由与服务层不感知具体引擎 |
| AI 对话与流式 | `backend/src/services/ai.rs`、`backend/src/adapters/llm.rs`、`backend/src/routes/ai.rs` | SSE 事件顺序、限流预算、免责声明是硬约定 |
| 认证与账户 | `backend/src/services/auth.rs`、`backend/src/middleware/auth.rs`、`backend/src/services/crypto.rs` | JWT 轮换、黑名单、bcrypt、AES-256-GCM |
| 数据库结构 | `backend/init_db.sql`、`backend/src/state.rs` 的 `SCHEMA_PATCHES` | 见下文第 4 节 |
| 前端页面 | `frontend/src/pages/`、`frontend/src/App.tsx` | 路由表与守卫在 `App.tsx`，认证表面统一挂 `AppShell` |
| 前端数据请求 | `frontend/src/api/` | 一律走 `api/client.ts`，见下文第 5 节 |
| 样式与配色 | `frontend/src/styles/tokens.css`、`frontend/docs/design-system.md` | 见下文第 5 节 |
| 架构图 | README.md 的 `mermaid` 代码块 | 架构分层变动时同步更新图与文字说明 |
| 部署 | `docker-compose.yml`、`nginx/nginx.conf`、`Makefile` | `make help` 是命令索引 |

---

## 3. 后端硬性约束

### public 与 protected 的边界

`routes/api_v1.rs` 把 `/health`、`/auth/*`、行情 WebSocket 放在 `public`（不挂 JWT 与限流），其余放在 `protected`（挂 JWT 校验 + 60 次 / 分钟 / 用户的 Redis 滑动窗口限流）。

限流**故意不挂在 `/api/v1` 作用域**——注册和健康检查必须廉价且匿名。新增公开端点要显式放进 `public`，不要给 `public` 挂限流，也不要把业务端点挪进 `public`。

限流预算分层，不要互相覆盖：

| 层 | 预算 | 位置 |
| :--- | :--- | :--- |
| 通用 | 60 / 分钟 / 用户 | `middleware/rate_limit.rs` |
| 登录 | 5 / 5 分钟 / 邮箱 | `services/auth.rs` |
| AI 流式 | 20 / 小时 / 用户、100 / 天 / 用户 | `services/ai.rs` |

### 错误码是契约

`backend/src/error.rs` 的 `AppError` 同时决定 HTTP 状态码和稳定的 `code` 字符串（如 `upstream.tickflow` → 502，`validation.required` → 400）。前端按 `code` 分支处理。新增错误类型时必须同时补 `code()` 映射与 `error.rs` 里那条断言 code 与状态码对应关系的测试。

上游 TickFlow 的失败统一映射成 `AppError::UpstreamTickflow`，不要在调用点自行拼装 502。

### 行情符号格式只在适配器里桥接

项目内部用 `SH600519` / `SZ000001`，TickFlow SDK 用 `600519.SH` / `000001.SZ`。双向转换封装在 `adapters/tickflow.rs` 的 `to_sdk_symbol` / `from_sdk_symbol`，**不要把 SDK 格式泄漏到 `services/` 或 `models/`**。

市场时间统一是 CST（`models::market::CST`），不要在业务代码里混用本地时区。

### 降级不是错误

采样器连续 3 次上游失败后把共享的 `AtomicMarketHealth` 翻成 `Degraded`。市场路由此时返回**上次缓存值**并带 `data_source: "degraded"`，前端显示"数据滞后"。新增行情读取路径时要沿用这个语义，不要在上游异常时直接返回 5xx 让整页变空。

### Redis 键名

行情快照是 `market:snapshot:{code}`（TTL 5s）。新增缓存键请沿用 `域:子域:标识` 的三段式，不要散落裸键。

### 配置与密钥

新增环境变量必须三处同步：

1. `backend/src/config.rs` 的 `AppConfig`（含读取与校验）
2. `backend/.env.example`
3. `README.md` 的配置项表

`JWT_SECRET` 少于 32 字符、`ENCRYPTION_KEY` 不是 64 位 hex，`AppConfig::from_env()` 会直接失败——这是有意的，改动时不要放宽。用户填写的第三方 API Key 一律用 `crypto.rs` 的 AES-256-GCM 加密后落库，**禁止明文存盘**。

### 二进制入口

`src/bin/ingest_news.rs` 是第二个二进制，所以 `Cargo.toml` 里设了 `default-run = "stock-pilot"`。直接 `cargo run` 起服务；`cargo run --bin ingest_news -- --file <path>` 灌新闻数据。

---

## 4. 数据库变更

整个 schema 是**一个文件** `backend/init_db.sql`，不再拆分迁移链。

| 场景 | 做法 |
| :--- | :--- |
| 新增表 / 索引 | 改 `backend/init_db.sql`，同时在 `state.rs` 的 `SCHEMA_PATCHES` 里补一条幂等的 `ADD COLUMN IF NOT EXISTS`（或 `CREATE ... IF NOT EXISTS`），覆盖已存在的开发库。 |
| 新增列 | 上面两处都改。`init_db.sql` 给全新库，`SCHEMA_PATCHES` 给老库。 |
| 生产环境 | `APP_ENV=production` 时后端**不**自动建表也不打补丁，由运维执行 `make migrate`（幂等，`users` 表已存在就跳过）。 |

`SCHEMA_PATCHES` 的执行规则：**失败只记日志，不阻塞启动**。它用 `crate::sql::split_statements` 按美元引用（`$$`）感知的切分器拆分语句——朴素的 `split(';')` 会把 `CREATE FUNCTION` 的 PL/pgSQL 体切碎。改这段逻辑时，`state.rs` 里的切分测试必须仍然通过。

---

## 5. 前端硬性约束

### 只用 token，不写死色值和像素

所有样式消费 `frontend/src/styles/tokens.css` 的 token，不允许在组件 CSS 里硬编码 hex / px。新增颜色或尺寸先加 token，再引用。

### A 股配色：红涨绿跌

`--up` / `--up-bg` / `--up-strong` 与 `--down` / `--down-bg` / `--down-strong` 是权威来源。**代码里不允许出现 `greenup`、`reddown`、`text-red-`、`text-green-` 这类语义倒置的写法**——`frontend/src/test/tokens.test.ts` 会做对比度与配色断言。写涨跌相关 UI 前先看该文件的断言。

### 走统一 API 客户端

所有请求经 `frontend/src/api/client.ts`：它负责加 `VITE_API_PREFIX` 前缀、注入 Bearer token、解析错误信封，并在 401 时广播 `AUTH_LOGOUT_EVENT` 强制登出。**不要在组件里直接调 `fetch`**——绕过它就会漏掉 token 注入与 401 登出处理。

### 行情 SSE 只挂一次

`useQuoteStream` 在 `App.tsx` 的 `QuoteStreamMount` 里单点挂载，且必须位于 `ProtectedRoute` 内（服务端要求 JWT）。不要在页面组件里再挂一个，否则会重复连接。

### 路由与守卫

路由表在 `frontend/src/App.tsx`。`/login`、`/register`、`/forgot-password` 与错误页不带 `AppShell`；`/risk` 是全屏风险声明页；其余页面统一走 `ProtectedRoute → RiskGate → QuoteStreamMount → AppShell`。新增页面按语义选挂载位置。

---

## 6. 策略引擎约定

策略是**磁盘上的声明式 JSON 文档**，不是代码。引擎只求值条件树，**不执行任何用户提供的代码**。

- 新增策略：在 `backend/data/strategies/<source>/` 放一个 JSON 文件。`source` 取 `builtin` / `custom` / `ai` / `composite`。注册表在启动时从磁盘重建，也可 `POST /api/v1/strategies/reload` 热重载。
- **单个文件加载失败只记为加载错误**（`Registry::load_errors`），不能拖垮其它策略。新增解析逻辑要保证这一点。
- 文档字段以 `services/strategy/types.rs` 的 `StrategyDefinition` 为准；参数既支持数组形态也支持 `id → spec` 映射形态，`normalize_params` 会归一化。
- 新增因子要在 `services/strategy/factors.rs` 的 `REGISTRY` 注册。`resolve()` 支持三种写法：基名（`rsi`）、紧凑后缀（`rsi14`、`ma20`）、下划线后缀（`vol_ratio_5_20`、`ma_bias_20`）。注册项要声明 `param_order` 与 `warmup`，否则紧凑写法解析不出来。
- 用户参数覆盖存在 `strategy_overrides`，选股结果缓存存在 `strategy_cache`（主键 `user_id, strategy_id, trade_date`）。改动结果结构时注意缓存里的旧行。

---

## 7. 测试与验证

| 范围 | 命令 | 前置条件 |
| :--- | :--- | :--- |
| 后端单元 | `cd backend && cargo test --lib` | 无外部依赖 |
| 后端集成 | `cd backend && cargo test --test <name> -- --ignored --nocapture` | 活的 Postgres + Redis |
| 后端 lint | `cd backend && cargo fmt && cargo clippy --all-targets -- -D warnings` | — |
| 前端单测 | `cd frontend && pnpm test` | Node 20 / 22 |
| 前端 lint | `cd frontend && pnpm lint` | — |
| 前端构建 | `cd frontend && pnpm build` | `tsc --noEmit` 通过 |

注意事项：

- `backend/tests/*.rs` 里的集成测试全部标了 `#[ignore]`，**默认不随 `cargo test` 运行**，需要显式 `-- --ignored`。它们会真的建用户、写库，跑之前先确认 `DATABASE_URL` 指向测试库。
- `adapters::tickflow` 里有两个代理连通性测试会在本机 bind 端口，受限沙箱里会因 `PermissionDenied` 失败——这是环境限制，不是代码缺陷。
- **前端测试请用 Node 20 / 22。** Node 26 暴露了实验性的全局 `localStorage`，会遮蔽 jsdom 的实现，所有涉及 `localStorage` 的用例会报 `Cannot read properties of undefined`。
- `frontend/.env.example` 里的 `VITE_PORT=5174` 与 `vite.config.ts` 的默认 `5173` 不一致，`VITE_BACKEND_URL` 示例端口 `3702` 也与 `backend/.env.example` 的 `APP_PORT=8080` 不一致。改端口时以实际跑的进程为准，两处示例目前只是占位。
- 视觉回归用 `cd frontend && pnpm visual`，基线在 `frontend/tests/visual/baselines/`（已被 gitignore，靠 `pnpm visual:update` 重新生成）。

---

## 8. 完成标准

一次改动在交付前必须满足：

1. `cargo fmt` + `cargo clippy --all-targets -- -D warnings` 无告警；`cargo test --lib` 通过。
2. `pnpm lint` 与 `pnpm build` 通过；改到前端逻辑时补上 `src/test/` 下的用例。
3. 新增接口有对应的路由探针测试（见第 3 节）。
4. 改到 schema 时 `init_db.sql` 与 `SCHEMA_PATCHES` 同步。
5. 改到环境变量时 `config.rs`、`.env.example`、`README.md` 三处同步。
6. 在交付说明里写清楚**实际跑过什么、结果如何**；没跑的要写清原因。
