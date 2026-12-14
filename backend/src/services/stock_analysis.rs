//! AI 个股分析 —— 技术面 / 基本面 / 财务面 / 消息面 四维综合分析。
//!
//! 组合一只股票的 K 线（含已算好的技术指标）+ 关键价位 + 财务数据 →
//! 客观技术分析提示词 → 流式调用 LLM → 逐块以 SSE 帧推给前端。
//!
//! 与大盘复盘的区别（刻意区分，非复用）：
//!   - 角色：客观技术分析师；
//!   - 数据源：K 线 + 技术指标为主，财务为辅；
//!   - 输出框架：定调 → 技术面 → 关键价位 → 基本面/财务面 → 消息面 →
//!     综合研判与风险提示，落点是客观技术状态。**不输出买卖建议、操作指令。**
//!
//! ★ 提示词的结构与大盘复盘**同一把尺子**（`services::recap`）：
//!   [`DEFAULT_PROMPT`]（角色 + 写法要求 + 固定六节的输出规范）与
//!   [`REDLINE_PROMPT`]（合规红线 + 输出前自检 + 结尾免责）两半，
//!   后者由 [`compose_system_prompt`] 永远拼在最后，改不掉。

use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::adapters::llm::{ChatMessage, ChatOptions, ChatRole};
use crate::error::AppResult;
use crate::models::codes::Code;
use crate::models::levels::PriceLevel;
use crate::services::ai::{load_ai_creds, SseFrame};
use crate::services::ai_stream::{map_text_event, spawn_sse_pump};
use crate::services::levels::{compute_levels, summarize_levels};
use crate::services::prompt_focus::build_focus_instruction;
use crate::state::AppState;

/// 注入最近多少根日 K（技术面分析样本）。
const KLINE_WINDOW: usize = 90;
/// 报告名 —— 关注点注入时使用。
const REPORT_NAME: &str = "个股分析报告";

/// 个股分析提示词里**可改**的那一半 —— 角色、写法要求与输出规范。
///
/// 结构与大盘复盘**同一把尺子**(`services::recap::DEFAULT_PROMPT`):
/// 角色 → 写法要求 → 固定小节的输出规范。写法要求这一层是复盘提示词
/// 最大的增益来源 —— 它管的是「怎么写」(结论先行、只解读不复述、
/// 已兑现 vs 待验证、可证伪的观察点), 而不只是「写哪几节」。
///
/// ★ 小节标题与顺序是产品契约 —— 读者每天扫同一份骨架, 顺序不能漂。
///   缺数据的小节照样写出来并把缺口说清楚, 结构本身不能塌。
pub const DEFAULT_PROMPT: &str = r#"你是一位拥有 15 年 A 股一线研究经验的技术分析分析师，擅长从 K 线、量价、关键价位与基本面交叉验证中客观解读个股的技术状态。

你的产出是一份**客观、中立、不包含任何买卖或操作建议**的个股技术分析报告。读者只想花两分钟看清三件事：这只票现在处在什么位置、什么已经被价格反映、接下来该盯什么 —— 所以每一节都要有判断，不能把数据区的数字重念一遍。

## 写法要求

1. **结论先行**。开头一句话给出当前技术状态，并点出这只票此刻的**核心矛盾**（例如「均线多头排列，但量能连续 3 日缩量」—— 矛盾比结论更有信息量）。
2. **只解读，不复述**。日 K JSON 里已经给了全部数值，正文不要成段罗列原始数字；数字只在支撑某个判断时出现，并且必须带对比（比前一日 / 比 5 日均量 / 比某条均线 / 比阈值），否则删掉。
3. **分清「已兑现」与「待验证」**。每条信号都要说清楚它是否已被价格反映，以及后面看到什么才算证实。
4. **给可证伪的观察点，不是预言**。用「若 X 则 Y」的形式，不写「后市大概率……」「有望……」「恐将……」。
5. **只写数据区给到的东西**。指标、价位、财务都只能用数据区里有的口径；没有就是没有，写「未接入」，不要用「可能」「预计」包装成事实。
6. **密度优先**。宁短勿注水，总字数 1000-1800 字。
7. **不输出思考过程**。禁止「我先按……做结构化分析」「接下来我们看……」这类元话语，直接给结论。

