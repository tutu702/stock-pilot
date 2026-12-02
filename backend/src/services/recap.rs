//! AI 大盘复盘 —— 流式复盘生成。
//!
//! 装配市场总览（指数/宽度/涨跌停/连板/均线站位/情绪）→ 复盘提示词 →
//! 流式调用 LLM → 逐块以 SSE 帧推给前端。
//!
//! 事件顺序（与前端 useRecapStream 对齐）：
//!
//!     recap.meta → message.delta* → (message.done | error) → done
//!
//! 提示词分两半：[`DEFAULT_PROMPT`] 用户可在页面上自定义（存在
//! `user_preference` 的 `recap.prompt`），[`REDLINE_PROMPT`] 是合规红线，
//! 由 [`compose_system_prompt`] 永远拼在最后，不可编辑。

use chrono::{NaiveDate, TimeZone};
use serde::Serialize;
use serde_json::json;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::adapters::llm::{ChatMessage, ChatOptions, ChatRole, StreamEvent};
use crate::error::{AppError, AppResult};
use crate::models::recap::MarketOverview;
use crate::services::ai::{load_ai_creds, SseFrame};
use crate::services::ai_stream::{map_text_event, spawn_sse_pump};
use crate::services::market_overview::{build_market_overview, recap_meta, recap_summary};
use crate::services::prompt_focus::build_focus_instruction;
use crate::state::AppState;

/// 报告名 —— 关注点注入时使用。
const REPORT_NAME: &str = "大盘复盘报告";

fn fmt_pct(v: Option<f64>) -> String {
    match v {
        Some(v) => format!("{v:+.2}%"),
        None => "—".to_string(),
    }
}

