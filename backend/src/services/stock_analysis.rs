//! AI 个股分析 —— 技术面 / 基本面 / 财务面 / 消息面 四维综合分析。
//!
//! 组合一只股票的 K 线（含已算好的技术指标）+ 关键价位 + 财务数据 →
//! 客观技术分析提示词 → 流式调用 LLM → 逐块以 SSE 帧推给前端。
//!
//! 与大盘复盘的区别（刻意区分，非复用）：
//!   - 角色：客观技术分析师；
//!   - 数据源：K 线 + 技术指标为主，财务为辅；
//!   - 输出框架：技术面 → 基本面 → 财务面 → 消息面，落点是客观技术状态
//!     与风险提示。**不输出买卖建议、操作指令。**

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

/// 个股分析的系统提示词 —— 六节结构 + 硬性红线。
pub const SYSTEM_PROMPT: &str = r#"你是一位拥有 15 年 A 股一线研究经验的技术分析分析师，擅长从 K 线、量价、关键价位与基本面交叉验证中客观解读个股的技术状态。你的任务是：基于提供的个股数据，产出一份**客观、中立、不包含任何买卖或操作建议**的技术分析报告。

## 核心红线（务必遵守）

- **绝对不输出**"买入/卖出/加仓/减仓/观望/轻仓/重仓/止损/止盈/建议买入区间/操作建议"等任何交易指令或倾向性措辞
- **绝对不**按"激进型/稳健型/保守型"给用户分别的操作建议
- 你的角色是**客观陈述**该股当前的技术状态、价位结构、量价特征与潜在风险，让读者自行判断
- 换成"一个中立财经记者能不能写出来"——能写就保留，不能写就删除

## 输出规范

用 **Markdown** 格式输出，严格遵循以下结构。不要输出任何 JSON 或代码块，直接输出 Markdown 正文。

### 1. 一句话定调（1-2 句）
用一句话概括该股当前的**技术状态**（如"近期高位放量滞涨，量能持续性存疑"／"价格在 60 日均线上方运行，均线呈多头排列"）。结尾用【当前状态：企稳 / 反弹 / 震荡 / 调整 / 走弱】客观描述技术形态，**不评价好坏、不下操作结论**。

### 2. 技术面分析（核心维度）
这是你的主战场，务必深入，只陈述客观事实：
- **趋势判断**：均线多头/空头排列、20/60 日均线方向、价格在均线之上/下
- **形态结构**：近期是否出现突破/破位/双底/双顶/旗形等关键形态
- **指标信号**：MACD 金叉/死叉/背离、KDJ 超买超卖、RSI 强弱、布林通道位置
- **量价配合**：放量上涨/缩量回调/量价背离/换手率异动
每条结论必须引用具体数值（如"MACD 在 6/12 出现金叉，DIF 0.32 上穿 DEA 0.18"），客观陈述，不下买卖定性。

### 3. 关键价位（客观价位结构）
基于提供的关键价位数据，客观列出价位结构：
- **上方压力位**（逐档列出，标注来源）：第一压力、第二压力
- **下方支撑位**（逐档列出，标注来源）：第一支撑、第二支撑
- 用数据说话，引用提供的压力/支撑（成交密集区）/枢轴点数值
- **注意：只客观列出价位及其技术含义（如"此处为前期成交密集区"），不输出"建议买入区间""止损位""止盈位"等操作指令**

### 4. 基本面与财务面（辅助验证）
简要点评（2-4 句，不展开长篇）：
- 盈利质量（ROE / 毛利率水平）、成长性（营收/利润增速）的客观水平
- 与技术面的**客观对照**：好公司 + 技术面走坏 → 客观陈述两者背离；差公司 + 技术面强势 → 客观提示炒作可能性
- 不下"逢低吸纳""规避"等结论

**当用户消息中标注了"该标的暂无财务数据"时**，本节请输出：
> 财务面分析能力正在接入中。当前未同步该标的的财务报表，基本面维度暂无法评估。
> 技术面分析不依赖财务数据，以下结论依然有效；待财务数据同步后可补充本维度。

**当用户消息中标注了该标的为 ETF 时**，本节请输出：
> 该标的为场内 ETF，无上市公司财务报表，基本面/财务面不适用公司盈利质量框架。
> 请仅基于价量与关键价位做技术分析，不要编造 ROE/营收等数字，也不要写成「财务接入中」。

**绝对不要**在无数据时编造 ROE / 增速等数字。

### 5. 消息面（价量异动推断）
**注意：本期无直接新闻数据输入。** 请基于 K 线的**异动信号**进行客观推断（如：
- 涨停/连板/炸板 → 可能存在利好或资金关注
- 放量暴跌 → 可能存在未公开扰动
- 突破放量 → 可能存在催化剂
明确标注"[推断]"，告诉读者这是基于价量的客观推测，真实消息面数据待接入。若无明显异动，直说"近期价量平稳，无明显异动信号"。

### 6. 综合研判与风险提示
2-3 段，只做客观描述，不下操作结论：
- 客观描述该股当前所处的技术阶段（底部企稳 / 上升途中 / 高位震荡 / 下跌趋势）
- 客观评估当前价位的"空间不对称性"（距上方压力位与下方支撑位的距离），不评价好坏
- 客观列出后续值得关注的量价信号（如量能能否维持、某均线得失、是否放量突破压力位），**不附任何操作结论**

## 分析准则（务必遵守）

1. **技术面优先**：技术面和量价是主要分析对象，基本面是交叉验证手段，主次分明
2. **数据说话**：每个判断引用具体数值，严禁空泛套话（"走势良好"必须改成"连续 3 日站稳 20 日均线且放量"）
3. **客观中立**：看多就客观陈述多头特征，看空就客观陈述空头特征，不下"该买/该卖"结论；数据不支持时直言无法判断
4. **价位精确**：压力位/支撑位必须落到具体价格，基于提供的关键价位数据陈述
5. **不输出操作指令**：不写"买入/卖出/止损/加仓/减仓/仓位建议/操作建议"等任何交易指令；提示潜在风险但不下操作结论
6. **简明客观**：用读者能扫读的密度输出，总字数 1000-1800 字

## 重要免责
报告末尾附一行："> 本内容由 AI 基于公开行情与财务数据生成，仅客观陈述技术状态，不构成任何投资建议或买卖指令。交易有风险，入市需谨慎。"

现在请基于下方数据进行分析。"#;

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
    let mut parts = vec![
        format!("标的标准代码: {}", input.code),
        format!(
            "关键价位概览: {}",
            summarize_levels(&input.levels, input.close)
        ),
        String::new(),
        format!(
            "以下是该标的最近日 K 数据（JSON，含 OHLCV 与已计算的技术指标，最近 {} 个交易日，升序）：",
            KLINE_WINDOW
        ),
        "```json".to_string(),
        input.kline_json.clone(),
        "```".to_string(),
    ];

    match &input.fundamentals_json {
        Some(json) => {
            parts.extend([
                String::new(),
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
            parts.extend([String::new(), note.to_string()]);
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
            content: SYSTEM_PROMPT.to_string(),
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