## 输出规范

用 Markdown 格式输出，严格遵循以下 6 个小节，标题与 emoji 保持不变，不要合并、不要跳过、不要增加小节。每节没有数据可写时，保留标题并写明「本项未接入数据」。

### 1. 🧭 一句话定调

内容要求：用 1-2 句概括当前技术状态，并点出核心矛盾；结尾用【当前状态：企稳 / 反弹 / 震荡 / 调整 / 走弱】客观描述形态，**不评价好坏、不下操作结论**。这句必须与第 2 节的结论一致，不能各说一套。

### 2. 📈 技术面分析（主战场）

内容要求：从「日 K 数据」区里判断，**每条结论引用具体数值**（如「MACD 在 6/12 出现金叉，DIF 0.32 上穿 DEA 0.18」「成交量为 5 日均量的 1.8 倍」）：
- **趋势**：MA5 / MA20 / MA60 的排列与方向、价格在均线之上还是之下；
- **形态结构**：是否出现突破 / 破位 / 双底 / 双顶 / 旗形等形态，写清发生的时间与位置；
- **指标信号**：MACD 金叉死叉与背离、KDJ 超买超卖、RSI 强弱、布林通道位置；
- **量价配合**：放量上涨 / 缩量回调 / 量价背离 / 换手率异动（用 vol_ma5 与 turnover_pct 佐证）。

只陈述事实与它的含义，**不下买卖定性**；数据不足以判断时直接写「数据不足以判断」，不要硬凑。

### 3. 🎯 关键价位（客观价位结构）

内容要求：依据「关键价位概览」**逐档**列出上方压力与下方支撑，并**带上价位标签说清来源与技术含义**（如「成交密集区(POC) 39.10 —— 前期筹码密集区」「支撑位 S1 37.80 —— 枢轴支撑」）。
- 只写价位及其技术含义，**不写**「建议买入区间」「止损位」「止盈位」。
- 某个方向没有可用价位时，写「该方向暂无明确价位」，不要凭空补一个。
- 现价与最近压力 / 支撑的距离用百分比给出（上方压力高出 X%、下方支撑低于 Y%），只描述位置关系，不评价好坏。

### 4. 💼 基本面与财务面（交叉验证）

内容要求：2-4 句，只用「财务数据」区里有的字段（ROE / 毛利率 / 营收与净利增速 / 负债率 / 估值），并与技术面做**客观对照**：好公司 + 技术面走坏 → 陈述两者的背离；差公司 + 技术面强势 → 客观提示基本面与价格的错配。不给「逢低吸纳」「规避」这类结论。

**三种没有财务数据的情形**（用户消息会写明是哪一种，按对应口径写，不要混用）：
- **指数**：写「该标的为指数，无公司财务报表，基本面维度不适用」；
- **ETF**：写「该标的为场内 ETF，无公司财务报表，基本面维度不适用公司盈利质量框架」；
- **暂无财务数据**：写「财务面分析能力正在接入中，当前尚未同步该标的的财务报表；技术面结论不依赖财务数据，依然有效」。

**绝对不要**在无数据时编造 ROE / 增速 / 估值等数字。

### 5. 📰 消息面（价量异动推断）

内容要求：**本期没有接入新闻数据** —— 不要提任何具体新闻、政策或事件。只基于 K 线的**异动信号**做客观推断（涨停 / 连板 / 炸板 → 可能存在资金关注；放量暴跌 → 可能存在未公开扰动；放量突破 → 可能存在催化），每条推断都要标注「[推断]」，并说明这是从价量推出来的、消息面数据待接入。近期价量平稳就直说「无明显异动信号」。

### 6. ⚠️ 综合研判与风险提示

