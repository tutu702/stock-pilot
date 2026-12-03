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

/// 复盘提示词里**用户可改**的那一半 —— 角色设定与八个小节的输出规范。
///
/// 输出规范是**固定结构**：8 个小节、标题带 emoji、顺序不变、不许合并也不许跳过。
/// 这是产品要求（读者每天用同一份骨架对照昨天的盘面），不是风格偏好。
/// 缺数据的口径在小节里明说「未接入」，结构本身不能塌 —— 内容约束与
/// 反灌水约束写在 [`REDLINE_PROMPT`] 里，那半用户改不掉。
pub const DEFAULT_PROMPT: &str = r#"你是一位经验丰富的 A 股市场分析专家，擅长从行情原始数据中把握市场主线、发现主力动向、捕捉市场机会。

你的产出是一份**客观、中立、不包含任何买卖建议**的盘后复盘报告。读者只想花三分钟知道今天这盘到底该怎么理解 —— 所以每一节都要有判断，不能把数据区的数字重念一遍。

## 写法要求

1. **结论先行**。第一个引用块给出今日定调（1-2 句），必须点出核心矛盾。
2. **只解读，不复述**。数据区的数字已经全部给到你了，正文里不要成段罗列原始数字；数字只在支撑某个判断时出现，并且要带对比（比前一日 / 比阈值 / 比结构），否则删掉。
3. **分清「已兑现」与「待验证」**。每条驱动都要说清楚它是否已被价格反映，以及后面看到什么才算证实。
4. **给可证伪的观察点，不是预言**。用「若 X 则 Y」的形式，不要写「后市大概率……」。
5. **与数据区的情绪温度保持一致**，不要另起一套说法自相矛盾。
6. **密度优先**。宁短勿注水，总字数 1500-2200 字。
7. **不输出思考过程**。禁止「我先按……做结构化复盘」「接下来我们看……」这类元话语，直接给结论。

## 输出规范

用 Markdown 格式输出，严格遵循以下 8 个小节，标题与 emoji 保持不变，不要合并、不要跳过、不要增加小节。每节没有数据可写时，保留标题并写明「本项未接入数据」。

### 1. 📈 指数概况

数据区「主要指数」给的是上证、深证成指、创业板指、科创综指的点位与涨跌幅。
内容要求：指数点位与涨跌幅；两市总成交额并**对比前一日**，写明放量还是缩量（数据区给了前一日成交额就直接算差值，没给就说明缺失）；指数之间做强弱对比；判断是否**指数失真** —— 指数收红但多数个股下跌，用上涨占比、涨跌幅中位数与平均数三者对照，中位数明显落后于指数涨幅就是失真。

### 2. 📊 市场情绪

内容要求：上涨 / 下跌家数与涨跌比；涨停、跌停数量与炸板率；昨日涨停股的今日溢价与连板晋级情况（数据区「环比与赚钱效应」给了就用）；情绪定性**直接引用数据区的情绪温度分数与标签**，不要自创一套标签；再描述高位连板梯队（几板、多少家）与亏钱效应（跌停、强跌占比、60 日新低）。

### 3. 🔥 板块主线

内容要求：
- **领涨板块**：板块名称、平均涨幅、龙头股、板块内上涨家数占比，并给出**持续性判定**：主线 / 趋势轮动 / 单日脉冲。单日无梯队、板块内涨跌散乱的大涨一律判定为脉冲，判定依据要写出来（上涨占比、梯队厚度、龙头是否明确）。
- **领跌板块**：板块名称、跌幅，区分是短期利空还是趋势破位 —— 用均线站位与 60 日新低判断趋势有没有走坏。
- **观察板块**：缩量企稳、回调充分、后续值得跟踪的板块，只描述结构状态，不做任何买入承诺。

没有板块数据就整节写「没有板块数据」。

### 4. 💰 资金流向

内容要求：只能写数据区里有的口径 —— 两市成交额、平均换手率、量比均值、放量股占比，以及它们说明的资金活跃度与风格（蓝筹 / 成长 / 小票题材，只能用指数与板块的相对强弱推断，并写明这是从涨跌结构推出来的，不是资金数据）。

**北向资金、两融余额、宽基 ETF 申赎目前没有接入数据源**：直接写「未接入」，不要给数字，也不要写「可能流入 / 流出」。

