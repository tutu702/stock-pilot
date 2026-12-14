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
| **策略引擎（`.py` 载体）** | `backend/src/services/strategy/` | `pyparse` 受限 Python 词法器 · `loader` `.py` → 声明契约 + 安全闸门（+`policy_summary()` 供提示词复用） · `code` 写入链路（**写-验-撤**） · `ai_gen` AI 生成六道闸 · `publish` 发布人审闸门 · `panel` **长面板**与逐日掩码 · `types` 契约与 `ExecutionBackend` · `factors` 因子注册表 · `eval` 条件树（**遗留 JSON 后端**） · `filters` 基线 · `scoring` 打分 · `registry` 加载（**同时认 `.json` 与 `.py`**） |
| **信号库（系统级资产）** | `backend/src/services/strategy/signal.rs`、`backend/src/routes/signals.rs`、`backend/data/signals/builtin/*.json` | 定义是 §6.4 的 **Polars 表达式文本**（由 `services/expr/` 编译），在面板上求值成 `csg_*` 列后随面板下发给 Python 侧；组合语义（入场 AND / 出场 OR）在 **Rust 侧**落地。内置信号是**文件**、用户信号落 `signal_defs`（`(user_id, signal_id)` 唯一）；可写字段清单只有一份（`signal::FIELDS` → `GET /signals/options`） |
| **策略 Python 运行时** | `backend/src/adapters/strategy_runtime.rs`、`backend/strategy_runtime/` | Rust 侧 trait `StrategyRuntime` + **子进程**实现（一次求值一个进程，进程就是沙箱边界）；Python 侧 `runtime.py` 是**第二道 AST 闸门** + 掩码求值。**失败一律 502 `upstream.strategy_runtime`，不许降级成空结果** |
| **跨宿主一致性校验** | `backend/src/services/factor/consistency.rs` | 两个 Polars 实现（Rust crate `0.49.1` / Python 包 `1.44.1`）**逐元素比对**（容差 `1e-9`）：Rust 侧走生产路径（`expr::compile` + `materialize_compiled`），Python 侧按 `op=consistency` 用同一批输入重算。**算子词表是封闭的**（两侧各一份，必须同步）；**跑不了 ≠ 跑过**（运行时不可用 → 502）。差异即**阻止发布** |
| **因子平台（Polars）** | `backend/src/services/factor/` | `spec` 契约（`FactorSpec`）· `registry` 内置目录与 id 解析 · `panel` 长表面板 · `cache` 内容寻址的键 / 编码 / Redis 单列 · `materialize` 分趟物化与缓存 · `store` 用户因子生命周期（状态机 fail-closed）· `stats` **纯统计内核**（NW t / BH-FDR / `erfc`）· `validate` **纯检验内核**（Rank IC / 分层 / 多空）· `report` 检验编排 + 落库 · `task` 检验异步任务队列。**分组求值规则见第 3 节** |
| **表达式内核（Polars 子集）** | `backend/src/services/expr/` | `parser` 词法/语法 → AST · `compile` AST → `polars::prelude::Expr` + 语义检查 · `errors` 16 个 E 码（`E001`…`E016`）。**只服务因子公式/信号库/overlay；策略 `.py` 不走这里** |
| 回测 | `backend/src/services/backtest/`（`engine` 契约 · `data` 装载 · `candidates` 候选 · `rules` 涨跌停与费用 · `task` worker · `flight` 任务编排（取消 / 单飞）· `metrics` 复算 · `engine_run` 编排 · `spec` 证据链 · `audit` 前视审计）、`backend/src/adapters/akquant.rs`（AKQuant sidecar 适配器） | 引擎契约 `BacktestEngine` 定义在**业务层** `services/backtest/engine.rs`（方案 §8.1），路由与服务层不感知具体引擎；**唯一实现**是 `adapters/akquant.rs`（内置合成游走内核已删） |
| **参数优化 / 样本外** | `backend/src/services/backtest/optimize.rs`（**纯内核**：分折 / 稳健分 / 高原判据 / 收敛度 / 参数漂移）· `optimize_run.rs`（**编排**：真跑 N 次回测）· `optimize_store.rs`（**内存结果**，TTL 5 分钟） | 内核零 async / 零 IO（能单测钉死）；结果**不落** `backtest_reports`（只存内存 + 导出 CSV）；任务行进 `backtest_tasks`（`kind` 区分）；主目标白名单与退化目标的拒绝见下文 |
| AI 对话与流式 | `backend/src/services/ai.rs`、`backend/src/adapters/llm.rs`、`backend/src/routes/ai.rs` | SSE 事件顺序、限流预算、免责声明是硬约定 |
| 认证与账户 | `backend/src/services/auth.rs`、`backend/src/middleware/auth.rs`、`backend/src/services/crypto.rs` | JWT 轮换、黑名单、bcrypt、AES-256-GCM |
| 数据库结构 | `backend/init_db.sql`、`backend/src/state.rs` 的 `SCHEMA_PATCHES` | 见下文第 4 节 |
| 前端页面 | `frontend/src/pages/`、`frontend/src/App.tsx` | 路由表与守卫在 `App.tsx`，认证表面统一挂 `AppShell`。因子页 `pages/Factors.tsx`（三 tab：检验 / 因子库 / 编辑器）+ `components/factor/` |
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

### 换手率：上游不给 ⇒ 本地流通股本推导

★ **上游快照（扶摇 / TickFlow）既不带换手率也不带股本** —— `Quote.turnover_pct`
  永远是 `None`（SDK 的 `turnover_rate` 字段上游没填）。换手率只能由**本地
  `instrument_profile.float_shares`** 推导：
  `换手率 = 成交量(手) × 10000 / 流通股本(股)`（`models::market::turnover_pct_of`）。

**三条硬约定**：

1. **口径只有一处**：`models::market::derive_turnover_pct` 是唯一的推导入口
   （上游给了就**以上游为准**）。市场看板（`services/market.rs::apply_turnover_pct`）
   与自选股（`services/watchlist.rs`）都走它 —— 不要在另一个页面另写一份公式。
2. **股本缺失就留空**：界面显示 `—`，**不拿总股本或估算值糊弄**。
3. **每条行情路径都要推**：自选股的行来自 `GET /watchlist/enriched`（**不是**
   看板的排名接口）—— 少推一步，那一列就永远是「—」（用户看到的是「缺数据」，
   而不是「没接数据源」）。

### 看板的两条数据通路：实时 vs 历史交易日

`GET /market/{indices,stats,rank/:type,sectors}` 都接受 `?date=YYYY-MM-DD`：

- **不给日期 / 给今天** ⇒ **实时**（上游快照，`services/market.rs`）；
- **给过去的某一天** ⇒ **历史**（本地 `daily_metrics` 宽表，`services/market_history.rs`）。
  **本地没有那一天 ⇒ 去数据源拿**（`services/market_backfill.rs`），不是一句「没有数据」。

另有 `GET /market/trading-days` —— 本地覆盖的交易日，给日期选择器定边界；
`GET /market/history/sync?date=` —— 那天的**补齐进度**（前端轮询它）。

**六条硬约定**：

1. **口径只有一处**：实时与历史**只有数据源不同**。股票榜单复用
   `models::market::rank_quotes`，板块聚合复用 `services::market::aggregate_boards`，
   停牌过滤复用 `services::market::is_suspended` —— 不要在历史路径里另写一份排序。
2. **本地没有那天 ⇒ 按天补齐**（`market_backfill::ensure`）：
   日线缺 ⇒ 向上游批量取那天的日 K 写回 `daily_bars`；指标缺 ⇒ 本地重算
   （`jobs::daily_metrics::rebuild_daily_metrics_for`）。补齐**只写缺的那几天**，
   并且**缺一批就是缺一天** —— 半天的行情算出来的涨跌家数是错的，而看板不会报错。