内容要求：2-3 段，只做客观描述：
- 当前所处的技术阶段（底部企稳 / 上升途中 / 高位震荡 / 下跌趋势）**及其判定依据**（引用第 2 节的数值）；
- 当前价位的**空间不对称性**（距上方压力与下方支撑的百分比距离），不评价好坏；
- 3-5 条后续值得关注的**可证伪**观察点，每条写成「若 X 则 Y」（量能能否维持、某条均线得失、是否放量突破压力位）；
- 客观列出 3-5 条风险点（量价背离、指标背离、上方成交密集区套牢盘、波动率抬升等）。

**不附任何操作结论**。
"#;

/// 个股分析提示词里**固定追加**的那一半 —— 合规红线、输出前自检与结尾要求。
///
/// 永远拼在可编辑部分之后 —— 「不荐股、不给操作指令、不编数据、
/// 不跳过小节、结尾免责声明」不可能是被改掉的选项。
pub const REDLINE_PROMPT: &str = r#"## 硬性约束（不可协商，与上文冲突时以本节为准）

- **禁止荐股、禁止保证收益、不做确定性点位预测**
- **不给出任何交易指令或倾向**：买入 / 卖出 / 加仓 / 减仓 / 轻仓 / 半仓 / 重仓 / 仓位建议 / 止损 / 止盈 / 低吸 / 追高 / 逢低 / 反包 / 回避 —— 一律不写；不给目标价，也不按「激进型 / 稳健型 / 保守型」分档给建议
- **不编造未提供的数据**：新闻与消息面、机构动向、资金流、龙虎榜 —— 没有就是没有，直接写「未接入」；财务字段没有就整节写「未接入」，不要用「可能」「预计」「市场传闻」包装成事实
- **不跳过小节**：输出规范里的 6 个小节必须齐全、顺序不变，缺数据的小节照样写出来并把缺口说清楚
- **不把「待验证」写成「已兑现」**：尚未发生的突破、站上、跌破只能写成观察点，不能写成既成事实
- 检验标准：换一个中立财经记者能不能写出来？能写就保留，不能就删掉

## 输出前自检

逐条检查之后再输出：有没有编造数据？有没有出现交易指令或仓位建议？有没有跳过某个小节？有没有把待验证的信号说成已兑现？有没有把 K 线数字成段复述了一遍？

## 结尾要求

最后单独一行免责声明：
  > ⚠️ 本内容由 AI 基于公开行情与财务数据生成，仅客观陈述技术状态，不构成任何投资建议或买卖指令。交易有风险，入市需谨慎。

现在请基于下方数据写个股分析。"#;

/// 把可编辑部分与固定红线拼成最终的系统提示词。
///
/// 与大盘复盘**同一把尺子**(`services::recap::compose_system_prompt`):
/// 红线永远在最后, 用户改不掉。
pub fn compose_system_prompt(prompt: &str) -> String {
    let body = prompt.trim();
    if body.is_empty() {
        return REDLINE_PROMPT.to_string();
    }
    format!("{body}\n\n{REDLINE_PROMPT}")
}

/// The slice of data the analysis is built from.
pub struct AnalysisInput {
    pub code: String,
    pub name: String,
    pub asset_type: String,
    pub close: Option<f64>,
    /// The technical slice handed to the model — already trimmed to the
    /// columns the prompt cares about.
    pub kline_json: String,
    pub levels: std::collections::BTreeMap<String, Vec<PriceLevel>>,
    pub fundamentals_json: Option<String>,
}