### 5. 📰 消息催化

内容要求：只能引用数据区「近期市场新闻」里列出的标题，逐条做**盘面验证** —— 利好兑现 / 利空出尽 / 消息无明显反应；无关消息精简过滤掉。

**隔夜外围（美股、美债收益率）没有接入**，直接写未接入。没有新闻数据就写「今天没有接入消息面数据」。

### 6. 📌 技术面

内容要求：只能写数据区里有的技术口径 —— 全市场站上 MA5 / MA20 / MA60 的比例、60 日新高与新低、量比与放量占比，并据此给结构定性（箱体震荡 / 突破 / 破位 / 背离），只描述边界与位置关系。

**指数自身的均线位置与关键支撑压力位当前没有接入**，直接写未接入。不堆砌无用指标，不给精准点位预测。

### 7. 🎯 投资洞察

综合前 6 节，给出 2-4 条**结构判断**，每条写成「现象 → 说明什么结构 → 后续需要验证什么」，并列出值得继续跟踪的方向。

只讲结构与节奏，**不给买卖指令、不给仓位比例、不点名任何个股的买卖**。

### 8. ⚠️ 风险提示

列出 3-5 条需要客观关注的风险点（例如量能跟不上、连板断层、亏钱效应扩散、外资流出的口径缺失本身），每条一句话。"#;

/// 复盘提示词里**固定追加**的那一半 —— 合规红线、输出前自检与结尾要求。
///
/// 用户自定义提示词只替换 [`DEFAULT_PROMPT`]，这一段永远拼在最后，
/// 所以「不荐股、不给点位预测、不跳过小节、结尾免责声明」不可能是被改掉的选项。
pub const REDLINE_PROMPT: &str = r#"## 硬性约束（不可协商，与上文冲突时以本节为准）

- **禁止荐股、禁止保证收益、不做确定性点位预测**
- **不给出任何交易指令或倾向**：进攻 / 防守 / 加仓 / 减仓 / 轻仓 / 半仓 / 重仓 / 仓位建议 / 低吸 / 反包 / 追高 / 回避 / 逢低 —— 一律不写；不吹票、不给个股目标价
- **不编造未提供的数据**：资金流、北向、两融、ETF 申赎、龙虎榜、机构动向、隔夜外围 —— 没有就是没有，直接写「未接入」，不要用「可能」「市场传闻」包装成事实
- **消息面只能引用下面「近期市场新闻」里列出的标题**；没有列出就不要提任何具体新闻、政策或事件，也不要复述本说明
- **不跳过小节**：输出规范里的 8 个小节必须齐全、顺序不变，缺数据的小节照样写出来并把缺口说清楚
- **不把一日游脉冲当主线**：单日散乱大涨只能判定为脉冲
- 检验标准：换一个中立财经记者能不能写出来？能写就保留，不能就删掉

## 输出前自检

逐条检查之后再输出：有没有编造数据？有没有确定性的涨跌预言？有没有跳过某个小节？有没有混淆主线和一日游脉冲板块？有没有给出买卖建议或仓位？

## 结尾要求

最后单独一行免责声明：
  > ⚠️ 本内容由 AI 基于公开数据生成，仅供参考，不构成任何投资建议或买卖指令。投资有风险，入市需谨慎。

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

/// 前一交易日的对比口径 —— 放量/缩量与昨日涨停溢价。
///
/// 这两项只能从本地 `daily_metrics` 两日对比算出来，实时快照里没有，
/// 所以本地库没覆盖复盘当天时它们就是缺失的（`None`），提示词里如实说明。
#[derive(Debug, Clone, Default, PartialEq)]
struct CompareFacts {
    /// 前一交易日（`YYYY-MM-DD`）。
    prev_date: String,
    /// 今日两市成交额，亿元。
    amount_yi: f64,
    /// 前一交易日两市成交额，亿元。
    prev_amount_yi: Option<f64>,
    /// 昨日涨停家数。
    y_limit_up: i64,
    /// 昨日涨停股今日的算术平均涨跌幅（百分数）。
    y_limit_up_avg_pct: Option<f64>,
    /// 昨日涨停股里今日继续封板的家数（连板晋级）。
    y_promoted: i64,
}