3. **补齐不许吊着请求**：上游限流下补全市场一天要一分多钟 ⇒ 看板最多等
   `BACKFILL_WAIT`（5 秒），等不到就回 **409 `data.syncing`**（新增错误码），
   前端拿 `GET /market/history/sync` 轮询进度。**「正在同步」与「没有数据」
   （409 `data.insufficient`）是两个码** —— 混成一个，用户会以为那天永远没有数据。
4. **休市的那天要记住**（Redis `market:backfill:{date}`）：周末/节假日**不查上游**；
   查过确认是休市的也记下来（30 天），失败也记（5 分钟）—— 否则前端每次轮询
   都会重打一轮上游。
5. **未来日期与格式错误 ⇒ 400 `validation.date_range`**（新增的错误码，`error.rs`
   的 code ↔ 状态码断言表里已登记）。拼错的日期不能悄悄变成「今天」。
6. **历史指数只能问上游**（本地只同步个股）—— `Dataset::DailyBars` 取日 K，
   按天缓存进 Redis（`market:index_quote:{date}`）。取不到就报错，
   **不用今天的指数冒充历史**；上游那天的 bar 缺失时，只许退到**很近的几天内**
   （`MAX_INDEX_BAR_GAP_DAYS`），再早就**不给这一张** —— 拿十几天前的收盘
   冒充那天的指数，比空着更坏。

**三条补充约定**（都是「日期选了却不生效」的坑）：

- ★ **「今天」只有一个口径 —— 服务端的 CST**（`GET /market/trading-days` 的
  `today`）。前端拿**浏览器本地时区**算今天的话，跨时区时页头与日期选择器
  会显示**不同的日期**（浏览器在 CST 之前 ⇒ 输入框显示昨天、页头显示今天）。
- ★ **落点由后端说了算，前端不许自己猜**：用户选的日期**原样**发给后端
  （`?date=`），后端答 `as_of`（生效的那一天）。前端自作主张落到「上一个有数据的
  交易日」的话，用户选了 12-10 却看到 12-09 —— 那会被读成「日期没生效」。
  ★ 页头与日期选择器显示**同一个**「生效的那一天」（后端给的 `as_of`）。
  ★ 判据是「生效的那一天是不是今天」，**不是**「用户选了什么」—— 今天的日线
  要收盘后才落库，用落点判的话「今天」会落到**昨天**。
- ★ **看板的历史视图依赖 `daily_metrics` 这张派生表**（只同步 bars 不同步
  metrics ⇒ 按日期取数永远是空的）：手动同步（`POST /strategies/data/sync`）
  与后台作业都**必须**重建它；后台作业的「bars 已热 ⇒ 跳过首轮」分支也要
  补一次重建（`daily_sync::metrics_warm`）。

★ **前端的缓存 key 必须带日期**（`QK.market*`）—— 实时与历史是两份不同的数据，
共用一个 key 会互相覆盖。历史视图**停掉轮询**（数据不会变）。

### AI 提示词：两半结构

大盘复盘（`services/recap.rs`）与个股分析（`services/stock_analysis.rs`）的提示词是**同一套结构**：

- **可改的那半** —— 角色 → **写法要求** → **固定小节的输出规范**
  （`DEFAULT_PROMPT`；复盘的可改半随用户设置存 `user_preference` 的 `recap.prompt`，个股分析的写死在代码里）；
- **锁定的红线那半** —— 合规红线 + 输出前自检 + 结尾免责声明（`REDLINE_PROMPT`），
  由 `compose_system_prompt()` 永远拼在**最后**。

**三条约定**：

1. **两半不许重叠** —— 否则自定义一次红线就出现三遍。
2. **输出规范是产品契约**：小节的标题、emoji 与顺序不能漂（大盘复盘 8 节、个股分析 6 节）；
   缺数据的小节照样写出来并把缺口说清楚，结构本身不能塌。
3. **缺数据写「未接入」，不编造** —— 财务字段、新闻、资金流这些没有接入的口径，
   在小节里明说没有，不许用「可能」「预计」「市场传闻」包装成事实。

★ 「写法要求」这一层（结论先行 · 只解读不复述 · 分清「已兑现」与「待验证」·
给可证伪的观察点）管的是「怎么写」，比「写哪几节」更影响成品质量 —— 别在改提示词时把它删了。

### Redis 键名

行情快照是 `market:snapshot:{code}`（TTL 5s）。新增缓存键请沿用 `域:子域:标识` 的三段式，不要散落裸键。

### 配置与密钥

新增环境变量必须三处同步：

1. `backend/src/config.rs` 的 `AppConfig`（含读取与校验）
2. `backend/.env.example`
3. `README.md` 的配置项表

`JWT_SECRET` 少于 32 字符、`ENCRYPTION_KEY` 不是 64 位 hex，`AppConfig::from_env()` 会直接失败——这是有意的，改动时不要放宽。用户填写的第三方 API Key 一律用 `crypto.rs` 的 AES-256-GCM 加密后落库，**禁止明文存盘**。

### Polars 的分组求值：`group_by(...).agg(...)`，不是 `over(...)`

`backend/src/services/factor/` 在 **Polars 长表**（`symbol / date / 列`）上算因子。
**按标的切窗口只能靠 `group_by(symbol).agg(expr)` + `explode`**：

- `expr.rolling_*(...).over("symbol")` **不切窗口** —— polars 0.49.1 的窗口函数在**整张表**上算完再映射回分组，
  窗口会跨到上一只票（实测回归测试：`backend/tests/polars_api_probe.rs`）；
- `rolling_*_by(col("symbol"), ..)` **编译不过** —— `by` 列是时间/索引轴，不是分组键；
- 因此每一趟物化都要把**当前所有列**重新 `agg` 一遍，再 `explode` 回逐行（`services/factor/materialize.rs`）。

新增算子时：先在 `group_by(symbol).agg(...)` 上下文里验证窗口不跨票，再写进 `registry.rs`。

### 表达式的 scope 是编译结果

`services/expr/compile.rs` 给每条表达式打一个 **scope** 标签（`BySymbol` / `ByDate`）：
时序算子（滚动 / 位移 / 累积 / 指数加权）→ `BySymbol`；截面算子（名次 / z 分）→ `ByDate`。
物化层按 scope 选分组键（`group_by(symbol)` 或 `group_by(date)`）—— 因为 `over("date")` 不切窗口（上一节）。
**时序与截面混用编译期就报 E010**，需要两阶段物化的写法本期不支持。

### 因子缓存：内容寻址 + 行身份 + fail-open（方案 §6.7）

因子列的缓存是**三层**：进程内（字节预算 LRU）→ **Redis 单列** `factor:column:{fp}`
（TTL 24h）→ 现算。Postgres **不存因子值**（只存 `factor_reports` 与 `factor_defs`）。
落点：`services/factor/cache.rs`（键 / 编码 / Redis）· `materialize.rs`（列键 +
`cached_column`）· `panel.rs`（行身份 / 列摘要 / 行序）· `report.rs`（报告热缓存）。

**六条硬约定**（每一条都对应一类静默错误）：

1. **键是内容寻址的，且必须带「行身份」**：
   `fp = sha256(因子 id | 版本 | 定义指纹 | 行数 | 依赖列摘要 | 数据代次 | 行身份)`。
   ★ 「行数 + 依赖列摘要」**钉不住是哪几行** —— 两个「票不同、行数相同、代次相同」的
   面板会撞键 ⇒ 复用到别的面板的因子列 ⇒ **静默错位**（因子列是按位置对齐回面板的，
   错位了不报错）。行身份 = `(symbol, date)` 序列摘要（`Panel::row_identity()`）。
2. **依赖段只算该因子的「递归底层列」**：用「本次装载的全部列」⇒ 无关列一变，
   所有因子的缓存全废；用「因子列」⇒ 因子列自己还没算出来，键算不出来。