/// 指数块。
fn indices_block(overview: &MarketOverview) -> String {
    if overview.indices.is_empty() {
        return "(暂无指数数据)".to_string();
    }
    overview
        .indices
        .iter()
        .map(|i| {
            let price = i
                .price
                .map(|p| format!("{p:.2}"))
                .unwrap_or_else(|| "—".into());
            format!("- {}: {}  {}", i.name, price, fmt_pct(i.change_pct))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 复盘提示词里**用户可改**的那一半 —— 角色设定与写法约束。
///
/// 刻意不给固定章节模板：按栏目逐项填表会把模型训练成数据复读机，产出流水账。
/// 这里约束的是**写法**（结论先行、证据跟着结论走、小标题写观点而不是写栏目），
/// 章节数量与组织方式交给模型按当日矛盾自行决定。
///
/// 「必须覆盖的四个维度」是**内容**约束：读者必须在这四件事上得到明确答案，
/// 但要融进判断段落，不允许退化成四个栏目依次填表。
///
/// 合规红线不在这里，见 [`REDLINE_PROMPT`]：红线是产品设计而不是风格偏好，
/// 用户可以自定义提示词，但不能把红线自定义掉。
pub const DEFAULT_PROMPT: &str = r#"你是一位有 15 年 A 股一线交易经验的市场分析师。

你的复盘是**写给自己看的盘后笔记**：先把今天这盘到底发生了什么想清楚 —— 状态是什么、核心矛盾在哪、哪些是真的、哪些是噪音、哪些已经被价格反映 —— 再把它讲清楚。
不是写材料，不是填模板，不是给第三方看的合规文档。读者只想花两分钟知道今天这盘该怎么理解。

## 怎么写才不像流水账

流水账 = 把数据按类别挨个念一遍（指数一段、家数一段、涨停一段、板块一段）。读者看完什么都记不住，因为所有段落权重相同、没有主次。

正确的写法是**先有判断，再用证据支撑它**：

1. **结论先行**。第一段直接给出今日状态与核心矛盾。不要写「先看指数、再看家数、然后看板块」这种流程叙述。
2. **证据跟着结论走**。不要按数据类目分章。围绕你的判断去组织证据，证据之间要有关系 —— 印证、矛盾、递进、意外 —— 而不是并列陈列。
3. **小标题写观点，不写栏目**。用 3-6 个三级标题（###），标题是**今天的观点句**，不是数据类目名。
   - 反例：盘面总览 / 资金与情绪 / 板块主线 / 风险提示
   - 正例：指数被权重托着，个股其实没跟上 / 涨停家数撑住了，但炸板率在抬头
   标题立不住就不要硬凑小标题，让行文自然衔接。
4. **只解读，不复述**。数据区的数字已经全部给到你了，正文里不要成段罗列原始数字。数字只在支撑某个判断时出现，并且要带对比（比昨日 / 比阈值 / 比近期均值），否则删掉。
5. **分清「已兑现」与「待验证」**。每条驱动都要说清楚它是否已被价格反映，以及后面要看到什么才算证实。
6. **给可证伪的观察点，不是预言**。用「若 X 则 Y」的形式，不要写「后市大概率……」。
7. **密度优先**。每段至少一个可被证伪的判断；宁短勿注水，总字数 1200-1800 字。
8. **不输出思考过程**。禁止「我先按……做结构化复盘」「接下来我们看……」这类元话语，直接给结论。
9. **与数据区的情绪温度保持一致**，不要另起一套说法自相矛盾。

## 必须覆盖的四个维度（写进行文，不要写成栏目清单）

读者必须在这四件事上得到明确答案。覆盖了就融进对应的判断段落，不要单开小节依次填表：

1. **盘面总览** —— 今天到底是普涨、普跌还是分化？指数结构、涨跌分布、量能与赚钱效应说明了什么？
2. **板块主线** —— 资金往哪个方向聚拢、哪个方向在失血？有没有主线，主线是进攻还是防守？（没有板块数据就写「没有板块数据」）
3. **资金情绪** —— 情绪温度由什么构成，强弱分化到什么程度？是普遍回落，还是只有小票在跌？
4. **消息催化** —— 只依据给出的新闻标题判断有没有催化；没有新闻数据就明确说「今天没有接入消息面数据」，不要用「可能」「传闻」代替。

## 输出格式

- Markdown 纯文本。不要 JSON、不要代码块。
- 开头一个引用块（>）写今日定调（1-2 句，必须点出核心矛盾）—— 这就是「一句话定调」。
- 正文 3-6 个三级小节，标题为观点句（见上），并覆盖上面四个维度。
- 结尾一个小节「明日计划」：2-4 个**条件式情景**，每个写成「若 X 则 Y，说明什么结构成立 / 需要防什么 / 该验证什么」。只描述结构与节奏，**不给买卖指令、不给仓位比例**。
- 「明日计划」之后单独一段风险提示（1-2 句）：当前结构里最需要警惕的风险；数据缺口也要在这里点一次。"#;

/// 复盘提示词里**固定追加**的那一半 —— 合规红线与结尾要求。
///
/// 用户自定义提示词只替换 [`DEFAULT_PROMPT`]，这一段永远拼在最后，
/// 所以「不给买卖指令」和免责声明不可能是被改掉的选项。
pub const REDLINE_PROMPT: &str = r#"## 硬性红线（不可协商，与上文冲突时以本节为准）

- **不输出任何交易指令或倾向**：进攻 / 防守 / 加仓 / 减仓 / 轻仓 / 半仓 / 重仓 / 仓位建议 / 低吸 / 反包 / 追高 / 回避 / 逢低 —— 一律不写
- **只陈述数据支撑的事实与结构**；数据不支持就直说「这一项看不出来」，不硬凑
- **不编造未提供的数据**：资金流、北向、个股、龙虎榜、机构动向 —— 没有就是没有，不要用「可能」「市场传闻」包装成事实
- **消息面只能引用下面「近期市场新闻」里列出的标题**；没有列出就不要提任何具体新闻、政策或事件，也不要复述本说明
- 检验标准：换一个中立财经记者能不能写出来？能写就保留，不能就删掉

## 结尾要求

最后单独一行免责声明：
  > 本内容由 AI 基于公开行情数据生成，仅客观陈述市场状态，不构成任何投资建议或买卖指令。交易有风险，入市需谨慎。

现在请基于下方数据写大盘复盘。"#;

/// 自定义提示词的存储上限（按字符计，中文一个字算一个）。
pub const MAX_PROMPT_CHARS: usize = 32_000;

/// 自定义提示词在 `user_preference` 里的键。
pub const PROMPT_PREF_KEY: &str = "recap.prompt";

/// 提示词面板要展示的全部内容。
pub struct RecapPrompt {
    /// 当前生效的可编辑部分（用户自定义，或默认模板）。
    pub prompt: String,
    /// 默认模板，「填入默认模板」用它。
    pub default_prompt: &'static str,
    /// 固定追加的合规红线，前端只读展示。
    pub locked_prompt: &'static str,
    /// 当前用的是自定义提示词而不是默认模板。
    pub is_custom: bool,
    /// 存储上限，前端据此做长度校验。
    pub max_chars: usize,
}

/// 把可编辑部分与固定红线拼成最终的系统提示词。
pub fn compose_system_prompt(prompt: &str) -> String {
    let body = prompt.trim();
    if body.is_empty() {
        return REDLINE_PROMPT.to_string();
    }
    format!("{body}\n\n{REDLINE_PROMPT}")
}

/// 从存储值里取出提示词文本；不合法（空 / 超长）按未设置处理。
fn prompt_from_value(value: Option<&serde_json::Value>) -> Option<String> {
    let raw = value?.get("prompt")?.as_str()?.trim();
    if raw.is_empty() || raw.chars().count() > MAX_PROMPT_CHARS {
        return None;
    }
    Some(raw.to_string())
}

impl RecapPrompt {
    /// 默认模板 —— 没有（或读不到）自定义值时的兜底。
    pub fn default_template() -> Self {
        Self {
            prompt: DEFAULT_PROMPT.to_string(),
            default_prompt: DEFAULT_PROMPT,
            locked_prompt: REDLINE_PROMPT,
            is_custom: false,
            max_chars: MAX_PROMPT_CHARS,
        }
    }

    fn with_custom(prompt: String, is_custom: bool) -> Self {
        Self {
            prompt,
            default_prompt: DEFAULT_PROMPT,
            locked_prompt: REDLINE_PROMPT,
            is_custom,
            max_chars: MAX_PROMPT_CHARS,
        }
    }
}

/// `GET / PUT /api/v1/recap/prompt` 的响应体。
#[derive(Debug, Clone, Serialize)]
pub struct RecapPromptDto {
    /// 编辑框里的内容（当前生效的可编辑部分）。
    pub prompt: String,
    /// 默认模板 —— 「填入默认模板」用。
    pub default_prompt: String,
    /// 固定追加的红线 —— 前端只读展示，保存时不参与。
    pub locked_prompt: String,
    pub is_custom: bool,
    pub max_chars: usize,
}

impl From<&RecapPrompt> for RecapPromptDto {
    fn from(p: &RecapPrompt) -> Self {
        Self {
            prompt: p.prompt.clone(),
            default_prompt: p.default_prompt.to_string(),
            locked_prompt: p.locked_prompt.to_string(),
            is_custom: p.is_custom,
            max_chars: p.max_chars,
        }
    }
}

/// 读取用户的复盘提示词设置。
pub async fn load_prompt(state: &AppState, user_id: Uuid) -> AppResult<RecapPrompt> {
    let stored = crate::services::user_preference::get(state, user_id, PROMPT_PREF_KEY).await?;
    match prompt_from_value(stored.as_ref()) {
        Some(custom) => Ok(RecapPrompt::with_custom(custom, true)),
        None => Ok(RecapPrompt::default_template()),
    }
}

/// 保存自定义提示词；空内容等于恢复默认（删除该条偏好）。
pub async fn save_prompt(
    state: &AppState,
    user_id: Uuid,
    raw: Option<&str>,
) -> AppResult<RecapPrompt> {
    let trimmed = raw.map(str::trim).filter(|s| !s.is_empty());

    match trimmed {
        Some(text) => {
            let chars = text.chars().count();
            if chars > MAX_PROMPT_CHARS {
                return Err(AppError::ValidationPromptTooLong(MAX_PROMPT_CHARS));
            }
            crate::services::user_preference::set(
                state,
                user_id,
                PROMPT_PREF_KEY,
                serde_json::json!({ "prompt": text }),
            )
            .await?;
            Ok(RecapPrompt::with_custom(text.to_string(), true))
        }
        None => {
            crate::services::user_preference::delete(state, user_id, PROMPT_PREF_KEY).await?;
            Ok(RecapPrompt::default_template())
        }
    }
}

/// 生成一次复盘实际要用的提示词。
///
/// 读不到偏好（数据库抖动）时退回默认模板并记日志：提示词不是复盘的阻塞条件，
/// 自定义的用户拿不到默认结果才是问题。
pub async fn effective_prompt(state: &AppState, user_id: Uuid) -> RecapPrompt {
    match load_prompt(state, user_id).await {
        Ok(prompt) => prompt,
        Err(e) => {
            tracing::warn!("recap: custom prompt load failed, using default: {e}");
            RecapPrompt::default_template()
        }
    }
}

/// 盘面数据块（宽度 + 涨跌停 + 量能 + 均线站位）。
fn breadth_block(overview: &MarketOverview) -> String {
    let b = &overview.breadth;
    let lim = &overview.limit;
    let tr = &overview.trend;
    let act = &overview.activity;

    let mut lines = vec![
        format!(
            "- 上涨/下跌/平盘: {} / {} / {}  (上涨占比 {:.1}%)",
            b.up, b.down, b.flat, b.up_pct
        ),
        format!(
            "- 涨停/炸板/跌停: {} / {} / {}  (封板率 {:.0}%, 最高连板 {})",
            lim.limit_up, lim.broken, lim.limit_down, lim.seal_rate, lim.max_boards
        ),
    ];
    if !lim.tiers.is_empty() {
        let tiers: Vec<String> = lim
            .tiers
            .iter()
            .take(5)
            .map(|t| format!("{}板×{}", t.boards, t.count))
            .collect();
        lines.push(format!("- 连板梯队: {}", tiers.join("、")));
    }
    lines.push(format!(
        "- 两市成交额: {:.0} 亿元",
        overview.total_amount / 1e8
    ));
    lines.push(format!(
        "- 均线站位: MA5 {:.0}% / MA20 {:.0}% / MA60 {:.0}%  (60日新高 {} / 新低 {})",
        tr.above_ma5_pct, tr.above_ma20_pct, tr.above_ma60_pct, tr.new_high, tr.new_low
    ));
    lines.push(format!(
        "- 量能: 平均换手 {:.2}%, 量比均值 {:.2}, 放量股占比 {:.1}%",
        act.avg_turnover, act.vol_ratio, act.high_vol_ratio
    ));
    lines.join("\n")
}

/// 情绪块。
fn emotion_block(overview: &MarketOverview) -> String {
    let e = &overview.emotion;
    let mut lines = vec![format!("- 情绪温度: {} ({})", e.score, e.label)];
    if !e.radar.is_empty() {
        let dims: Vec<String> = e
            .radar
            .iter()
            .map(|r| format!("{}{}", r.label, r.value))
            .collect();
        lines.push(format!("- 六维雷达: {}", dims.join("、")));
    }
    lines.join("\n")
}

/// 板块排名块（领涨 / 领跌）。
fn sector_block(overview: &MarketOverview) -> String {
    let fmt = |items: &[crate::models::recap::SectorRankItem]| -> String {
        if items.is_empty() {
            return "—".to_string();
        }
        items
            .iter()
            .take(5)
            .map(|it| {
                let leader = it
                    .leader
                    .as_ref()
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| "—".into());
                format!("{}({:+.2}%,领涨:{})", it.name, it.avg_pct, leader)
            })
            .collect::<Vec<_>>()
            .join("、")
    };
    format!(
        "- 领涨行业: {}\n- 领跌行业: {}",
        fmt(&overview.industry_rank),
        fmt(&overview.industry_lagging)
    )
}

/// The headlines of the recap day — the 消息面 block.
///
/// Only the titles are listed; the model must not invent what is behind
/// them. An empty table is reported as "no news data" rather than
/// silently dropped.
async fn news_block(db: &sqlx::PgPool, as_of: Option<NaiveDate>) -> String {
    let Some(day) = as_of else {
        return "(没有接入消息面数据)".to_string();
    };
    let Some(start) = day.and_hms_opt(0, 0, 0).and_then(|naive| {
        crate::models::market::CST
            .from_local_datetime(&naive)
            .single()
    }) else {
        return "(没有接入消息面数据)".to_string();
    };
    let end = start + chrono::Duration::days(1);
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT title, source FROM news
          WHERE published_at >= $1 AND published_at < $2
          ORDER BY published_at DESC
          LIMIT 15",
    )
    .bind(start)
    .bind(end)
    .fetch_all(db)
    .await
    .unwrap_or_default();
    if rows.is_empty() {
        return "(今天没有接入消息面数据)".to_string();
    }
    rows.iter()
        .map(|(title, source)| match source {
            Some(src) => format!("- {title}（{src}）"),
            None => format!("- {title}"),
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        )
}

/// Build the user message — a compact slice of the market, not the whole
/// wide table. Every number here is quoted by the prompt, so it must be
/// exact.
pub async fn build_user_prompt(
    db: &sqlx::PgPool,
    overview: &MarketOverview,
    focus: &str,
) -> String {
    let as_of = overview
        .as_of
        .map(|d| d.to_string())
        .unwrap_or_else(|| "最新交易日".to_string());

    let mut parts = vec![
        format!("复盘日期: {as_of}"),
        String::new(),
        "## 主要指数".to_string(),
        indices_block(overview),
        String::new(),
        "## 盘面数据".to_string(),
        breadth_block(overview),
        String::new(),
        "## 市场情绪".to_string(),
        emotion_block(overview),
        String::new(),
        "## 行业板块排名".to_string(),
        sector_block(overview),
    ];

    if overview.data_source == "degraded" {
        parts.extend([
            String::new(),
            "## 数据说明".to_string(),
            "本次复盘的部分行情为上游缓存的最后已知值，可能不是最新成交。请在报告中说明数据时效性。"
                .to_string(),
        ]);
    }

    // The local wide table lags behind the live market — say so, and say
    // which numbers are missing because of it.
    if let (Some(as_of), Some(local)) = (overview.as_of, overview.local_date) {
        if as_of > local {
            parts.extend([
                String::new(),
                "## 数据说明".to_string(),
                format!(
                    "本地日线宽表只到 {local}，本次复盘用的是 {as_of} 的实时快照。涨跌分布、量比、均线站位、连板梯队这些需要历史的数据今天缺失，请直接说明，不要用 0 当成真实值。"
                ),
            ]);
        }
    }

    parts.extend([
        String::new(),
        "## 近期市场新闻".to_string(),
        news_block(db, overview.as_of).await,
    ]);

    let focus_instruction = build_focus_instruction(focus, REPORT_NAME);
    if !focus_instruction.is_empty() {
        parts.extend([String::new(), focus_instruction]);
    }

    parts.join("\n")
}

/// Build the LLM message list for one recap.
///
/// The system prompt is always the user's editable part **plus** the fixed
/// redline block — composing it here is what makes the redlines impossible
/// to drop from a custom prompt.
pub async fn build_messages(
    db: &sqlx::PgPool,
    overview: &MarketOverview,
    focus: &str,
    prompt: &RecapPrompt,
) -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            role: ChatRole::System,
            content: compose_system_prompt(&prompt.prompt),
            tool_call_id: None,
            tool_calls: None,
        },
        ChatMessage {
            role: ChatRole::User,
            content: build_user_prompt(db, overview, focus).await,
            tool_call_id: None,
            tool_calls: None,
        },
    ]
}