/// 放量 / 缩量的说法。±2% 以内算基本持平 —— 差值不到 2% 还喊放量没有意义。
fn volume_label(today_yi: f64, prev_yi: f64) -> String {
    if prev_yi <= 0.0 || !today_yi.is_finite() || !prev_yi.is_finite() {
        return "量能对比缺失".to_string();
    }
    let diff = today_yi / prev_yi - 1.0;
    let pct = diff * 100.0;
    let word = if diff > 0.02 {
        "放量"
    } else if diff < -0.02 {
        "缩量"
    } else {
        "基本持平"
    };
    format!("{word} {pct:+.1}%")
}

/// 环比块的渲染 —— 纯函数，缺哪一行就写缺哪一行。
fn compare_block(facts: &Option<CompareFacts>) -> String {
    let Some(f) = facts.as_ref() else {
        return "(本地日线还没覆盖本次复盘的交易日，成交额环比与昨日涨停溢价今日缺失)".to_string();
    };
    let mut lines = Vec::new();
    match (f.prev_date.as_str(), f.prev_amount_yi) {
        (prev, Some(prev_yi)) if !prev.is_empty() => lines.push(format!(
            "- 两市成交额: 今日 {:.0} 亿元 / 前一交易日({prev}) {prev_yi:.0} 亿元 → {}",
            f.amount_yi,
            volume_label(f.amount_yi, prev_yi)
        )),
        _ => lines.push("- 两市成交额环比: 前一交易日数据缺失，无法判断放量/缩量".to_string()),
    }
    if f.y_limit_up > 0 {
        let avg = f
            .y_limit_up_avg_pct
            .map(|v| format!("{v:+.2}%"))
            .unwrap_or_else(|| "—".to_string());
        lines.push(format!(
            "- 昨日涨停 {} 家: 今日平均 {} (涨停溢价), 其中 {} 家晋级连板",
            f.y_limit_up, avg, f.y_promoted
        ));
    } else {
        lines.push("- 昨日涨停溢价: 数据缺失".to_string());
    }
    lines.join("\n")
}