3. **面板的行序必须写死**：因子列按**位置**对齐 ⇒ 面板与物化结果的行序必须逐行
   一致。面板装载时统一 `sort(["symbol", "date"])`（与物化侧**同一个** polars 排序）——
   不要依赖 SQL 的 `ORDER BY`（数据库排序规则 ≠ Rust 字节序）。
4. **fail-open**：Redis 读不到 / 写不进 / 解不开 / **解出来的行数对不上** ⇒ 当作
   **没命中**，现算。缓存是加速器，不是功能 —— 缓存故障**不许**变成 5xx。
5. **进程内上限是字节不是条目数**：`FACTOR_CACHE_MB`（默认 256MB）。一块 260 万行的
   面板 ≈ 200MB —— 「N 个条目」这种口径会把进程内存撑爆。
6. **报告热缓存存的是 FDR 之前的结论**（`q_value` 恒为 `None`）：批内 q 值必须
   **统一**重算，缓存里若带着别的批的 q 值，混进来就是**假的口径**。
   检验指纹**必须含数据代次**（否则「同一份报告是不是同一份数据算的」答不出来）。

★ Redis 键严格三段式：`factor:column:{fp}` · `factor:report:{fp}`。
★ 内置因子定义的改动靠 `registry::REGISTRY_REVISION` 顶掉（内置没有版本号）。
★ 预热作业 `jobs/factor_warm.rs` **默认关**（`FACTOR_WARM_ENABLED`），TTL 到
**次日凌晨 04:00 CST**（= 20:00 UTC 前一日，换算写死，不依赖服务器时区）。

### 策略载体是 `.py` 文件

**一个 `.py` 文件就是一个策略**（技术方案 §7.0）。模块级声明是**唯一契约**：

| 常量 | 含义 |
| :--- | :--- |
| `META` | 元数据（`id` / `name` / `tags` / `asset_types` / `params` / `basic_filter` / `scoring`） |
| `EXECUTION_BACKEND` | `polars_expr`（默认）/ `python_history_legacy` |
| `filter` / `filter_exit` | 入场 / 出场掩码（返回 `pl.Expr`） |
| `REQUIRED_FEATURES` | 策略需要的列（由 Rust 侧物化下发） |
| `STOP_LOSS` / `MAX_HOLD_DAYS` / `LOOKBACK_DAYS` | 风控与预热 |

**三条硬约定**：

1. **两道 AST 闸门**：Rust 侧（`services/strategy/pyparse.rs` + `loader.rs`）读声明并拒绝越界写法；Python 侧（`backend/strategy_runtime/runtime.py`）用真 `ast` 再查一遍。**任一次不一致就拒绝加载**，两侧的白名单必须一致（`backend/strategy_runtime/policy.json`）。
2. **因子只在 Rust 侧算**：策略**不得重算因子**，只读物化好的列；Python 的 polars 与 Rust 的 polars 是**两个实现**，两侧各算一次必然对不上。
3. **失败不许降级**：运行时不可用 / 超时 / 策略抛异常，一律 **502 `upstream.strategy_runtime`**。返回空结果等于告诉用户「没信号」，那是假的。
4. **落盘必须写-验-撤**：先验（不通过**一个字都不写**）→ 写 → **从磁盘读回来再验一次** → 失败**回滚**（旧文件原样恢复；没有旧文件就删掉刚写的）。落盘逻辑在 `services/strategy/code.rs`。
5. **掩码按位置回填**：面板的行顺序是**先按代码、再按日期**（都升序），运行时按位置返回掩码 —— 顺序变了掩码就会错位。**逐日掩码必须真的逐日**：只返回一天为真的掩码，回测会退化成直线净值（§7.9.7 的闸门）。

**参数与因子的耦合**（方案里没写，本仓库的约定）：策略参数 id 与因子参数名**同名**时，该参数喂给这个因子；**已解析**的因子 id（`ma20` / `rsi14`）自带口径，策略参数不覆盖它。

**载体的路径是相对 `STRATEGY_DIR` 的**：`strategy.code_path` 存的是
`builtin/xxx.py` 这种相对路径，**解析它必须对着 `STRATEGY_DIR`** ——
按进程 CWD 解析会让每个相对路径都判「不存在」，策略就从池子里消失了
（这类「静默失效」的 bug 见技术方案 §18.16.8）。

### 选股结果表：因子列 = 策略**自己的**评分因子

`StrategyResultsTable`（前端）+ `services/strategy/engine.rs::StrategyRow`（后端）。
表头按参考图排：`标的 | 策略 | 权重 | 现价 | 涨跌幅 | 成交额 | 量比 | <因子列> | 连板 | 信号`。

**五条硬约定**（每一条都对应一类「看起来有、其实没有」）：

1. **因子列就是策略的评分因子**，不是另算一套：后端把**打分时用的那一份**
   值放进 `row.factors`（`scan` 里 `ctx.latest` 算的）⇒ 表里的因子值与排序
   用的分数**必然同源**。前端按行里出现过的因子 id **动态**出列（最多 6 列）。
2. **算不出来就显示「—」，不写 0**：量比 / 连板 / 因子值都可能真的算不出来
   （预热不足、日更还没跑）—— 写成 0 是**撒谎**。
3. **量比 / 连板只取当天那一行**（`daily_metrics` 与 `as_of` 同日）：
   拿别的日期的值 = 混口径（价格是当天的、量比是三天前的）—— 宁可「—」。
4. **「信号」列 = 最后一根 bar 为真的那些入场信号**：入场信号是 **AND**
   （§7.1）—— 合成掩码只说「全中」，答不出「哪几条中了」。取**最后一根
   bar**：选股看的是最新一根，信号的历史值没有意义。
5. **策略池的行里只有「名称 + 描述」**：悬停才出现的按钮等于**藏起来**
   （用户既不知道有、也点不准）。收藏 / 复制 / 删除在**策略详情页**
   （`/strategies/:id`），池里点**名称**就能过去。

### 策略运行时：解释器与依赖（方案 §7.9.6）

策略掩码由 **Python sidecar** 求值 ⇒ 解释器必须带 **polars**。系统
`python3` 常常没有它 —— 于是每个策略都报「策略运行时不可用：
No module named 'polars'」，而这不是策略的问题。

**九条硬约定**：

1. **本地开发用 `backend/.venv`**：`make backend-venv` 按
   `backend/strategy_runtime/requirements.txt` 装 polars（+ 回测引擎的
   akquant）。`config.rs::resolve_python` 在**没有显式环境变量**时
   **自动认这个 venv** —— 显式 `STRATEGY_RUNTIME_PYTHON` /
   `BACKTEST_ENGINE_PYTHON` **永远优先**（容器部署走的就是那条路）。
2. **缺依赖要说人话**：`runtime.py` 的 `handle` 单独接
   `ModuleNotFoundError` ⇒ `E_STRATEGY_DEPS` + 「缺哪个、怎么装」。
   一面 traceback 墙对用户**没有任何行动价值**（仍是 502
   `upstream.strategy_runtime`）。
3. **上游请求必须有截止时间**：`adapters/llm.rs` 的
   `RESPONSE_HEADERS_TIMEOUT` 管「连响应头都没给」的那一段 ——
   `reqwest` 的 connect 超时**不覆盖**它（连接已经建立），而客户端上
   又故意不设全局超时（流式响应可以很长）。少了这个超时，一个「连上
   但不说话」的上游会让请求**永远不返回**。
4. **前端的长任务也要有截止时间**：`api/client.ts` 的 `timeoutMs` →
   到点中止并抛 `client.timeout`。「按钮一直停在『生成中…』，用户既
   看不到错误、也点不动」是最坏的失败形态 —— 后端超时之外，浏览器
   这一侧也要自己兜底。

### 跨宿主一致性：口径必须写死，不许依赖库的默认值