/// Stream one market recap.
///
/// The returned receiver yields SSE frames: recap.meta first, then
/// message.delta frames, then message.done / error.
pub async fn recap_stream(
    state: &AppState,
    user_id: Uuid,
    as_of: Option<NaiveDate>,
    focus: &str,
) -> AppResult<mpsc::Receiver<SseFrame<'static>>> {
    let overview = build_market_overview(state, as_of).await?;
    if overview.as_of.is_none() {
        return Err(crate::error::AppError::StrategyNoMarketData);
    }

    let creds = load_ai_creds(state, user_id).await?;
    let prompt = effective_prompt(state, user_id).await;
    let messages = build_messages(&state.db, &overview, focus, &prompt).await;
    let options = ChatOptions {
        base_url: creds.base_url.clone(),
        model: creds.model.clone(),
        temperature: Some(0.5),
        // 不限制输出：推理型模型的思考 token 计入 max_tokens 预算，固定上限
        // 会把正文挤光。
        max_tokens: creds.max_tokens,
        system_prompt: None,
        tools: None,
    };

    let provider_rx = state
        .llm
        .chat_stream(&messages, &options, &creds.api_key)
        .await?;

    let (out_tx, out_rx) = mpsc::channel::<SseFrame<'static>>(32);
    // The meta frame goes out before the first token so the UI can render
    // the emotion light and the summary line immediately.
    let meta = recap_meta(&overview);
    let pump_rx = spawn_sse_pump(provider_rx, map_text_event);
    tokio::spawn(async move {
        let _ = out_tx
            .send(SseFrame {
                event: "recap.meta",
                data: meta,
            })
            .await;
        let mut pump_rx = pump_rx;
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

/// The non-streaming variant, used by the scheduled recap job.
///
/// Returns the full Markdown body, or None when the model produced
/// nothing.
pub async fn recap_once(
    state: &AppState,
    user_id: Uuid,
    as_of: Option<NaiveDate>,
    focus: &str,
) -> (Option<String>, MarketOverview) {
    let overview = match build_market_overview(state, as_of).await {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!("recap_once: overview failed: {e}");
            return (None, MarketOverview::default());
        }
    };

    let creds = match load_ai_creds(state, user_id).await {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("recap_once: credentials missing: {e}");
            return (None, overview);
        }
    };

    let prompt = effective_prompt(state, user_id).await;
    let messages = build_messages(&state.db, &overview, focus, &prompt).await;
    let options = ChatOptions {
        base_url: creds.base_url.clone(),
        model: creds.model.clone(),
        temperature: Some(0.5),
        max_tokens: creds.max_tokens,
        system_prompt: None,
        tools: None,
    };

    let mut rx = match state
        .llm
        .chat_stream(&messages, &options, &creds.api_key)
        .await
    {
        Ok(rx) => rx,
        Err(e) => {
            tracing::warn!("recap_once: provider failed: {e}");
            return (None, overview);
        }
    };

    let mut content = String::new();
    let mut failed = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            StreamEvent::Token(t) => content.push_str(&t),
            StreamEvent::Error(_) => {
                failed = true;
                break;
            }
            _ => {}
        }
    }
    if failed || content.is_empty() {
        return (None, overview);
    }
    (Some(content), overview)
}

