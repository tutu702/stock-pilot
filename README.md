<div align="center">

<a id="top"></a>

# 股小二 · Stock Pilot

**自托管 · A 股个人投资者的智能量化工作台**


[核心功能](#features)　**[快速开始](#quick-start)**　[界面预览](#screenshots)　[整体架构](#architecture)　[配置](#config)　[致谢](#acknowledgements)　[许可与数据](#license)

</div>

---

> [!IMPORTANT]
> **股小二面向 A 股个人投资者的本地研究与投研辅助。** 项目走自托管工作台路线，不对标同花顺、通达信等投资及看盘软件，不提供 AI 荐股与涨停预测。行情数据由 TickFlow 上游提供，AI 输出仅供研究参考，不构成投资建议。

---

<a id="screenshots"></a>
<a id="-界面预览"></a>
<a id="工作台预览"></a>
<a id="工作台"></a>

## 界面预览

<!-- 宽度按各截图的宽高比换算，使预览等高。 -->
<table width="100%" aria-label="界面预览">
  <tr>
    <td width="50%" align="center" valign="top">
      <strong>首页</strong><br>
      <a href="./assets/screenshots/home.png"><img src="./assets/screenshots/home.png" width="100%" alt="首页大盘复盘工作台，展示情绪温度、四大指数、涨跌家数与复盘报告"></a>
    </td>
    <td width="50%" align="center" valign="top">
      <strong>市场看板</strong><br>
      <a href="./assets/screenshots/market.png"><img src="./assets/screenshots/market.png" width="100%" alt="市场看板，展示指数卡片、涨跌统计、板块涨幅榜与股票排行"></a>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center" valign="top">
      <strong>自选股</strong><br>
      <a href="./assets/screenshots/watchlist.png"><img src="./assets/screenshots/watchlist.png" width="100%" alt="自选股页，展示分组统计与列注册表驱动的行情表格"></a>
    </td>
    <td width="50%" align="center" valign="top">
      <strong>策略</strong><br>
      <a href="./assets/screenshots/strategy.png"><img src="./assets/screenshots/strategy.png" width="100%" alt="策略页，展示策略池勾选作为扫描范围与选股结果表"></a>
    </td>
  </tr>
</table>

截图取自本地演示环境。 [浏览全部界面](./assets/screenshots/README.md)

<a id="features"></a>

## 核心功能

| 模块 | 能力 |
| :--- | :--- |
| **大盘复盘** | 首页工作台的整页视图：页头（标题 + 日期 · 情绪 + 刷新 / 配置 / 生成复盘）→ 数据带（情绪温度 + 指数 / 涨跌 / 涨停 / 成交，**不用点「生成复盘」也一直显示**）→ 关注点行 → 大盘复盘报告 | 历史大盘复盘 双栏。开始界面是引导空态（图标 + 一句话定调 / 盘面总览 / 板块主线 / 资金情绪 / 消息催化 / 明日计划 / 风险提示 七项说明），生成后给出报告。SSE 流式 + 打字机实时出字。报告是**固定的八个小节**：📈 指数概况 → 📊 市场情绪 → 🔥 板块主线 → 💰 资金流向 → 📰 消息催化 → 📌 技术面 → 🎯 投资洞察 → ⚠️ 风险提示，开头一句话定调，小节不许合并、不许跳过，缺数据的口径在小节里明说「未接入」。提示词可在页头「配置」里改写（见下），报告可归档、按用户隔离并回看。 |
| **个股分析** | 首页工作台的整页视图：搜索选股（下拉卡片列出代码 / 名称 / 板块徽章）→ 选中标的 → 「AI 个股分析」流式出字，「点位提醒」可勾选关键价位，行情穿越时弹提醒。四维分析（技术面 / 基本面 / 财务面 / 消息面）取 90 根日 K + 十一组关键价位 + 财务数据，按资产类型（个股 / 指数 / ETF）分支措辞，报告可归档并回看。报告是**固定的六个小节**：🧭 一句话定调 → 📈 技术面分析 → 🎯 关键价位 → 💼 基本面与财务面 → 📰 消息面 → ⚠️ 综合研判与风险提示，小节不许合并、不许跳过，缺数据的维度在小节里明说「未接入」。 |
| **市场看板** | 上证指数 / 深证成指 / 创业板指 / 科创50 四张指数卡片，全市场涨跌家数、平盘家数、涨停跌停与成交额，板块涨幅榜与个股涨跌幅 / 成交额榜，各接口独立轮询，单块失败不拖垮整页。**页头有日期选择器**：可以回看任何一个历史交易日——指数、涨跌家数、板块榜、个股榜整页切到那一天；**本地没有的那一天会自动去数据源补齐**（上游批量日 K → 落库 → 重算指标），补齐期间页面显示「正在从数据源同步…」，好了自动切过去；周末 / 节假日自动落到最近的交易日。看当天时仍是实时行情。 |
| **自选股** | 多分组并存，分组统计（平均涨跌、涨跌幅分布），列自定义与列注册表，代码 / 拼音 / 包含三段式搜索，图片 OCR、CSV 与代码文本三种批量导入。 |
| **个股详情** | 日 K 与分时图、实时报价窗口、基本面、十一组关键价位（成交密集区 / 枢轴点 / 前高前低 / 布林带 / Keltner 三档 / ATR 通道 / 缺口 / 斐波那契 / 整数关口）。 |
| **策略引擎** | 策略是磁盘上的 **`.py` 文件**（一个文件一个策略）：`META` 声明参数、基本过滤与打分权重，`filter(df, params)` 给出入场掩码、`filter_exit(df, params)` 给出出场掩码；掩码由 Python 运行时求值，因子由 Rust 侧物化下发。引擎在全市场日线上求值并给出评分排序，结果按交易日缓存。**策略池里的勾选就是扫描范围**：策略列表页只显示勾中的那些，勾选顺序即扫描顺序并存在服务端（换设备 / 刷新都还在）；点「完成」后台按这个范围算命中的个股，卡片上标出命中数与它算出来的那一天，算失败的把原因说清楚（不会只剩一句「待计算」）。 |
| **因子 → 策略** | 因子库里一键把因子变成**排名策略**：候选是它的截面前 N 名（截面名次），跌出前 N 出场，
排序用 Rust 侧的打分内核。生成前有三条先验（因子存在 · 方向已知 · 策略引擎能物化它），生成的载体走**写-验-撤**落盘，
落地后可直接回测。方案里的分数阈值（`entry_score`/`exit_score`）在本引擎**没有对应物** —— 掩码是布尔的，闸是**名次**。 |
| **策略编辑器** | 策略载体是 **`.py` 文件**：在页面里写代码 → 静态校验（AST + 契约 + 依赖列，错误**带行号**、点击跳转）→ 试运行 → 保存草稿（写-验-撤）。契约常量表与白名单**取自后端同一份**，不会与闸门漂移。 |
| **信号库** | 信号是**系统级资产**：定义是一段 Polars 表达式（可写字段 / 算子 / 分组由后端一份清单下发，前端与 AI 共用），由 Rust 侧编译并在面板上求值成 `csg_*` 列。内置信号是仓库里的文件，用户信号落库、按用户隔离；策略用 `ENTRY_SIGNALS` / `EXIT_SIGNALS` **引用**信号 id —— 入场取「全部命中」，出场取「任一命中」。信号指纹进回测证据链：改了信号就是另一次运行。 |
| **回测** | 走 AKQuant 适配器，按手续费、印花税与滑点撮合，输出净值曲线、回撤、成交明细与持仓汇总，可导出 PDF 报告。信号侧用**前复权**连续价（除权日的跳空是假的），撮合与费用一律用**原始价**，口径与锚点写进证据链。结果页分四个 tab：净值与回撤、成交明细（全量分页）、分标的、**因子归因**（盈利单与亏损单在**入场信号日**的因子均值对比）。 |
| **参数优化** | 在参数网格上跑回测，用「稳健分」（中位数 + 最差窗）而不是「最优」选冠军：K 段互不重叠的验证窗、高原/孤立峰判据、各窗冠军收敛度；另有滚动样本外（train/test/step 折）给出样本外复利与参数漂移。结果只存内存 5 分钟，可导出 CSV。 |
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
# 1. 策略运行时的 Python 依赖（polars / akquant）—— 见下方说明
make backend-venv

# 2. 后端依赖与配置
cd backend
cp .env.example .env          # 按需修改 DATABASE_URL / REDIS_URL / JWT_SECRET / ENCRYPTION_KEY
cargo run

# 3. 前端（另开一个终端）
cd frontend
cp .env.example .env          # 让 VITE_BACKEND_URL 指向后端的 APP_PORT
pnpm install
pnpm dev
```

前端开发服务器默认 `http://localhost:5173`，并把 `/api` 与 `/api/v1/ws` 代理到 `VITE_BACKEND_URL`。

> **为什么需要 `make backend-venv`** —— 策略载体是 `.py` 文件，由 **Python sidecar** 求值
> （方案 §7.9），所以解释器必须带 **polars**。系统 `python3` 往往没有它 —— 于是每个策略都
> 报「策略运行时不可用：No module named 'polars'」，而这不是策略的问题。
> `make backend-venv` 在 `backend/.venv` 里装上 [`backend/strategy_runtime/requirements.txt`](./backend/strategy_runtime/requirements.txt)
> 的依赖（polars 与回测引擎的 akquant），**后端会自动认这个 venv**
> （显式设 `STRATEGY_RUNTIME_PYTHON` / `BACKTEST_ENGINE_PYTHON` 时以环境变量为准）。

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
    subgraph CLIENTS["客户端"]
        direction LR
        SPA["浏览器 SPA<br/>看板 · 自选 · 策略<br/>回测 · AI 复盘"]
        CLI["外部脚本客户端<br/>REST 调用<br/>SSE 订阅"]
    end

    subgraph GATE["接入层"]
        direction LR
        NGX["nginx 反向代理<br/>TLS 终止 · /api/v1 反代<br/>WS/SSE 升级<br/>SPA 静态资源"]
    end

    subgraph APP["应用层"]
        direction LR
        APP1["Axum 路由<br/>REST · SSE 事件流<br/>WS 行情推送"]
    end

    subgraph CORE["核心领域 · 股小二后端服务"]
        direction LR
        Q1["① 行情服务<br/>快照 · 指数 · 榜单<br/>自选与个股数据"]
        Q2["② 策略与执行<br/>策略引擎 · 条件树<br/>回测引擎 · 撮合记账"]
        Q3["③ 事件与 AI<br/>复盘 / 个股分析 SSE<br/>资讯 · 站内通知"]
        Q1 -->|快照 · 日线宽表| Q2
        Q2 -->|选股结果 · 回测报告| Q3
    end

    subgraph EXT["适配与扩展域 · 经 trait 契约接入"]
        direction LR
        E1["数据源适配<br/>MarketSource trait<br/>Provider 注册表 · 能力路由"]
        E2["策略扩展<br/>.py 载体<br/>沙箱内求值"]
        E3["回测引擎适配<br/>BacktestEngine trait"]
        E4["LLM 供应商适配<br/>LlmProvider trait"]
    end

    subgraph DATA["存储与数据资产"]
        direction LR
        D1["PostgreSQL 16<br/>行情宽表 · 会话<br/>回测 · 策略缓存"]
        D2["Redis 7<br/>快照 · 限流计数<br/>刷新黑名单"]
        D3["策略 .py 目录<br/>builtin · custom<br/>ai · composite"]
    end

    CLIENTS -->|HTTPS · REST / SSE| GATE
    GATE -->|契约访问| APP
    APP -->|数据流向| CORE
    CORE -->|trait 契约| EXT
    CORE -->|持久化| DATA

    classDef tier fill:#ffffff,stroke:#d4dce7,color:#1b263a
    classDef core fill:#ffffff,stroke:#93afd6,color:#214f8c
    classDef ext fill:#f5f7fa,stroke:#d4dce7,color:#1b263a
    class SPA,CLI,NGX,APP1,D1,D2,D3 tier
    class Q1,Q2,Q3 core
    class E1,E2,E3,E4 ext
    style CLIENTS fill:#f5f7fa,stroke:#d4dce7,color:#4d5d74
    style GATE fill:#f5f7fa,stroke:#d4dce7,color:#4d5d74
    style APP fill:#f5f7fa,stroke:#d4dce7,color:#4d5d74
    style CORE fill:#eef4ff,stroke:#93afd6,color:#214f8c
    style EXT fill:#ffffff,stroke:#6a7a91,stroke-dasharray:5,color:#4d5d74
    style DATA fill:#f5f7fa,stroke:#d4dce7,color:#4d5d74
```

**后端**是 Rust / Axum 单体服务。路由按 `public`（`/health`、`/auth/*`、行情 WebSocket）与 `protected`（其余）两个作用域切分，受保护侧统一挂 JWT 校验与 60 次 / 分钟 / 用户的 Redis 滑动窗口限流。

**数据源**是可插拔的：适配层用 `MarketSource` trait 抽象外部行情源，`ProviderRegistry` 登记各源的元数据与可用性，`services/data_source.rs` 按**能力**（日 K / 除权 / 实时 / 分钟 / 盘口 / 财务 / 全量）维护路由偏好 —— 设置页「数据源」tab 可逐项切换。内置源 TickFlow 是默认兜底，`fuyao`（同花顺）作为第三方源提供实时快照、指数、市场统计与涨跌幅榜、财务、日 K 与除权因子。

能力与数据集不是一回事：**一只源要覆盖某个能力绑定的全部数据集，才算能提供它**（覆盖一半会让另一半回退默认源，不如不给）。目前只有 TickFlow 独占的是「周/月 K 线、申万行业成分、股本与上市日」——这三项**不在能力矩阵里**，恒走默认源；换句话说，**不配 `TICKFLOW_BASE_URL` 时，个股 K 线的周/月线与行业成分是没有的**（实时行情、指数、市场统计、涨跌幅榜、日 K、财务、分钟线、除权因子都可以由 `fuyao` 顶上）。

**数据流**分两条：

- **实时行情** — `jobs/market_sampler.rs` 在交易时段（09:30–11:30 / 13:00–15:00 CST）每 3 秒刷新一次内存 `DashMap<code, Quote>` 与 Redis 快照（`market:snapshot:{code}`，TTL 5s），非交易时段退避到 60 秒。连续 3 次上游失败后共享健康标志翻成 `Degraded`，市场接口返回上次缓存值并标记 `data_source: "degraded"`，前端显示“数据滞后”而不是整页报错。刷新到的报价同时推进广播总线，`GET /api/v1/intraday/stream`（SSE，事件 `quote.updated`）与 `WS /api/v1/ws/market` 从它取数推给前端。
- **日线与基础资料** — `jobs/daily_sync.rs` 把全市场行情、股本资料与最近 250 根日线写入 Postgres（`daily_bars` / `instrument_profile`），策略的全市场扫描基于本地宽表，不逐只打上游。

**因子平台**（`services/factor/`）把「因子」从策略引擎里的私有函数提升为**带契约的目录**：
`services/factor/spec.rs` 定义 `FactorSpec`（id / 方向 / 单位 / 预热根数 / PIT 口径 / 依赖），
`services/factor/registry.rs` 维护内置目录（既有 31 个因子与方案新增的因子，id 与既有内置策略引用的写法保持一致），
`services/factor/panel.rs` 把 `daily_bars ⋈ daily_metrics ⋈ instrument_profile` 装成 **Polars 长表**
（`symbol / date / 列`，按 `(symbol, date)` 排序），
`services/factor/materialize.rs` 在长表上按依赖顺序分趟物化因子列，并按**内容寻址键**（面板指纹 + 因子 id + 参数）缓存。

> **按标的切窗口靠 `group_by(symbol).agg(...)`，不靠 `over("symbol")`** —— polars 0.49.1 的窗口函数是在整张表上算完再映射回分组，
> `over()` **不会**把滚动窗口切开（实测见 `backend/tests/polars_api_probe.rs`）。

**表达式内核**（`services/expr/`）是因子公式的**受限子集编译器**：
用户写 Python 风味的 Polars 表达式（`rolling_mean(close, 20) > momentum20`），
`parser.rs` 把它切成 AST，`compile.rs` 再翻成 `polars::prelude::Expr` 并做语义检查，
`errors.rs` 给出 **16 个错误码**（`E001`…`E016`，带字符位置，前端可精确高亮）。
编译期就会拦掉未来函数（负滞后）、越界窗口、静态除零、时序/截面算子混用等。

| 端点 | 用途 |
| :--- | :--- |
| `GET /api/v1/factors` | 因子目录：`{factors:[{id,label,group,kind,version,direction,unit,warmup_bars,pit,status,source,formula}], groups:[{key,label,count}], revision}`。`revision` 是日线数据的代次（数据换代 → 缓存失效） |
| `GET /api/v1/factors/{id}` | 单个因子的 spec + 依赖链（拓扑序） |
| `POST /api/v1/factors/validate` | 编译期校验一条表达式（**不执行**）：`{ok, deps, warmup_bars, errors:[{code,message,position,len}]}` |

**回测内核**（`services/backtest/`）把「策略 → 候选 → 撮合 → 报告」串成一条线，
撮合交给 **AKQuant**（`akquant 0.4.13`，Rust 核心 + Python 策略）：

- `engine.rs` — **引擎契约** `trait BacktestEngine`。契约的所有者是**业务层**，
  `adapters/akquant.rs` 的 `AkquantEngine`（Python sidecar 客户端）是它当前的**唯一实现**
  —— AKQuant 的引擎核心是 crate 里的私有模块，公开的只有 pyo3 绑定，**只能经 Python 驱动**。
- `data.rs` — 装载 `daily_bars` 的**原始价**与 `daily_metrics` 的**涨跌停价**，
  同一份数据既喂引擎也供策略侧建面板。
- `candidates.rs` — 逐日候选集合 = Python sidecar 求出的**入场掩码** ∩ Rust `scoring` 的
  **截面打分**（唯一打分内核，选股与回测两处调用）。
- `rules.rs` — 涨跌停口径的**唯一权威**：板块分档、ST 判定、新股窗口、整数分半进位、
  按 venue 分解的费用表。
- `task.rs` — 任务 worker：解析策略 → 装数据 → 求掩码 → 生成候选 → 跑引擎 → 复算指标 → 落库。
- `flight.rs` — **任务编排**（进程内）：**取消**（`POST /api/v1/backtest/:id/cancel` 翻
  `CancellationToken`，worker 在每个昂贵阶段前看一眼）· **单飞复用**（同一份请求 +
  同一份数据 + 同一份代码 ⇒ 同一次计算，后来者搭车或复用）· **并发闸**（全局信号量，
  同时只跑 2 次；拿不到号的任务留在 `queued`）。三个错误码按方案 §9.3：
  `task.cancelled`（409）· `timeout.task`（504）· `validation.backtest_range`（400）。
- `metrics.rs` — **纯函数**复算绩效指标；引擎自己给的数只用来**交叉校验**（口径由我们定死）。
- `spec.rs` — **证据链**：`RunSpec`（策略代码指纹 + 数据代次 + 区间 + 复权锚点 + 引擎配置）
  规范化后的 sha256 就是 `lock_hash`，写进 `backtest_tasks.lock_hash` 与
  `backtest_reports.spec_json` —— 「这个结果是怎么来的」必须能用一条 SQL 查回。
- `audit.rs` — **前视审计**：3 个截点 × (截断重跑 / 扰动重跑) + 1 次重复跑，重跑的是**整条链**
  （面板 → 因子 → 掩码 → 候选 → 撮合）。审计不计入任务超时预算，失败只把结果标成
  `suspected_lookahead`，**不推翻主结果**。

**风控进撮合** —— 请求表单上的「止损 / 止盈 / 移动止损 / 最长持有期」是**引擎认识的订单**，
不是事后统计：

- 静态止损 = **触发**卖单（跳空越过 → 按**开盘价**成交；盘中触及 → 按**触发价**成交）
- 静态止盈 = **限价**卖单（开盘价更优 → 按开盘价成交）
- 移动止损 = 引擎的 **trail** 单（`trail_offset` 是**绝对价差**，比例按参考位换算并重算）
- 最长持有期 = 市价卖单（从建仓当天算起）

> **成交价口径全部是实测的**（akquant 0.4.13），断言在
> `backend/strategy_runtime/test_akquant_engine.py` 里 —— 改语义前先重跑那批探针用例。
> 出场原因（`StopLoss` / `TakeProfit` / `TrailingStop` / `MaxHold` / `Signal`）由**订单的
> `tag`** 承载：引擎的 `trades` 不带 `exit_reason`（实测恒为 null）。

> **涨跌停价是列，不是标志** —— `daily_metrics` 里 `limit_up` / `limit_down` 是**布尔**（是否触及），
> 引擎要的是**价格**，另有 `limit_up_price` / `limit_down_price` 两列。列名映射**写死一处**
> （`strategy_runtime/akquant_engine.py`）：布尔列误入面板会让涨跌停拦截**静默失效**。

> **ST 只认 `instrument_profile.is_st`** —— **禁止从股票名称推断**：名字里带 ST 是过去的快照，
> 改名与摘帽都会让涨停价算错。

> **`liquidate_unmentioned` 默认 `false`** —— `true` 会把没入选的持仓**每天**清仓，
> 「持有到出场信号」的策略会退化成「每日换仓」，净值完全不同而且**不报错**。

> **同 `lock_hash` ⇒ 同一次运行** —— 它覆盖「跑的是哪份代码」（`.py` 的 sha256）与
> 「跑的是哪份数据」（数据代次 + 行数 + 区间 + 复权锚点）。代码改了 / 数据换代了
> ⇒ hash 变 ⇒ 旧结果不可直接复用。

**价格口径**（方案 §8.3.2）—— 回测有**两个面板**：信号侧（因子 → 掩码 →
打分）与撮合侧（AKQuant 撮合 / 涨跌停 / 费用）。

- 信号侧默认**前复权**（锚点 = 区间末日）：除权日的价格会跳空 10%，那是
  **假的** —— 不复权的话，动量因子看到「暴跌」，策略在除权日当天做出一个
  完全错误的决策，而净值曲线看起来「很正常」。
- 撮合与费用一律**原始价** —— 成交价必须是交易所的真实价。
- 投影只发生在装载层：价 × k、量 ÷ k、**成交额保持原始**（「复权价 ×
  复权量 == 原始成交额」是不变式）。
- **缺覆盖不许静默降级**：复权链缺一环、或整套除权因子没有数据 → 409
  data.insufficient；某只标的没有链 → 落一条限制项说明。

**参数优化与样本外验证**（方案 §8.10）—— 「最优参数」往往只是**拟合了那一段行情**，
所以本项目要的不是「最优」，是「**一片**都还行」：

- `optimize.rs` — **纯内核**（零 async / 零 IO，能单测钉死）：K 段互不重叠的验证窗、
  稳健分（`0.6 × median + 0.4 × worst`）、高原判据（一步邻域衰减 ≤5% 的比例 ≥0.6 ⇒
  `plateau`，否则 `isolated_peak` = 过拟合的**形状**）、各窗冠军的收敛度、参数漂移。
- `optimize_run.rs` — **编排**：真跑 N 次回测，把每组参数在每个验证窗上的得分装配成结果。
- `optimize_store.rs` — **内存**结果存储，TTL 5 分钟。

> **主目标是白名单**：`sortino / sharpe / calmar / annual_return / total_return /
> excess_return / mc_dd_p95`。`win_rate / avg_holding_days / n_trades` 是**退化目标**
> （赢率可以靠「只赚一点点、亏一大截」刷高）⇒ 直接拒；`long_short_ratio` 在白名单里但
> 本引擎**纯多头**、算不出来 ⇒ 也直接拒（与其返回假的 0，不如说清楚）。

> **验证窗是「打分窗」** —— 整条净值曲线只跑一次，每个窗从曲线上切一段算分：
> K 段各自重跑会把回测次数乘 K，而且单独跑一个短窗**没有预热**（因子全是空）。
> 代价（仓位跨窗延续）如实写进结果的限制项。

> **滚动样本外**（`train = 252 / test = 63 / step = 63` 自然日）：`test_start = train_end + 1`
> 防泄漏；**区间不足覆盖一折就直接失败**，不静默降折；样本外交易数 < 10 的折**跳过**、
> 不混入复利；产出 `compounded_oos_return`、退化度与逐折的参数漂移轨迹。

> **结果只存内存 5 分钟 + 导出 CSV** —— 一次网格搜索几百行「结果」是**试算**，不是
> **回测**，落进 `backtest_reports` 就是污染那张表。任务行仍进 `backtest_tasks`
> （`kind` 区分 `backtest / optimize / walk_forward`）。

**前端**是 React 19 + TypeScript + Vite 单页应用，React Router 6 负责路由，TanStack Query 5 管服务端状态，Zustand 存会话。登录后 SSE 行情流在 `AppShell` 内单点挂载，避免重复连接。

<a id="ai"></a>

## AI 复盘与个股分析

后端对接 **OpenAI 兼容** 接口，供应商、Base URL 与模型名在「设置 → AI 模型」里配置，API Key 用 AES-256-GCM 加密后落库。

首页是工作台：页头位置放「大盘复盘 / 个股分析」两个场景切换，主区整页显示对应的功能视图（数据带 + 关注点 + 报告 / 历史双栏）。大盘复盘的数据带是**当天的行情快照**（情绪温度 + 指数 / 涨跌 / 涨停 / 成交）—— 它不是报告的附属品，**不生成复盘也一直显示**，带子里的数字与情绪分同源于一次 `GET /recap/overview`。两者都走 SSE 流式 + 前端打字机实时出字，不读缓存。

两个场景的提示词是**同一套结构**：角色 → **写法要求**（结论先行 · 只解读不复述 · 分清「已兑现」与「待验证」· 给可证伪的观察点 · 只写数据区给到的东西）→ **固定小节的输出规范**；末尾固定追加一段**不可编辑的红线**（不荐股 · 不给操作指令与仓位 · 不编造未提供的数据 · 不跳过小节 · 输出前自检 · 结尾免责声明）。大盘复盘的红线随自定义提示词一起存储（用户只能改前半），个股分析的红线写在代码里。

| 端点 | 用途 |
| :--- | :--- |
| `GET /api/v1/recap/overview` | 当日盘面总览（情绪温度、指数、涨跌家数、涨停封板、成交额）。`as_of` 是**行情所属交易日**（取自实时指数报价），`local_date` 是本地日线宽表覆盖的交易日 —— 两者不一致说明日线同步落后，此时涨跌家数等口径改用实时快照，界面标「数据滞后」 |
| `POST /api/v1/recap/stream` | 大盘复盘流式生成，事件顺序 `analysis.meta → message.delta* → message.done | error → done` |
| `GET /api/v1/recap/prompt` · `PUT /api/v1/recap/prompt` | 复盘提示词读写。`GET` 返回当前生效的可编辑部分、默认模板与固定追加的红线；`PUT` 传空内容即恢复默认。存在 `user_preference` 的 `recap.prompt`（按用户隔离），上限 32,000 字符 |
| `GET /api/v1/recap/reports` · `POST` · `DELETE /:id` | 复盘报告归档与回看（按用户隔离） |
| `POST /api/v1/analysis/stock/stream` | 个股四维分析流式生成，事件顺序同上 |
| `GET /api/v1/analysis/stock/reports` · `POST` · `DELETE /:id` | 个股分析报告归档与回看（按用户隔离） |

限流分三层：通用 60 次 / 分钟 / 用户，登录 5 次 / 5 分钟 / 邮箱，AI 流式 20 次 / 小时 / 用户 与 100 次 / 天 / 用户。报告下方固定渲染免责声明“本内容由 AI 基于公开行情数据生成，仅供参考，不构成投资建议。”

复盘提示词分两半：**可编辑部分**（角色设定、写法要求、八个小节的输出规范）在页头「配置」里改写，保存后下一次生成生效；**合规红线**（禁止荐股、不保证收益、不做确定性点位预测、不编造数据、消息面只引用给定标题、不跳过小节、输出前自检、结尾免责声明）由后端固定追加，不在界面上展示，也不随保存请求回传 —— 改不掉也删不掉。

喂给模型的数据块来自本地 `daily_metrics` 宽表 + 实时指数报价 + 当天入库的新闻标题，具体口径与缺口：

| 小节 | 数据从哪来 | 当前状态 |
| :--- | :--- | :--- |
| 📈 指数概况 | 实时指数报价（上证 / 深证成指 / 创业板指 / 科创综指）+ 两市成交额 + 前一交易日成交额（放量 / 缩量） | 有；**沪深300 与科创50 不在指数清单里**，指数缺口没有 |
| 📊 市场情绪 | 涨跌家数与涨跌比、涨停 / 跌停 / 炸板率、连板梯队、情绪温度、昨日涨停溢价与连板晋级 | 有 |
| 🔥 板块主线 | 申万一级行业领涨 / 领跌排名（板块平均涨幅、上涨家数占比、龙头股） | 有；**板块历史没有**，持续性判定只能看当日梯队与上涨占比 |
| 💰 资金流向 | 成交额、平均换手、量比均值、放量股占比 | 部分；**北向资金 / 两融余额 / 宽基 ETF 申赎没有数据源** |
| 📰 消息催化 | 复盘日入库的新闻标题（≤15 条，只能引用这些） | 有；**隔夜外围（美股、美债收益率）没有数据源** |
| 📌 技术面 | 全市场站上 MA5 / MA20 / MA60 比例、60 日新高新低、量比 | 部分；**指数自身的均线与关键支撑压力位没有接入** |
| 🎯 投资洞察 · ⚠️ 风险提示 | 由模型基于以上口径推断 | 有 |

没有数据源的口径，提示词要求模型直接写「未接入」，而不是编一个数字 —— 这条写在红线那半里，删不掉。

大盘复盘的报告结构：开头一个引用块写今日定调（1-2 句，必须点出核心矛盾）→ 上面八个小节依次展开 → 「投资洞察」给 2-4 条「现象 → 说明什么结构 → 后续需要验证什么」的条件式判断，只讲结构与节奏，不给买卖指令与仓位比例 → 「风险提示」3-5 条 → 末尾一行免责声明。消息面只引用当天入库的新闻标题，没有就说没有。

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
| `FUYAO_API_KEY` | — | `fuyao`（同花顺）备用数据源的 API Key；也可在设置页「数据源」里填写 |
| `FUYAO_BASE_URL` | `https://fuyao.aicubes.cn` | `fuyao` 接口基址，自建网关才需要改 |
| `FEATURE_AI` / `FEATURE_BACKTEST` | `true` | 功能开关 |
| `FEATURE_RECAP` | `true` | AI 大盘复盘开关（关闭后复盘端点返回 `feature.disabled`） |
| `STRATEGY_DIR` | `data/strategies` | 策略载体根目录（**`.py` 文件**，每个子目录一种来源） |
| `SIGNAL_DIR` | `data/signals` | 信号库根目录（**内置信号是 `builtin/*.json` 文件**；用户信号落 `signal_defs` 表） |
| `STRATEGY_RUNTIME_PYTHON` | `backend/.venv/bin/python3`（存在时）否则 `python3` | 策略运行时解释器（**`.py` 策略的掩码由 Python 求值**，需要带 `polars`）—— 不设时**自动认 `backend/.venv`**（`make backend-venv` 建的） |
| `STRATEGY_RUNTIME_SCRIPT` | `strategy_runtime/runtime.py` | 运行时脚本路径（相对后端工作目录） |
| `STRATEGY_RUNTIME_TIMEOUT_SECS` | `30` | 单次策略求值的硬超时（秒）——策略死循环会被杀掉 |
| `BACKTEST_ENGINE_PYTHON` | 同 `STRATEGY_RUNTIME_PYTHON` | 回测引擎解释器（**AKQuant 的引擎核心只能经 Python API 驱动**，需要带 `polars` 与 `akquant`）—— 不设时跟随 `STRATEGY_RUNTIME_PYTHON` |
| `BACKTEST_ENGINE_SCRIPT` | `strategy_runtime/akquant_engine.py` | 回测引擎脚本路径（相对后端工作目录） |
| `BACKTEST_ENGINE_TIMEOUT_SECS` | `300` | 单次回测的硬超时（秒）——长区间回测要留够时间 |
| `BACKTEST_TASK_TIMEOUT_SECS` | `900` | **任务级**硬超时（秒）——覆盖**主回测**；前视审计**不计入**这个预算（方案 §8.6 第 4 条：正式回测要多跑 3 次，成本约 4 倍） |
| `BACKTEST_MAX_TRADING_DAYS` | `500` | 区间护栏（交易日）——超了报 400 `validation.backtest_range`，**不静默截断**（方案 §8.6 第 3 条） |
| `BACKTEST_MAX_UNIVERSE` | `5200` | 票池上限（只）——请求里票池为空 = 用户的自选股；超了同上报错 |
| `FACTOR_PANEL_MAX_ROWS` | `2600000` | 面板行数上限（标的 × 交易日）——与上面两条**自洽**：500 × 5200 = 2,600,000，允许的最大回测不会被自己的护栏拒掉 |
| `FACTOR_CACHE_MB` | `256` | 进程内因子物化缓存的**字节**上限（MB，方案 §6.7）——上限是字节不是条目数：一块 260 万行的面板 ≈ 200MB |
| `FACTOR_WARM_ENABLED` | `false` | 因子列**预热**作业开关（方案 §6.7）——打开后日更管道会把「策略引用到的因子」预计算进 Redis，TTL 到次日凌晨 04:00（CST）；预热只是加速器，关掉不影响正确性 |
| `FACTOR_WARM_DAYS` | `180` | 预热面板的交易日数（与批量检验的默认区间一致） |
| `BACKTEST_LOOKAHEAD_AUDIT` | `true` | 前视审计开关（方案 §8.7）——审计要重跑**整条链** 7 次，大区间回测的成本是 7 倍；关掉时证据链里会记明「审计已关闭」 |
| `VITE_API_PREFIX` | `/api/v1` | 前端 API 前缀 |
| `VITE_BACKEND_URL` | — | 前端开发服务器的代理目标 |
| `VITE_PORT` | `5173` | 前端开发服务器端口 |

<a id="acknowledgements"></a>

## 致谢


本项目在产品形态与功能规划上参考了 [shy3130/tick-stock-panel](https://github.com/shy3130/tick-stock-panel)。项目构建了完整的 A 股量化工作台形态——看板、选股引擎、回测、监控中心、资讯与 AI 助手——为本项目的功能取舍与交互设计提供了重要参照。

### 第三方声明

- 本项目依赖 [TickFlow](https://tickflow.org/) 提供行情数据，使用前请遵守其服务条款。**本项目非 TickFlow 官方项目。**
- 本项目可选接入 [扶摇（同花顺）](https://fuyao.aicubes.cn) 作为备用行情源。该服务为个人申请的商业 API，
  需自备 Key 并自行承担数据授权与合规责任；**本项目非同花顺官方项目**。
- 回测能力参考 AKQuant 引擎的接口形态，默认实现为仓内自带的进程内模拟器。
- 上游项目以 MIT 协议开源，其版权声明与许可证同样以 MIT 为基础。

<a id="license"></a>

## 许可与数据

股小二采用 [MIT 许可](./LICENSE)。分发副本或实质部分须保留原版权声明和许可文本。

本项目仅供学习与量化研究，回测结果不代表未来收益，AI 输出不构成投资建议。使用数据前请阅读供应商条款。

行情数据来自 [TickFlow](https://tickflow.org/)，使用前请阅读其服务条款。