Rust 侧的 `polars` crate 与 Python 侧的 `polars` 包是**两个独立实现**。
`services/factor/consistency.rs` 用**同一批输入**让两侧各自求值，再逐元素
比对（容差 `1e-9`）。**它已经抓到过一处真实漂移**：`cs_rank` 的并列处理 ——
Rust 的 `RankOptions::default()` 是 `Dense`，Python 的 `rank()` 默认是
`average`，三个并列值一边给 `1/1/1`、一边给 `2/2/2`。

**因此新增或修改任何算子时**：

1. **口径两侧都要写死**，不许依赖任一侧的库默认值 —— 默认值随版本漂移，
   而口径是契约。`cs_rank` 现在两侧都显式用 `Average`。
2. **算子词表是封闭的**：`services/factor/consistency.rs::probe_cases()` 与
   `backend/strategy_runtime/runtime.py::PROBE_OPS` 是**同一份词表的两侧**。
   新增算子必须同时加进两边 —— 否则那一项是「没测」，不是「测过」。
3. **`null` 与非 null 不相等**；NaN 与 null 都归一为「未定义」（零方差的
   截面组在两侧分别是 NaN 与 null，说的是同一件事）。JSON 里没有 NaN ——
   Python 侧用 `_json_safe()` 归一，Rust 的解析器拒收非标准的 `NaN` 字面量。
4. **跑不了 ≠ 跑过**：运行时不可用 / 超时一律 502 `upstream.strategy_runtime`，
   不许把「无法校验」降级成「校验通过」。

### 回测：契约归业务层，三段式不许抄近路

`services/backtest/engine.rs` 定义 `trait BacktestEngine` —— **契约的所有者是
业务层**，`adapters/` 只放外部依赖的实现（方案 §8.1）。
`adapters/akquant.rs` 的 `AkquantEngine` 是它当前的**唯一实现**。

**六条硬约定**（每一条都对应一类静默错误）：

1. **候选集合来自策略，不是写死的股票池**：逐日的入场掩码来自 Python
   sidecar（`.py` 契约），分数来自 Rust 侧 `scoring`（唯一打分内核）——
   `candidates.rs` 把两者合成每日候选集合。
2. **出场是独立的一条通道**：`liquidate_unmentioned=False` 的语义是「没入选
   的持仓不动」，所以「要卖出」**不能**靠「不进候选」表达（那样卖单根本
   不会发出去）—— 出场标的由 `EngineSignal.exits` 显式下发，胶水策略据此
   下单。同理「卖出当日不再买回」是**我们的**策略纪律，不是交易所规则，
   由胶水自己拦。
3. **`liquidate_unmentioned` 默认 `false`**：`true` 会把没入选的持仓**每天**
   清仓 —— 「持有到出场信号」的策略退化成「每日换仓」，净值完全不同而且
   **不报错**。这是最容易静默毁掉净值的一条开关。
4. **涨跌停价是列，不是标志**：`daily_metrics` 里 `limit_up` / `limit_down`
   是**布尔**（是否触及），引擎要的是**价格** —— 另有
   `limit_up_price` / `limit_down_price` 两列。列名映射**写死一处**
   （`akquant_engine.py::_build_frame`）：布尔列误入面板会让涨跌停拦截
   **静默失效**（引擎是「放行」而非报错）。
5. **涨跌停口径只有一个权威**：`services/backtest/rules.rs`。ST 判定**只**认
   `instrument_profile.is_st`，**禁止**从股票名称推断（改名与摘帽都会让
   名称失真，而失真直接体现为涨停价算错）。
6. **缺参考价 → 该日不可交易**：不等放行、也不删 bar（删一根会把成交顺延
   到再下一根，整条时间轴跟着漂）—— 把涨停价压到当日 low、跌停价抬到
   当日 high，strict 模式下双向必然拦死，而 bar 序列保持不变。

**指标以 Rust 侧为准**（方案 §8.5）：`metrics.rs` 从净值与成交单**复算**，
引擎给的数只用来**交叉校验** —— 差异进 `evidence_json`，不覆盖我们的口径。

### 回测：证据链与前视审计（方案 §8.2 / §8.7）

`services/backtest/spec.rs` 产出 `RunSpec`（**spec_version** ·
**semantics_version** · `StrategySnapshot` · `DataLock` · 规则版本 ·
引擎 id/版本 · `EngineSpec`），规范化后的 sha256 就是 `lock_hash` ——
写 `backtest_tasks.lock_hash`，`RunSpec` 本身写 `backtest_reports.spec_json`。
`services/backtest/audit.rs` 是前视审计。

**五条硬约定**：

1. **`lock_hash` 覆盖「哪份代码」与「哪份数据」**：`.py` 的 sha256 +
   参数指纹 + 数据代次 + 区间 + 复权锚点 + 引擎配置。**代码变了 /
   数据换代了 ⇒ hash 变 ⇒ 旧结果不可直接复用**。少覆盖一项，就有一类
   「结果变了但说不清为什么」的场景。
2. **规范化 JSON 必须递归排序键**：`spec.rs::canonical_json`。否则同一个
   spec 会因为字段声明顺序不同算出两个 hash —— 那比没有 hash 更糟
   （§18.14 的同款纪律：靠默认值 / 靠键序的地方必须写死）。
3. **只写真正生效的东西**：`RunSpec` 里不许出现「有字段但没生效」的项
   —— 那会让证据链看起来比实际严谨。回测面板当前用**未复权**价，
   所以 `price_basis` 写 `Raw` 并落一条 `signal_prices_are_raw` 的
   limitation。
4. **前视审计必须重跑整条链**（面板 → 因子 → 掩码 → 候选 → 撮合），
   **不能只重跑引擎**：因子在 Rust 侧算、掩码在 Python 侧算 —— 不重算
   的话「策略偷看未来」根本不会体现在净值上，审计就成了自欺。审计**不
   计入**任务超时预算，且**失败只打标**（`suspected_lookahead`），
   **不推翻主结果**。
5. **布尔列误入面板 → 装载期报错**：`akquant_engine.py::_build_frame`
   见到 `limit_up` / `limit_down` 这两个**布尔**列名就抛
   `E_ENGINE_BAD_COLUMN`。引擎对「涨跌停价非法」是**放行**而非报错，
   布尔列一旦漏进去，涨跌停拦截就**静默失效**。

### 回测：任务编排（方案 §8.6）

`services/backtest/flight.rs` 是**进程内**的编排（取消 · 单飞 · 并发闸），
`services/backtest/task.rs::run_worker` 是 worker（主回测在预算里，
前视审计在预算外）。三个错误码按方案 §9.3：`task.cancelled`（409）·
`timeout.task`（504）· `validation.backtest_range`（400）。

**六条硬约定**（每一条都对应一类静默错误）：

1. **取消只影响发起者**：`POST /api/v1/backtest/:id/cancel` 翻**进程内**
   的 `CancellationToken`；worker 在**每个昂贵阶段之前**看一眼。取消一个
   **已经结束**的任务 ⇒ **409 `task.cancelled`**（不是「取消成功」——
   用户以为停下了，其实它早就跑完了）。
2. **单飞键必须覆盖「哪份代码」与「哪份数据」**：`task::job_key` =
   规范化请求 + **解析后**的票池 + 策略代码 sha256 + 数据代次。少覆盖
   一项 ⇒「代码变了却复用了旧结果」，那比不单飞更糟。
3. **搭车者各写各的行**：共享的是**同一次计算**与**同一个 lock_hash**；
   `user_id` 各自（`backtest_tasks` / `backtest_reports` 都按行走）。
   发起者被取消 ⇒ 搭车者**不能**静默拿到半成品。