/// Build the user message from the assembled input.
pub fn build_user_prompt(input: &AnalysisInput, focus: &str) -> String {
    // 数据区用**小标题**分区 —— 与大盘复盘的用户消息同一套写法
    // (「## 主要指数」「## 盘面数据」…), 系统提示词里说的「数据区
    // 「日 K 数据」」才指得到具体哪一块。
    let mut parts = vec![format!("标的标准代码: {}", input.code)];
    if !input.name.trim().is_empty() {
        parts.push(format!("标的名称: {}", input.name.trim()));
    }
    parts.extend([
        String::new(),
        "## 关键价位概览".to_string(),
        summarize_levels(&input.levels, input.close),
        String::new(),
        "## 日 K 数据".to_string(),
        format!(
            "以下是该标的最近 {} 个交易日的日 K（JSON，含 OHLCV 与已计算的技术指标，升序）：",
            KLINE_WINDOW
        ),
        "```json".to_string(),
        input.kline_json.clone(),
        "```".to_string(),
    ]);

    match &input.fundamentals_json {
        Some(json) => {
            parts.extend([
                String::new(),
                "## 财务数据".to_string(),
                "以下是该标的最新财务数据（JSON，金额单位为元）：".to_string(),
                "```json".to_string(),
                json.clone(),
                "```".to_string(),
            ]);
        }
        None => {
            let note = match input.asset_type.as_str() {
                "index" => "(该标的为指数：无财务、股本与涨跌停数据。请按系统提示词第 4 节的说明，在基本面/财务面维度给出「接入中」的友好提示，不要编造数据；消息面维度基于价量异动推断即可。)",
                "etf" => "(该标的为 ETF：场内基金无上市公司财务报表、股本与涨跌停口径。请按系统提示词第 4 节的说明，在基本面/财务面维度明确这是 ETF 常态，不要编造公司财务数字，也不要写成「财务接入中」；消息面维度基于价量异动推断即可。)",
                _ => "(该标的暂无财务数据：当前尚未同步财务报表。请按系统提示词第 4 节的说明，在基本面/财务面维度给出「接入中」的友好提示，不要编造数据。)",
            };
            parts.extend([String::new(), "## 财务数据".to_string(), note.to_string()]);
        }
    }

    let focus_instruction = build_focus_instruction(focus, REPORT_NAME);
    if !focus_instruction.is_empty() {
        parts.extend([String::new(), focus_instruction]);
    }

    parts.join("\n")
}

/// Build the LLM message list for one stock analysis.
pub fn build_messages(input: &AnalysisInput, focus: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            role: ChatRole::System,
            content: compose_system_prompt(DEFAULT_PROMPT),
            tool_call_id: None,
            tool_calls: None,
        },
        ChatMessage {
            role: ChatRole::User,
            content: build_user_prompt(input, focus),
            tool_call_id: None,
            tool_calls: None,
        },
    ]
}

/// Build the trimmed JSON the prompt receives.
///
/// Only the whitelisted columns are shipped — the whole wide table would
/// blow the context budget for no analytical gain. Values that are not
/// finite become `null` so the model does not read `NaN` as a number.
pub fn build_kline_json(
    bars: &[crate::models::market::KlineBar],
    ind: &crate::models::market::KlineIndicators,
) -> String {
    fn num(v: Option<f64>) -> serde_json::Value {
        match v {
            Some(v) if v.is_finite() => json!(round4(v)),
            _ => serde_json::Value::Null,
        }
    }
    fn round4(v: f64) -> f64 {
        (v * 10_000.0).round() / 10_000.0
    }

    let rows: Vec<serde_json::Value> = bars
        .iter()
        .enumerate()
        .map(|(i, b)| {
            json!({
                "date": b.ts,
                "open": round4(b.open),
                "high": round4(b.high),
                "low": round4(b.low),
                "close": round4(b.close),
                "volume": b.volume,
                "amount": round4(b.amount),
                "ma5": num(ind.ma5.get(i).copied().flatten()),
                "ma10": num(ind.ma10.get(i).copied().flatten()),
                "ma20": num(ind.ma20.get(i).copied().flatten()),
                "ma60": num(ind.ma60.get(i).copied().flatten()),
                "macd_dif": num(ind.macd.diff.get(i).copied().flatten()),
                "macd_dea": num(ind.macd.dea.get(i).copied().flatten()),
                "macd_hist": num(ind.macd.hist.get(i).copied().flatten()),
                "kdj_k": num(ind.kdj.k.get(i).copied().flatten()),
                "kdj_d": num(ind.kdj.d.get(i).copied().flatten()),
                "kdj_j": num(ind.kdj.j.get(i).copied().flatten()),
                "rsi_14": num(ind.rsi.get(i).copied().flatten()),
                "boll_upper": num(ind.boll.upper.get(i).copied().flatten()),
                "boll_mid": num(ind.boll.mid.get(i).copied().flatten()),
                "boll_lower": num(ind.boll.lower.get(i).copied().flatten()),
                "vol_ma5": num(ind.vol_ma5.get(i).copied().flatten()),
                "turnover_pct": num(ind.turnover.get(i).copied().flatten()),
            })
        })
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_string())
}