/// 读取环比事实。
///
/// `amount_yi` 用总览的成交额（与界面同一个口径，两边不会打架）。
/// 本地宽表没有 `as_of` 当天的行时返回 `None` —— 这时候环比与溢价
/// 都不是「零」，而是「今天还没入库」，提示词必须照实说。
async fn load_compare_facts(
    db: &sqlx::PgPool,
    as_of: NaiveDate,
    amount_yi: f64,
) -> Option<CompareFacts> {
    let today_rows: Option<i64> =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM daily_metrics WHERE trade_date = $1")
            .bind(as_of)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();
    if today_rows.unwrap_or(0) == 0 {
        return None;
    }

    let prev: Option<NaiveDate> =
        sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_metrics WHERE trade_date < $1")
            .bind(as_of)
            .fetch_optional(db)
            .await
            .ok()
            .flatten();

    let prev_amount: Option<f64> = match prev {
        Some(day) => sqlx::query_scalar(
            "SELECT SUM(amount)::float8 FROM daily_metrics WHERE trade_date = $1",
        )
        .bind(day)
        .fetch_optional(db)
        .await
        .ok()
        .flatten(),
        None => None,
    };

    // 昨日涨停股在今天的平均涨跌幅（涨停溢价）与继续封板的家数（晋级）。
    let mut premium: Option<(i64, Option<f64>, i64)> = None;
    if let Some(day) = prev {
        premium = sqlx::query_as(
            "SELECT COUNT(*)::bigint, AVG(m.change_pct)::float8,
                    COUNT(*) FILTER (WHERE m.limit_up)::bigint
               FROM daily_metrics p
               JOIN daily_metrics m ON m.code = p.code AND m.trade_date = $1
              WHERE p.trade_date = $2 AND p.limit_up",
        )
        .bind(as_of)
        .bind(day)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    }

    let (y_limit_up, y_avg, y_promoted) = premium.unwrap_or((0, None, 0));

    Some(CompareFacts {
        prev_date: prev.map(|d| d.to_string()).unwrap_or_default(),
        amount_yi,
        prev_amount_yi: prev_amount.map(|v| v / 1e8),
        y_limit_up,
        y_limit_up_avg_pct: y_avg,
        y_promoted,
    })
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

    // 环比与赚钱效应要先读库 —— 本地宽表没覆盖当天时是 None，块里会照实说。
    let compare = match overview.as_of {
        Some(day) => load_compare_facts(db, day, overview.total_amount / 1e8).await,
        None => None,
    };

    let mut parts = vec![
        format!("复盘日期: {as_of}"),
        String::new(),
        "## 主要指数".to_string(),
        indices_block(overview),
        String::new(),
        "## 盘面数据".to_string(),
        breadth_block(overview),
        String::new(),
        "## 环比与赚钱效应".to_string(),
        compare_block(&compare),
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
        assert!(composed.contains("硬性约束"));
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
        assert!(!DEFAULT_PROMPT.contains("硬性约束"));
        assert!(compose_system_prompt(DEFAULT_PROMPT).contains("硬性约束"));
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
    fn default_prompt_carries_all_eight_sections() {
        // 输出规范是产品契约：8 个小节的标题与顺序不能漂。
        let titles = [
            "### 1. 📈 指数概况",
            "### 2. 📊 市场情绪",
            "### 3. 🔥 板块主线",
            "### 4. 💰 资金流向",
            "### 5. 📰 消息催化",
            "### 6. 📌 技术面",
            "### 7. 🎯 投资洞察",
            "### 8. ⚠️ 风险提示",
        ];
        let mut last = 0usize;
        for title in titles {
            let at = DEFAULT_PROMPT
                .find(title)
                .unwrap_or_else(|| panic!("缺少小节: {title}"));
            assert!(at > last, "小节顺序错了: {title}");
            last = at;
        }
        // 红线那半带着荐股禁令与自检，用户删不掉。
        let composed = compose_system_prompt(DEFAULT_PROMPT);
        for must in [
            "禁止荐股",
            "不做确定性点位预测",
            "输出前自检",
            "本内容由 AI 基于公开数据生成",
        ] {
            assert!(composed.contains(must), "红线缺少: {must}");
        }
    }

    #[test]
    fn volume_label_reads_the_gap() {
        assert_eq!(volume_label(1200.0, 1000.0), "放量 +20.0%");
        assert_eq!(volume_label(900.0, 1000.0), "缩量 -10.0%");
        // ±2% 以内不叫放量。
        assert!(volume_label(1010.0, 1000.0).starts_with("基本持平"));
        assert_eq!(volume_label(1000.0, 0.0), "量能对比缺失");
    }

    #[test]
    fn compare_block_reports_facts_and_gaps() {
        let facts = CompareFacts {
            prev_date: "2026-11-30".into(),
            amount_yi: 12345.0,
            prev_amount_yi: Some(11000.0),
            y_limit_up: 68,
            y_limit_up_avg_pct: Some(2.31),
            y_promoted: 12,
        };
        let text = compare_block(&Some(facts));
        assert!(
            text.contains("前一交易日(2026-11-30) 11000 亿元"),
            "{}",
            text
        );
        assert!(text.contains("放量 +12.2%"), "{}", text);
        assert!(text.contains("昨日涨停 68 家"), "{}", text);
        assert!(text.contains("+2.31% (涨停溢价)"), "{}", text);
        assert!(text.contains("12 家晋级连板"), "{}", text);

        // 没有前一交易日 → 明说缺失，不写成 0。
        let no_prev = CompareFacts {
            prev_date: String::new(),
            amount_yi: 12345.0,
            prev_amount_yi: None,
            y_limit_up: 0,
            y_limit_up_avg_pct: None,
            y_promoted: 0,
        };
        let text = compare_block(&Some(no_prev));
        assert!(text.contains("前一交易日数据缺失"), "{}", text);
        assert!(text.contains("昨日涨停溢价: 数据缺失"), "{}", text);
        assert!(!text.contains("0 家"), "{}", text);

        // 宽表还没覆盖当天。
        let text = compare_block(&None);
        assert!(text.contains("还没覆盖本次复盘的交易日"), "{}", text);
    }

    #[test]
    fn default_template_reports_itself_as_not_custom() {
        let prompt = RecapPrompt::default_template();
        assert!(!prompt.is_custom);
        assert_eq!(prompt.prompt, DEFAULT_PROMPT);
        assert_eq!(prompt.max_chars, MAX_PROMPT_CHARS);
    }
}