4. **三条护栏是一条联合条件**（区间交易日 ≤ 500 · 票池 ≤ 5200 ·
   面板行数 ≤ 2,600,000），且必须**自洽**（500 × 5200 = 2,600,000）。
   超限 ⇒ **400 `validation.backtest_range`**，**不静默截断**。
   ★ **默认区间必须落在两道闸都过得去的窗口里**：前端的跨度上限
     （SPEC §4.8 的 5 年）与后端的**区间护栏**（`BACKTEST_MAX_TRADING_DAYS`，
     默认 **500 个交易日 ≈ 2 年**）是**两道不同的闸** —— 后端那道更紧。
   ★ **默认起始日期不许写死**（`BACKTEST_DEFAULTS.start_date`）：写死的
     「2021-01-01」过了 5 年就必然超限 ⇒ 用户打开页面一点「运行回测」
     就是一句「span must be ≤ 5 years」。区间必须**随今天滚动**
     （`api/backtest.ts::cstToday` / `shiftYears`，CST 口径）。
   ★ 页面上的提示**要把两道闸都说清楚** —— 只写「≤ 5 年」而实际是 2 年，
     用户会以为 4 年能跑。
5. **并发闸是排队，不是拒绝**：全局 `Semaphore`（2 个号）—— 拿不到号
   的任务**留在 `queued`**，不是被拒（拒了会浪费已经解析好的请求）。
6. **超时与失败是两个码**：预算用完 ⇒ `timeout.task`（504）；策略或
   数据出问题 ⇒ 别的码。**前视审计不计入**任务预算（正式回测要多跑
   3 次，成本约 4 倍）。

### 回测：风控进撮合（方案 §8.3.1 / §8.4.1）

风控**不是**请求里的一个数字，而是**引擎认识的订单**。胶水策略
（`strategy_runtime/akquant_engine.py`）负责把它们变成订单。

**五条硬约定**：

1. **四种风控四种订单形态**：静态止损 = **触发**卖单（`trigger_price`）；
   静态止盈 = **限价**卖单（`price`）；移动止损 = 引擎的 **trail** 单
   （`trail_offset`）；最长持有期 = 市价卖单。止盈**不能**用触发单
   —— 触发单只在价格**跌破**触发价时成交，那是止损的语义。
2. **成交价口径是实测的，不是推断的**（akquant 0.4.13）：止损**跳空**
   越过触发价 → 按**开盘价**成交；**盘中触及** → 按**触发价**成交；
   限价卖单在开盘价更优时 → 按**开盘价**成交。改这些语义前先重跑
   `strategy_runtime/test_akquant_engine.py` 里的探针用例。
3. **比例 → 价格的换算只有一处**（胶水侧的 `_stop_trigger` /
   `_take_profit_price` / `_trail_offset`）：触发价依赖**成交价**，而
   成交价只有引擎知道。Rust 侧只传**比例**并校验（0 ≤ pct < 1），
   **不留第二份实现** —— 两侧各算一次必然对不上。
4. **出场原因由订单的 `tag` 承载**：AKQuant 的 `trades` **不带
   `exit_reason`**（实测恒为 null）。映射表只有一处
   （`engine_run::exit_reason_of` → `Signal` / `StopLoss` /
   `TakeProfit` / `TrailingStop` / `MaxHold`）。
5. **出场时先撤风控单再卖**：陈旧的风控单会卖掉我们**没有**的持仓
   —— 等我们重新买回同一只票时它会卖掉新仓位，**而且不报错**。胶水
   每根 bar 拿 `get_open_orders()` **对账**（引擎的未成交单才是真相）。



### 回测：价格口径（方案 §8.3.2 / §8.2）

回测有**两个面板**：`market`（信号侧：因子 → 掩码 → 打分）与 `bars`
（撮合侧：AKQuant 撮合 / 涨跌停 / 费用）。**它们的价格不一样**。

**六条硬约定**：

1. **信号用复权连续价，成交用原始价**：`bars` 永远是**原始价** ——
   成交价必须是交易所的真实价（除权日撮合拿的就是那个跳空价）。
   把复权价送进撮合，成交、费用、涨跌停全部对不上账。
2. **口径只有一份**：`models::market::PriceBasis` 是**数据契约**（models
   层），`services/backtest/spec.rs` **转出**，不许再定义第二个同名枚举
   —— 两份各改各的，早晚对不上。
3. **投影只发生在装载层**（`services/backtest/data.rs::load`）：价 × k、
   量 ÷ k、**成交额保持原始**（「复权价 × 复权量 == 原始成交额」这条不变式
   是自检）。k 的口径写死一处（`projection_factor`，纯函数）。
4. **缺覆盖不许静默降级**：链缺一环（上游丢了事件）→ **409
   `data.insufficient`**；整套除权因子一条事件都没有 → **409**；某只标的
   没有链 → 照算但落 limitation `adj_factor_chain_absent_for:N`。
   **不许**静默按不复权算 —— 那样用户会以为那是连续价系。
5. **默认 qfq，前复权锚点 = 区间末日**：不复权**不是默认**。用户要不复权
   得自己选（请求里的 `price_basis`，拼错 → 400 `validation.price_basis`）。
6. **口径 + 锚点进 `lock_hash`**：换口径 / 换锚点就是换价，换价就是换
   运行 —— 旧结果不可直接复用。

### 回测：归因与分标的（方案 §8.5 / §3.8 / §11.3）

`services/backtest/attribution.rs`（归因内核）+ `services/backtest/metrics.rs`
（配对 / 分标的 / 蒙卡回撤分位）。

**六条硬约定**（每一条都对应一类静默错误）：

1. **配对只有一份**：`metrics::round_trips()` 是胜率、持仓天数、分标的、
   因子归因**唯一**的配对口径（每只票留最近一笔未平仓的买入，卖出时
   与之配对）。写第二份，两边的数必然对不上。
2. **入场信号日 ≠ 成交日**：AKQuant 的默认成交是 `NextOpen`（下一根 bar
   的开盘）—— 归因取**信号日**的因子值。取成交日的因子值等于**偷看一天
   的未来**，那正是前视审计要抓的东西。
3. **因子的范围 = 策略的评分表**：只有 `def.scoring` 引用的因子进归因
   （方案 §3.8「策略评分引用了因子时」）。入场**过滤**用到的因子不在内。
4. **胜负判据与胜率同源**：出场价 > 入场价即盈利单 —— 归因的「盈利单 /
   亏损单」就是指标卡胜率的那一批单，不是另一批。
5. **没成交的委托不是成交**：引擎会把挂出去但没成交的委托也报回来；只有
   `filled_quantity > 0` 的才进成交单。否则报告里会出现「价格 0、数量 0」
   的假成交，胜率、持仓天数、归因全被污染。
6. **算不出来的部分要说出来**：`skipped` 逐条列出（`unmapped_entries:N`
   / `factor_not_in_panel:x` / `no_closed_trades`）—— 归因「为空」与「没算」
   是两件事，前端要分开显示。

### 策略编辑器：载体是 `.py`，错误带行号（方案 §11.1 / §11.3）

前端 `components/strategy/CodeEditor.tsx`（+ `StrategyMetaPanel` /
`StrategyValidatePanel` / `ExpressionHelp`）与后端
`GET /strategies/{id}/code`、`POST /strategies/validate`、
`POST /strategies/code/save`、`POST /strategies/dry-run`、
`GET /strategies/policy`。

**六条硬约定**：

1. **载体是 `.py`**：编辑的就是那段源码；保存走
   `POST /strategies/code/save` 的**写-验-撤**（§7.6）。前端的
   `validateDocument`（浅校验 JSON）是**遗留后端**，只服务 DB 里那批
   老策略。
2. **四步工作流**：写代码 → 静态校验 → 试运行 → 保存草稿。前三步
   **一个字都不写** —— 校验与干跑是纯读。
3. **错误带行号**：`loader::StrategyProblem` = `message` + `line`；
   行号来自 `pyparse` 的词法。**消息里不带行号** —— 行号是结构化
   字段，前端拿它跳转。
4. **白名单只有一份**：`loader::policy_summary()` /
   `loader::CONTRACT_CONSTANTS` 同时喂给 AI 提示词、闸门与前端的
   契约常量表（`GET /strategies/policy`）。漂移一次，人写出来的
   代码就会被闸门拒掉。