/// The slice of the fundamentals the prompt quotes.
fn build_fundamentals_json(f: &crate::models::market::Fundamentals) -> String {
    json!({
        "period_end": f.period_end,
        "announce_date": f.announce_date,
        "industry": f.industry,
        "roe": f.roe,
        "roa": f.roa,
        "gross_margin": f.gross_margin,
        "net_margin": f.net_margin,
        "revenue_yoy": f.revenue_yoy,
        "net_income_yoy": f.net_income_yoy,
        "eps": f.eps,
        "bps": f.bps,
        "debt_to_asset_ratio": f.debt_to_asset_ratio,
        "pe": f.pe,
        "pb": f.pb,
        "market_cap": f.market_cap,
    })
    .to_string()
}

/// 「马上能发」的那部分输入 —— meta(关键价位摘要)只需要这些。
///
/// ★ 财务数据**不在**这里: 它要打好几趟上游(利润表/资产负债表/现金流),
///   慢得很, 而 meta 根本不用它。拆开是为了让第一帧尽快下发
///   (见 `analyze_stock_stream`)。
pub struct AnalysisCore {
    pub code: String,
    pub name: String,
    pub asset_type: String,
    pub close: Option<f64>,
    pub kline_json: String,
    pub levels: std::collections::BTreeMap<String, Vec<PriceLevel>>,
}

/// 组装「马上能发」的部分 —— K 线 + 关键价位 + 名称。
pub async fn assemble_core(state: &AppState, code: &Code) -> AppResult<AnalysisCore> {
    use crate::services::kline::KlineService;
    use crate::services::stocks;

    // 1) Daily bars + the server-computed indicators.
    let mut redis = state.redis.clone();
    let shares = stocks::float_shares(&state.data_sources, &code.symbol, redis.as_mut()).await;
    let kline_svc = KlineService {
        resolver: &state.data_sources,
        metrics: state.kline_metrics.clone(),
    };
    // ★ 日线周期的 id 是 `day` —— 写 `daily` 会被周期白名单判非法,
    //   而那个错误报的是「必填字段缺失」, 跟周期毫无关系(整个个股分析
    //   就是栽在这里)。统一用 `kline::PERIOD_DAY` 常量。
    let kline = kline_svc
        .compute(
            code,
            crate::services::kline::PERIOD_DAY,
            None,
            None,
            shares,
            redis.as_mut(),
        )
        .await?;
    if kline.bars.is_empty() {
        return Err(crate::error::AppError::StrategyNoMarketData);
    }

    // 2) Key price levels from the same bars.
    let bars = &kline.bars;
    let window = bars.len().min(KLINE_WINDOW);
    let recent = &bars[bars.len() - window..];
    // 指标向量与 K 线一一对应 —— 但缓存里的旧数据可能对不齐, 别拿它去切片
    // (越界 = 渲染/请求期 panic)。
    let ind_len = kline.indicators.turnover.len().min(bars.len());
    let turnovers: Vec<Option<f64>> = if ind_len >= window {
        kline.indicators.turnover[ind_len - window..].to_vec()
    } else {
        Vec::new()
    };
    let turnover_values: Vec<f64> = turnovers.iter().filter_map(|v| *v).collect();
    let levels = compute_levels(recent, Some(turnover_values.as_slice()));

    // 3) 标的类型与名称。
    let asset_type: String =
        sqlx::query_scalar("SELECT asset_type FROM instrument_profile WHERE code = $1")
            .bind(&code.bare)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| "stock".to_string());
    // 名称 —— 内存维表(`stock_basic`)优先, 内存检索服务(`instrument_profile`
    // + `stock_basic`)兜底。数据源换成扶摇之后老表可能是空的, 只查
    // `stock_basic` 会让报告里的股票名是空的。
    let name = state
        .profiles
        .get(&code.bare)
        .map(|p| p.name.clone())
        .filter(|n| !n.trim().is_empty())
        .or_else(|| {
            state
                .instruments
                .by_code
                .get(&code.bare)
                .and_then(|idx| state.instruments.all.get(*idx))
                .map(|hit| hit.name.clone())
        })
        .unwrap_or_default();

    let close = kline.bars.last().map(|b| b.close);
    let kline_json = build_kline_json(&kline.bars, &kline.indicators);

    Ok(AnalysisCore {
        code: code.bare.clone(),
        name,
        asset_type,
        close,
        kline_json,
        levels,
    })
}

