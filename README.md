<div align="center">

<a id="top"></a>

# 股小二 · Stock Pilot

**自托管 · A 股个人投资者的智能量化工作台**

[核心功能](#features)　**[快速开始](#quick-start)**　[整体架构](#architecture)　[界面预览](#screenshots)　[配置](#config)　[致谢](#acknowledgements)　[许可与数据](#license)

</div>

---

> [!IMPORTANT]
> **股小二面向 A 股个人投资者的本地研究与投研辅助。** 项目走自托管工作台路线，不对标同花顺、通达信等投资及看盘软件，不提供 AI 荐股与涨停预测。行情数据由 TickFlow 上游提供，AI 输出仅供研究参考，不构成投资建议。

---

<a id="features"></a>

## 核心功能

<table width="100%" aria-label="核心功能">
  <tr>
    <th width="110" align="left" valign="top">模块</th>
    <th align="left" valign="top">能力</th>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>大盘复盘</strong></td>
    <td align="left" valign="top">首页工作台的整页视图：页头（标题 + 日期 · 情绪 + 刷新 / 配置 / 生成复盘）→ 数据带（情绪温度 + 指数 / 涨跌 / 涨停 / 成交，<strong>不用点「生成复盘」也一直显示</strong>）→ 关注点行 → 大盘复盘报告 历史大盘复盘 双栏。开始界面是引导空态（图标 + 一句话定调 / 盘面总览 / 板块主线 / 资金情绪 / 消息催化 / 明日计划 / 风险提示 七项说明），生成后给出报告。SSE 流式 + 打字机实时出字。报告是<strong>固定的八个小节</strong>：📈 指数概况 → 📊 市场情绪 → 🔥 板块主线 → 💰 资金流向 → 📰 消息催化 → 📌 技术面 → 🎯 投资洞察 → ⚠️ 风险提示，开头一句话定调，小节不许合并、不许跳过，缺数据的口径在小节里明说「未接入」。提示词可在页头「配置」里改写（见下），报告可归档、按用户隔离并回看。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>个股分析</strong></td>
    <td align="left" valign="top">首页工作台的整页视图：搜索选股（下拉卡片列出代码 / 名称 / 板块徽章）→ 选中标的 → 「AI 个股分析」流式出字，「点位提醒」可勾选关键价位，行情穿越时弹提醒。四维分析（技术面 / 基本面 / 财务面 / 消息面）取 90 根日 K + 十一组关键价位 + 财务数据，按资产类型（个股 / 指数 / ETF）分支措辞，报告可归档并回看。报告是<strong>固定的六个小节</strong>：🧭 一句话定调 → 📈 技术面分析 → 🎯 关键价位 → 💼 基本面与财务面 → 📰 消息面 → ⚠️ 综合研判与风险提示，小节不许合并、不许跳过，缺数据的维度在小节里明说「未接入」。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>市场行情</strong></td>
    <td align="left" valign="top">上证指数 / 深证成指 / 创业板指 / 科创50 四张指数卡片，全市场涨跌家数、平盘家数、涨停跌停与成交额，板块涨幅榜与个股涨跌幅 / 成交额榜，各接口独立轮询，单块失败不拖垮整页。<strong>页头有日期选择器</strong>：可以回看任何一个历史交易日——指数、涨跌家数、板块榜、个股榜整页切到那一天；<strong>本地没有的那一天会自动去数据源补齐</strong>（上游批量日 K → 落库 → 重算指标），补齐期间页面显示「正在从数据源同步…」，好了自动切过去；周末 / 节假日自动落到最近的交易日。看当天时仍是实时行情。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>自选股</strong></td>
    <td align="left" valign="top">多分组并存，分组统计（平均涨跌、涨跌幅分布），列自定义与列注册表，代码 / 拼音 / 包含三段式搜索，图片 OCR、CSV 与代码文本三种批量导入。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>个股详情</strong></td>
    <td align="left" valign="top">日 K 与分时图、实时报价窗口、基本面、十一组关键价位（成交密集区 / 枢轴点 / 前高前低 / 布林带 / Keltner 三档 / ATR 通道 / 缺口 / 斐波那契 / 整数关口）。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>策略引擎</strong></td>
    <td align="left" valign="top">策略是磁盘上的 <strong><code>.py</code> 文件</strong>（一个文件一个策略）：<code>META</code> 声明参数、基本过滤与打分权重，<code>filter(df, params)</code> 给出入场掩码、<code>filter_exit(df, params)</code> 给出出场掩码；掩码由 Python 运行时求值，因子由 Rust 侧物化下发。引擎在全市场日线上求值并给出评分排序，结果按交易日缓存。<strong>策略池里的勾选就是扫描范围</strong>：策略列表页只显示勾中的那些，勾选顺序即扫描顺序并存在服务端（换设备 / 刷新都还在）；点「完成」后台按这个范围算命中的个股，卡片上标出命中数与它算出来的那一天，算失败的把原因说清楚（不会只剩一句「待计算」）。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>回测</strong></td>
    <td align="left" valign="top">走 AKQuant 适配器，按手续费、印花税与滑点撮合，输出净值曲线、回撤、成交明细与持仓汇总，可导出 PDF 报告。信号侧用<strong>前复权</strong>连续价（除权日的跳空是假的），撮合与费用一律用<strong>原始价</strong>，口径与锚点写进证据链。结果页分四个 tab：净值与回撤、成交明细（全量分页）、分标的、<strong>因子归因</strong>（盈利单与亏损单在<strong>入场信号日</strong>的因子均值对比）。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>资讯与消息</strong></td>
    <td align="left" valign="top">快讯 / 公告 / 研报三类资讯与关键词订阅，站内通知中心带未读徽标。</td>
  </tr>
  <tr>
    <td width="110" align="left" valign="top"><strong>账户与设置</strong></td>
    <td align="left" valign="top">注册登录、验证码、找回密码、JWT 轮换；主题、刷新频率、默认自选分组、AI 模型配置（密钥加密落库）与风险声明。</td>
  </tr>
</table>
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
      <strong>市场行情</strong><br>
      <a href="./assets/screenshots/market.png"><img src="./assets/screenshots/market.png" width="100%" alt="市场行情，展示指数卡片、涨跌统计、板块涨幅榜与股票排行"></a>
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