5. **编辑器不改用户的代码**：字段 chip 与 ⚡ 片段插在**光标**处；
   插入请求带**序号**（同一个文本插两次也要生效）。
6. **三层对齐**：行号槽 / 高亮层 / textarea 的**字体度量必须一致**
   （同一个 `--font-size-sm` + `--line-height-base`），否则行号会
   飘、错误标记会指错行。

### 信号库：系统级资产，作用域隔离，组合语义唯一（方案 §7.1 / §10.3）

`services/strategy/signal.rs` + `routes/signals.rs` +
`backend/data/signals/builtin/*.json` + 表 `signal_defs`。

**六条硬约定**：

1. **信号留在 Rust 侧**：定义是 §6.4 的 **Polars 表达式文本**，由
   `services/expr/` 编译，在面板上求值成 `csg_*` 列后随面板下发给
   Python 侧。策略 `.py` 只**引用信号 id**，不自己实现信号逻辑。
2. **作用域隔离**：内置信号是**文件**（对所有用户可见，id 是**保留
   字**）；用户信号落 `signal_defs`，`(user_id, signal_id)` 唯一。
   策略引用的作用域 = **内置 + 策略归属人**的信号（归属人从
   `strategy` 表按 slug 查；文件策略没有那一行 ⇒ 只有内置信号）。
3. **引用不存在的信号 ⇒ 报错**：不存在 / 已停用 / 已归档一律 400
   （`signal.unknown` / `signal.disabled` / `signal.archived`），
   **不**当成「没有信号」继续跑 —— 少了半个条件的结果不可信。
4. **组合语义只有一处**：入场 = 策略条件 **AND** 全部
   `ENTRY_SIGNALS`；出场 = 策略条件 **OR** 任一 `EXIT_SIGNALS`。
   合成在 **Rust 侧**做（`engine.rs::merge_masks`），Python 侧不参与。
5. **信号列是 0/1 的数值列**：面板的列是 `Option<f64>`，没有布尔类型
   —— `csg_*` 的值是 `1.0 / 0.0`（null = 未定义）。
6. **信号指纹进 `lock_hash`**：`StrategySnapshot::signals_sha256`。
   改了信号就是**另一次运行** —— `.py` 的 sha256 不会变，少了这一项
   证据链就答不出「同一个 hash 为什么出了两个结果」。

★ **可写字段清单只有一份**：`signal::FIELDS`（24 项，每一项都必须
  在策略因子注册表里查得到）→ `GET /signals/options` → 前端的字段
  chip。**不含 PIT 列**（财务 / 市值是公告日口径，多日表达式里拒绝）。
★ 信号的表达式必须**返回布尔**（`check_boolean` 报 E009）—— 数值
  结果会让「非零即真」这种猜测溜进来。
★ **`csg_*` 是引擎给的列**（跟 `date` 同族），不是行情列：
  - 面板**不生成** `csg_*` 列（`panel.rs` 里剔除），值由信号求值给出 ——
    策略里写 `pl.col("csg_x")` 会被 loader 记进 `REQUIRED_FEATURES`，
    若面板再生成一列全 null 的同名列，求值时就会撞名报 duplicate；
  - **求值 + 挂列必须在组装 `MaskRequest` 之前** —— 请求是**快照**，
    挂晚了的列进不去（策略读到的就是 null，掩码静默变空）；
  - `engine.rs` 里有一条**显式自检**：请求里 `csg_*` 列的**值**必须与
    面板一致（只查「在不在」查不出「实值有没有进请求」）。

### 面板是 `date/symbol/<列>`：Python 侧有日期列（方案 §7.2 / §18.24.3）

`adapters/strategy_runtime.rs` 的 `MaskRequest.dates` + `strategy_runtime/runtime.py` 的面板构造。

**十一条硬约定**：

1. **`date` 是引擎给的列**（与 `lag{n}_*` / `q*_*` 同族）：策略可以读它，
   但**不得**在 `REQUIRED_FEATURES` 里登记它 —— 它本来就在面板上。
2. **长度对不上 ⇒ 报错**：`dates` 的长度必须等于面板行数（`E_STRATEGY_PANEL`）——
   错位的日期列会让截面名次**按错误的日期分组**，而且不报错。
3. **没有日期的策略只能做逐行运算**：截面（`rank().over("date")`）是策略侧唯一的分组手段。
4. **干跑面板也带日期**（`code.rs::dry_run`）—— 否则干跑会因为缺列而失败，
   用户以为策略坏了，其实只是干跑面板少一列。

### 「因子 → 策略」一键生成（方案 §11.3）

`services/strategy/generate.rs` + `POST /api/v1/strategies/from-factor` +
`components/factor/GenerateStrategyDialog.tsx`。

**五条硬约定**：

1. **映射只有一处**（`generate.rs` 的模板）：方案里的 `entry_score / exit_score` 是 **TSP 的形状**，
   本引擎的掩码是**布尔**的 ⇒ 换成**名次**闸（截面前 N 名入场、跌出前 N 出场）。
   响应里的 `mapping` 逐条写给前端看 —— 用户不该猜。
2. **三条先验，不许生成**：因子存在 · 方向已知（不猜）· **策略引擎能物化它**
   （`services/strategy/factors::is_known` —— 策略侧与因子平台的目录**不是同一份**）。
3. **生成的载体必须过两道闸**：Rust 侧 `loader::analyze` + Python 侧 `runtime.check_ast` ——
   生成一个跑不起来的策略比不生成更糟。
4. **slug 撞了就加序号**（`f_rsi14` → `f_rsi14_2`）—— 生成器写的是**用户的代码**，
   默默覆盖用户改过的策略是不可接受的。
5. **`top_rank` 与回测的 `max_holdings` 要对齐**（默认都是 20）：不一致时
   多出来的持仓要等跌出前 N 才卖。
### 策略页：创建策略 / 策略池 都是弹窗，勾选 = 扫描范围（方案 §11.3 / §10.3）

`pages/Strategies.tsx` 的头部**只有两个动作**：`策略池 N` 与 `创建策略`。
池与创建都走弹窗（`components/strategy/StrategyPoolDialog.tsx` /
`components/strategy/CreateStrategyDialog.tsx`）。

**四条硬约定**：

1. **勾选 = 扫描范围**：`POST /strategies/run_all` 的 `strategy_ids`
   收窄到用户勾的那些，**顺序即扫描顺序**。口径在
   `services/strategy/engine.rs::select_for_scan`（纯函数，能单测钉死）。
2. **空集 ≠ 不筛**：`strategy_ids: []` 是「一个都不跑」，`None` 是
   「全部匹配的都跑」—— 混淆了就会「取消了勾选却全跑了」。
3. **载体是 `.py`**：自定义编写落的是**骨架载体**（META + 两个入口函数），
   不是 DB 里的一条 JSON 策略；slug 由前端派生并**撞名加序号**，
   **绝不覆盖别人的策略**。
4. **不可用的选项禁用并写明原因**：方向（只做多）与执行后端（只 Polars
   表达式）里引擎跑不了的那几项**禁用**并标注原因 —— 摆一个点了就报错的
   选择器，比不摆更糟。

5. **勾选住在页面里，弹窗是受控组件**（`picked` + `onPickChange`）：
   弹窗自己存勾选 ⇒ **页面不知道**用户勾了什么 ⇒ 策略列表页没法跟着变
   （用户看到的「策略池选了、列表页没同步」）。勾选**存服务端**
   （`user_preference` 的 `strategy.pool` 键，走现成的
   `GET/PUT /settings/preferences/{key}`）⇒ 刷新 / 换设备都还在。
   ★ 三态不许混：`undefined` = 还在读；`null` = **从来没勾过**（按整个池）；
   `[]` = **一个都没勾**（扫描范围为空，与「没限制」是两件事）。