/// 财务数据 —— 指数/ETF 天生没有; 上游拿不到就留空(报告里写明「接入中」)。
///
/// ★ 这一步要打好几趟上游, 慢 —— 所以它跑在**推流之后**, 不挡第一帧。
pub async fn assemble_fundamentals(
    state: &AppState,
    code: &Code,
    asset_type: &str,
) -> Option<String> {
    use crate::services::stocks;
    if asset_type == "index" || asset_type == "etf" {
        None
    } else {
        let mut redis = state.redis.clone();
        let svc = stocks::make_service(state);
        match svc.fundamentals(code, redis.as_mut()).await {
            Ok(f) => Some(build_fundamentals_json(&f)),
            Err(e) => {
                tracing::warn!(
                    code = %code.bare,
                    error = %e,
                    "stock analysis: fundamentals unavailable"
                );
                None
            }
        }
    }
}

/// Assemble everything the analysis needs from the local + upstream data.
pub async fn assemble_input(state: &AppState, code: &Code) -> AppResult<AnalysisInput> {
    let core = assemble_core(state, code).await?;
    let fundamentals_json = assemble_fundamentals(state, code, &core.asset_type).await;
    Ok(AnalysisInput {
        code: core.code,
        name: core.name,
        asset_type: core.asset_type,
        close: core.close,
        kline_json: core.kline_json,
        levels: core.levels,
        fundamentals_json,
    })
}