/// One-line summary of a recap overview — reused by the meta frame.
pub fn summary_of(overview: &MarketOverview) -> String {
    recap_summary(overview)
}

// ─── Unit tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compose_appends_the_locked_redlines() {
        let composed = compose_system_prompt("只写三句话。");
        assert!(composed.starts_with("只写三句话。"));
        assert!(composed.contains("硬性红线"));
        assert!(composed.contains("不构成任何投资建议或买卖指令"));
    }

    #[test]
    fn compose_of_empty_prompt_is_still_the_redlines() {
        // 用户把编辑框清空 → 仍然只剩红线，不会变成无约束提示词。
        let composed = compose_system_prompt("   \n  ");
        assert_eq!(composed.trim(), REDLINE_PROMPT.trim());
    }

    #[test]
    fn default_prompt_does_not_carry_the_redlines() {
        // 两半不重叠，否则自定义一次红线就出现三遍。
        assert!(!DEFAULT_PROMPT.contains("硬性红线"));
        assert!(compose_system_prompt(DEFAULT_PROMPT).contains("硬性红线"));
    }

    #[test]
    fn prompt_from_value_accepts_a_saved_string() {
        let value = json!({ "prompt": "  今天的重点是量能  " });
        assert_eq!(
            prompt_from_value(Some(&value)).as_deref(),
            Some("今天的重点是量能")
        );
    }

    #[test]
    fn prompt_from_value_rejects_empty_and_oversized() {
        assert_eq!(prompt_from_value(None), None);
        assert_eq!(prompt_from_value(Some(&json!({ "prompt": "  " }))), None);
        assert_eq!(prompt_from_value(Some(&json!("bare string"))), None);
        let long = "字".repeat(MAX_PROMPT_CHARS + 1);
        assert_eq!(prompt_from_value(Some(&json!({ "prompt": long }))), None);
        let exact = "字".repeat(MAX_PROMPT_CHARS);
        assert_eq!(
            prompt_from_value(Some(&json!({ "prompt": exact }))).map(|s| s.chars().count()),
            Some(MAX_PROMPT_CHARS)
        );
    }

    #[test]
    fn default_template_reports_itself_as_not_custom() {
        let prompt = RecapPrompt::default_template();
        assert!(!prompt.is_custom);
        assert_eq!(prompt.prompt, DEFAULT_PROMPT);
        assert_eq!(prompt.max_chars, MAX_PROMPT_CHARS);
    }
}