6. **列表页只显示勾中的那些**（按勾选顺序 = 扫描顺序）：勾选就是扫描范围，
   范围外的策略不该出现在扫描侧。
7. **摘要按每个策略自己的最新一次**（`cache::load_latest_per_strategy`）：
   取「全体最新的一天」会让「前几天跑过」的策略**整张消失** —— 卡片上写
   「待计算」，而它其实有结果（只是旧了一天）。摘要的每一条都带
   `trade_date`（那个命中数是哪天的）。
8. **合并视图 = 一天 + 一个范围**（`GET /strategies/cached?date=&strategy_ids=`）：
   不给日期 = 本地缓存里最新的一天；给了 = 就是那一天（**不拿别的日期
   冒充**）。范围外的策略不许混进来 —— 否则「刚才算的那些」在表里不见了。
9. **失败要说人话**：`run_all` 的 `errors`（哪个策略、什么原因）**不许丢** ——
   丢了就是卡片上一句「待计算」，用户只能猜（最常见：Python 缺 polars）。
10. **偏好键要在白名单里**：`user_preference::is_allowed_key` 是**键白名单**
    （防脏数据）—— 新增一个偏好键**必须**把它加进去并补单测，否则
    `PUT /settings/preferences/{key}` 回 **400 `validation.required`**
    （提示写「必填字段缺失」，**与真实原因不符** —— 很容易被误判成前端漏字段）。
11. **页面不按资产类型筛**：股票 / ETF 的切换**已去掉** —— 范围就是策略池里
    勾的那些（每个策略自己知道交易什么，引擎按 `META.asset_types` 取数）。
    `run_all` 因此**不带** `asset_type`。

★ 池里的**行**只留「名称 + 描述」（分类 / 标签 / id / 作者 / 上次运行都去掉），
但**操作按钮不能删** —— 选股 / 收藏 / 复制 / 删除是**功能**，不是内容：它们用
`opacity` + `:hover / :focus-within` 呈现（静止时干净，键盘也够得着）。

### 因子页：左「选择与参数」· 右「结论」（方案 §11.1 / §18.30）

`pages/Factors.tsx` 的**检验** tab 是两列（`FactorDiscovery`）：左栏选因子与
参数，右栏读结论。

**三条硬约定**：

1. **左栏 = 选择 + 参数，右栏 = 结论** —— 别再把结果面板堆在参数下面（越往下
   越难找）。窄屏时塌成单列（左上右下）。
2. **空态必须给一条能点的路** —— 不是「暂无数据」，而是「▶ 立即筛「快捷体检」」
   （每个分组取 1 个代表因子、最多 7 个，直接开跑）。**空态的 CTA 就是默认值**：
   用户一屏之内能看见结论长什么样。
3. **批量检验的纪律不变**：q 值在**批内**统一计算（BH-FDR），一次别贪多 ——
   挖 96 个因子必然有一个「显著」，不做校正就是自欺（§6.6）。

### 回测：参数优化与样本外验证（方案 §8.10）

`services/backtest/optimize.rs`（**纯内核**：零 async / 零 IO）+
`services/backtest/optimize_run.rs`（**编排**：真跑 N 次回测）+
`services/backtest/optimize_store.rs`（**内存存储**：TTL 5 分钟）。

**六条硬约定**（每一条都对应一类静默错误）：

1. **内核是纯函数，编排另放一处**：分折、稳健分、高原判据、收敛度、
   参数漂移全在 `optimize.rs`（能单测钉死）；`optimize_run.rs` 只做
   IO。**口径改动不许混进编排** —— 混进去就没法单测了。
2. **稳健分是「中位数 + 最差值」，不是均值**：`0.6 × median + 0.4 × worst`。
   只看均值的话，「大部分窗口很好、一个窗口巨亏」的组合会被平均掉。
3. **退化目标与算不出来的目标都拒**：`win_rate / avg_holding_days /
   n_trades` 是退化目标（赢率可以靠「只赚一点点、亏一大截」刷高）；
   `long_short_ratio` 在白名单里但本引擎**纯多头**、算不出来 ——
   **与其返回假的 0，不如直接拒绝**。
4. **验证窗是「打分窗」**：整条净值曲线只跑一次，每个窗从曲线上切一段
   算分。K 段各自重跑会把回测次数乘 K，而且单独跑一个短窗**没有预热**
   （因子全是空）—— 那样的分数是假的。代价（仓位跨窗延续）落
   limitations。
5. **结果只存内存 5 分钟 + 导出 CSV，不落 `backtest_reports`**：
   一次网格搜索几百行「结果」不是「回测结果」，落库就是污染那张表。
   任务行仍进 `backtest_tasks`（`kind` 区分 `backtest / optimize /
   walk_forward`）。**过期就当没有**，不许返回空结果让人以为「没跑出
   东西」。
6. **优化 / 试算不开前视审计**（§8.7 明说）：成本翻几倍，且审计结论对
   「同一段数据上的不同参数」没有增量信息。**但不许静默跳过** ——
   limitations 里写明 `lookahead_audit_not_run_for_optimization`。

★ **先验后建**：目标白名单、网格上限（2000）、折数（2..6）、区间长度
  在**建任务之前**就验掉 —— 用户要的是 400 + 一句人话。
★ **回测次数也有闸**（`MAX_TOTAL_RUNS = 200`）：组合数 × 折数超了直接
  报错，不许静默截断（截断会让「搜了什么」变得不可知）。

### AI 生成的策略走六道闸

`services/strategy/ai_gen.rs` + `services/strategy/publish.rs`（方案 §7.6）：

| # | 闸 | 失败语义 |
| :--- | :--- | :--- |
| 1 | 代码块提取 | 400 `validation.strategy_code` |
| 2 | AST 白名单（Rust 侧 `loader.rs`） | 400，带行号 |
| 3 | 契约语义（META / 入口一致性） | 400 |
| 4 | 参数不写死（阈值不许写进函数体） | 400 |
| 5 | 依赖列存在（引擎不物化它） | 400 |
| 6 | 干跑（sidecar 实跑） | 400 |

**四条硬约定**：

1. **提示词里的白名单与闸门用的白名单是同一份** —— `loader::policy_summary()`。
   两份清单漂移一次，AI 就会生成一份「看起来合规但被闸门拒掉」的代码。
2. **AI 生成不落盘**：端点返回源码，保存走 `/code/save` 的写-验-撤。模型不碰文件系统。
3. **发布只改载体文件的 `research_only` 标志**，改完**重新解析一遍**才写回；
   标志位是源码编辑，编辑坏了不许落盘。
4. **一致性的逐元素比对（容差 `1e-9`）尚未接线**（要 sidecar 的抽样探针）——
   当前只确认「依赖的列都是引擎的因子」，并把这条写进响应的 `limitations`。

### 二进制入口

`src/bin/ingest_news.rs` 是第二个二进制，所以 `Cargo.toml` 里设了 `default-run = "stock-pilot"`。直接 `cargo run` 起服务；`cargo run --bin ingest_news -- --file <path>` 灌新闻数据。

### 因子检验的口径是契约

`services/factor/validate.rs` + `stats.rs` 是**纯统计内核**（零 async / 零 IO / 不碰 polars），
`report.rs` 负责编排（装面板 → 物化 → 检验 → 落库）。四条口径不许在实现里"顺手优化"：

1. **前向收益按「市场日期轴」定位目标日**：`all_dates[:-h] → all_dates[h:]`。
   按「该股自己的第 N 根 bar」定位会让停牌股的窗口悄悄变长 —— 样本必须作废，不换更远日期。
2. **`dropped_days` 计入区间末尾 `horizon` 天的结构性缺前向收益**：
   `n_days + dropped_days` = 区间内**全部**交易日，账目要对得上。