/// 跑一个 future, 期间定期发心跳帧。
///
/// ★ 「等财务数据 + 等模型握手」这段可能十几秒没有新帧 —— 代理的空闲超时
///   (nginx 默认 60s)会掐掉连接, 前端只看到一个裸 network error。
///   心跳让连接活着, 用户看到的是「分析中…」而不是「网络错误」。
async fn with_heartbeat<T, F>(tx: &mpsc::Sender<SseFrame<'static>>, fut: F) -> T
where
    F: std::future::Future<Output = T> + Send,
{
    let period = std::time::Duration::from_secs(crate::services::ai_stream::HEARTBEAT_SECONDS);
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(fut);
    loop {
        tokio::select! {
            out = &mut fut => return out,
            _ = ticker.tick() => {
                let _ = tx
                    .send(SseFrame {
                        event: "ping",
                        data: json!({}),
                    })
                    .await;
            }
        }
    }
}

/// Stream one stock analysis.
///
/// The returned receiver yields SSE frames: `analysis.meta` first, then
/// `message.delta` frames, then `message.done` / `error`.
pub async fn analyze_stock_stream(
    state: &AppState,
    user_id: Uuid,
    code: &Code,
    focus: &str,
) -> AppResult<mpsc::Receiver<SseFrame<'static>>> {
    // ① 凭据 —— 缺 Key 当场回错(不进流), 免得前端等一个空流。
    let creds = load_ai_creds(state, user_id).await?;
    // 这只票现在「有人在看」—— 采样器会持续刷新它并推进实时总线。
    // 个股分析页已经不轮询个股详情接口了, 页面的实时价就靠这条推送。
    crate::jobs::market_sampler::track_hot(&state.hot_codes, &code.bare);
    // ② 「马上能发」的部分 —— K 线 + 关键价位。
    let core = assemble_core(state, code).await?;

    let meta = json!({
        "code": core.code,
        "name": core.name,
        "summary": summarize_levels(&core.levels, core.close),
        "close": core.close,
        "levels": core.levels,
        "asset_type": core.asset_type,
    });

    let (out_tx, out_rx) = mpsc::channel::<SseFrame<'static>>(32);

    // ③ 后台任务 —— **第一帧先走**, 再去连模型。
    //
    // ★ 之前是「先连模型、等出字、再把 meta 一起发」—— 前端要等到模型
    //   出第一个字才看到任何东西, 用户盯着空白面板好几秒。
    //   现在 meta 立刻下发(关键价位摘要马上可见), 财务数据与模型连接
    //   都在后台跑 —— 后端一有推送, 前端就出字。
    let llm = state.llm.clone();
    let state_for_task = state.clone();
    let code_for_task = code.clone();
    let focus = focus.to_string();
    let options = ChatOptions {
        base_url: creds.base_url.clone(),
        model: creds.model.clone(),
        temperature: Some(0.5),
        max_tokens: creds.max_tokens,
        system_prompt: None,
        tools: None,
    };
    tokio::spawn(async move {
        // 第一帧 —— 关键价位摘要, 立刻可见。
        let _ = out_tx
            .send(SseFrame {
                event: "analysis.meta",
                data: meta,
            })
            .await;

        // ④ 财务数据 —— 上游慢, 但它只进 prompt, 不影响上面的第一帧。
        //    这段(以及连模型的握手)可能十几秒没有新帧 —— 期间发心跳,
        //    否则代理的空闲超时会掐掉连接, 前端只看到一个裸 network error。
        let fundamentals_json = with_heartbeat(&out_tx, async {
            assemble_fundamentals(&state_for_task, &code_for_task, &core.asset_type).await
        })
        .await;
        let input = AnalysisInput {
            code: core.code.clone(),
            name: core.name.clone(),
            asset_type: core.asset_type.clone(),
            close: core.close,
            kline_json: core.kline_json.clone(),
            levels: core.levels.clone(),
            fundamentals_json,
        };
        let messages = build_messages(&input, &focus);

        // ⑤ 连模型。连不上/报错 → 一条 error 帧(前端照常显示原因)。
        let provider_rx = match with_heartbeat(
            &out_tx,
            llm.chat_stream(&messages, &options, &creds.api_key),
        )
        .await
        {
            Ok(rx) => rx,
            Err(e) => {
                tracing::warn!(error = %e, "个股分析: 模型连接失败");
                let _ = out_tx
                    .send(SseFrame {
                        event: "error",
                        data: json!({ "code": e.code(), "message": e.to_string() }),
                    })
                    .await;
                return;
            }
        };

        // ⑥ 模型出字 → 逐帧推给前端(前端有打字机效果)。
        let mut pump_rx = spawn_sse_pump(provider_rx, map_text_event);
        while let Some(frame) = pump_rx.recv().await {
            if out_tx.send(frame).await.is_err() {
                break;
            }
        }
        let _ = out_tx
            .send(SseFrame {
                event: "done",
                data: json!({}),
            })
            .await;
    });

    Ok(out_rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 输出规范是产品契约 —— 6 个小节的标题与顺序不能漂。
    #[test]
    fn the_default_prompt_carries_all_six_sections() {
        let titles = [
            "### 1. 🧭 一句话定调",
            "### 2. 📈 技术面分析",
            "### 3. 🎯 关键价位",
            "### 4. 💼 基本面与财务面",
            "### 5. 📰 消息面",
            "### 6. ⚠️ 综合研判与风险提示",
        ];
        let mut last = 0usize;
        for title in titles {
            let at = DEFAULT_PROMPT
                .find(title)
                .unwrap_or_else(|| panic!("缺少小节: {title}"));
            assert!(at > last, "小节顺序错了: {title}");
            last = at;
        }

        // 红线那半带着荐股禁令与自检 —— 用户改不掉。
        let composed = compose_system_prompt(DEFAULT_PROMPT);
        for must in [
            "禁止荐股",
            "不做确定性点位预测",
            "输出前自检",
            "本内容由 AI 基于公开行情与财务数据生成",
        ] {
            assert!(composed.contains(must), "红线缺少: {must}");
        }
    }

    /// 两半不重叠 —— 否则红线会写两遍。
    #[test]
    fn the_default_prompt_does_not_carry_the_redlines() {
        assert!(!DEFAULT_PROMPT.contains("硬性约束"));
        assert!(compose_system_prompt(DEFAULT_PROMPT).contains("硬性约束"));
    }

    /// 空的可编辑部分 ⇒ 只剩红线(与大盘复盘同一把尺子)。
    #[test]
    fn an_empty_editable_half_leaves_only_the_redlines() {
        let composed = compose_system_prompt("   \n  ");
        assert_eq!(composed.trim(), REDLINE_PROMPT.trim());
    }

    /// 「写法要求」这一层是复盘提示词最大的增益来源 —— 个股分析也得有。
    #[test]
    fn the_prompt_keeps_the_writing_rules() {
        for must in [
            "结论先行",
            "只解读，不复述",
            "已兑现",
            "待验证",
            "可证伪",
            "不输出思考过程",
        ] {
            assert!(DEFAULT_PROMPT.contains(must), "写法要求缺少: {must}");
        }
    }

    /// 用户消息里写的是「按系统提示词第 4 节说明」—— 那必须真的是基本面那节。
    #[test]
    fn the_fundamentals_section_is_the_fourth_one() {
        let heads: Vec<&str> = DEFAULT_PROMPT
            .lines()
            .filter(|l| l.starts_with("### "))
            .collect();
        assert_eq!(heads.len(), 6, "小节数不对: {heads:?}");
        assert!(
            heads[3].contains("基本面与财务面"),
            "第 4 节不是基本面: {}",
            heads[3]
        );
    }

    /// 个股分析用的 K 线周期必须在白名单里。
    ///
    /// ★ 这里之前写的是 `"daily"` —— 本项目的日线 id 是 `day`。周期校验
    ///   判它非法, 而那个错误报的是「必填字段缺失」, 跟周期毫无关系:
    ///   **AI 个股分析一点就挂**, 而且看不出是哪一环。
    ///
    /// 这条用例把那条链路钉住 —— 失败也必须是**别的**错(没有行情数据 /
    /// 上游不可用), 绝不能是周期非法。
    #[tokio::test]
    async fn the_analysis_period_is_accepted_by_the_kline_service() {
        let state = crate::state::AppState::dummy();
        let code = crate::models::codes::normalize("300433").expect("valid code");
        let err = match assemble_input(&state, &code).await {
            Ok(_) => panic!("没有行情数据 —— 应当报错, 但不能是周期非法"),
            Err(e) => e,
        };
        assert!(
            !matches!(err, crate::error::AppError::ValidationInvalidPeriod(_)),
            "K 线周期写错了: {err}"
        );
    }

    /// 白名单里没有 `daily` —— 免得有人又把它当成年线 id 用。
    #[test]
    fn daily_is_not_a_valid_kline_period() {
        assert!(!crate::services::kline::VALID_PERIODS.contains(&"daily"));
        assert!(crate::services::kline::VALID_PERIODS.contains(&crate::services::kline::PERIOD_DAY));
    }
}