3. **NW lag 固定 1**，`horizon > 1` 时偏乐观 —— 报告的 `limitations` 必含 `nw_lag: 1` 与 `horizon: N`。
4. **q 值必须批内统一**（`apply_batch_fdr` 在落库前调用）：96 个因子一起挖，必然有一个"显著"，
   不做 FDR 校正等于自欺。

另外：**多空组合不可执行**（报告恒带 `portfolio_type:"theoretical_factor_spread"` +
`executable_short:false`）；**`ic_neutralized` 恒 `null`**（§6.6 预留字段，本期不填充）；
**复合因子（`cf_*`）的检验明确报错** `factor.formula`，不许静默近似（§6.9 的成员 z 分未实现）。

---

## 4. 数据库变更

整个 schema 是**一个文件** `backend/init_db.sql`，不再拆分迁移链。

| 场景 | 做法 |
| :--- | :--- |
| 新增表 / 索引 | 改 `backend/init_db.sql`，同时在 `state.rs` 的 `SCHEMA_PATCHES` 里补一条幂等的 `ADD COLUMN IF NOT EXISTS`（或 `CREATE ... IF NOT EXISTS`），覆盖已存在的开发库。 |
| 新增列 | 上面两处都改。`init_db.sql` 给全新库，`SCHEMA_PATCHES` 给老库。 |
| 生产环境 | `APP_ENV=production` 时后端**不**自动建表也不打补丁，由运维执行 `make migrate`（幂等，`users` 表已存在就跳过）。 |

因子体系的表：`factor_defs`（用户因子定义）+ `factor_def_revisions`（版本历史）+
`factor_reports`（检验结论，**只存结论不存因子值**）+ `factor_report_tasks`（检验任务队列）。
`factor_report_tasks` 与 `backtest_tasks` **同构但分表**：回测任务表的列是回测专属的
（`strategy_id NOT NULL` 等），要塞进因子检验就得把它们全改成可空 —— 那是 M5 的接线。

`SCHEMA_PATCHES` 的执行规则：**失败只记日志，不阻塞启动**。它用 `crate::sql::split_statements` 按美元引用（`$$`）感知的切分器拆分语句——朴素的 `split(';')` 会把 `CREATE FUNCTION` 的 PL/pgSQL 体切碎。改这段逻辑时，`state.rs` 里的切分测试必须仍然通过。

---

## 5. 前端硬性约束

### 只用 token，不写死色值和像素

所有样式消费 `frontend/src/styles/tokens.css` 的 token，不允许在组件 CSS 里硬编码 hex / px。新增颜色或尺寸先加 token，再引用。

### A 股配色：红涨绿跌

`--up` / `--up-bg` / `--up-strong` 与 `--down` / `--down-bg` / `--down-strong` 是权威来源。**代码里不允许出现 `greenup`、`reddown`、`text-red-`、`text-green-` 这类语义倒置的写法**——`frontend/src/test/tokens.test.ts` 会做对比度与配色断言。写涨跌相关 UI 前先看该文件的断言。

### 走统一 API 客户端

所有请求经 `frontend/src/api/client.ts`：它负责加 `VITE_API_PREFIX` 前缀、注入 Bearer token、解析错误信封，并在 401 时广播 `AUTH_LOGOUT_EVENT` 强制登出。**不要在组件里直接调 `fetch`**——绕过它就会漏掉 token 注入与 401 登出处理。

### 缓存：一个 key = 一种形状 = 一份数据

React Query **按 key 共享缓存**——同一个 key 存两种结构（或两份内容）就是**互相覆盖**：谁后跑谁赢，被覆盖的那页要么崩、要么**静默**少一截。

**三条硬约定**：

1. **key 只能用 `lib/queryKeys.ts` 的 `QK` 工厂**：写字面量 `['watchlist','list']` 迟早会和 `QK.watchlist()` 撞上——而撞上时**编译器不报错**。
2. **一个 key 只存一种形状**：`QK.watchlist()` 存的是**条目数组**（不是 `{items, groups, total}`）。要整份响应就**另起一个 key**。
3. **key 要带上「请求的变体」**：同一个接口的**不同参数**是不同的数据（如 `factors?include_archived=true` 与默认）⇒ key 必须能区分，否则两页互相覆盖（形状一样、内容不同 ⇒ 静默地少一截）。

★ 真实事故（§18.29）：策略页自开了一个 `['watchlist','list']` 存**整份响应**，共享 hook 用同一个 key 存**条目数组**⇒ 自选页 `(data ?? []).map` 报「map is not a function」，整页被错误边界接住。回归测试在 `frontend/src/test/watchlistCacheShape.test.tsx`（钉的是**形状**，不是某一页的取值）。

### 行情 SSE 只挂一次

`useQuoteStream` 在 `App.tsx` 的 `QuoteStreamMount` 里单点挂载，且必须位于 `ProtectedRoute` 内（服务端要求 JWT）。不要在页面组件里再挂一个，否则会重复连接。

### 路由与守卫

路由表在 `frontend/src/App.tsx`。`/login`、`/register`、`/forgot-password` 与错误页不带 `AppShell`；`/risk` 是全屏风险声明页；其余页面统一走 `ProtectedRoute → RiskGate → QuoteStreamMount → AppShell`。新增页面按语义选挂载位置。

---

## 6. 测试与验证

| 范围 | 命令 | 前置条件 |
| :--- | :--- | :--- |
| 后端单元 | `cd backend && cargo test --lib` | 无外部依赖 |
| 后端集成 | `cd backend && cargo test --test <name> -- --ignored --nocapture` | 活的 Postgres + Redis |
| 后端 lint | `cd backend && cargo fmt && cargo clippy --all-targets -- -D warnings` | — |
| 前端单测 | `cd frontend && pnpm test` | Node 20 / 22 |
| 策略运行时 | `cd backend && python3 -m unittest discover -s strategy_runtime -p 'test_*.py'` | 需要带 `polars` 的解释器 |
| 前端 lint | `cd frontend && pnpm lint` | — |
| 前端构建 | `cd frontend && pnpm build` | `tsc --noEmit` 通过 |

注意事项：

- `backend/tests/*.rs` 里的集成测试全部标了 `#[ignore]`，**默认不随 `cargo test` 运行**，需要显式 `-- --ignored`。它们会真的建用户、写库，跑之前先确认 `DATABASE_URL` 指向测试库。
- `adapters::tickflow` 里有两个代理连通性测试会在本机 bind 端口，受限沙箱里会因 `PermissionDenied` 失败——这是环境限制，不是代码缺陷。
- **前端测试请用 Node 20 / 22。** Node 26 暴露了实验性的全局 `localStorage`，会遮蔽 jsdom 的实现，所有涉及 `localStorage` 的用例会报 `Cannot read properties of undefined`。
- `frontend/.env.example` 里的 `VITE_PORT=5174` 与 `vite.config.ts` 的默认 `5173` 不一致，`VITE_BACKEND_URL` 示例端口 `3702` 也与 `backend/.env.example` 的 `APP_PORT=8080` 不一致。改端口时以实际跑的进程为准，两处示例目前只是占位。
- 视觉回归用 `cd frontend && pnpm visual`，基线在 `frontend/tests/visual/baselines/`（已被 gitignore，靠 `pnpm visual:update` 重新生成）。

---

## 7. 完成标准

一次改动在交付前必须满足：

1. `cargo fmt` + `cargo clippy --all-targets -- -D warnings` 无告警；`cargo test --lib` 通过。
2. `pnpm lint` 与 `pnpm build` 通过；改到前端逻辑时补上 `src/test/` 下的用例。
3. 新增接口有对应的路由探针测试（见第 3 节）。
4. 改到 schema 时 `init_db.sql` 与 `SCHEMA_PATCHES` 同步。
5. 改到环境变量时 `config.rs`、`.env.example`、`README.md` 三处同步。
6. 在交付说明里写清楚**实际跑过什么、结果如何**；没跑的要写清原因。
