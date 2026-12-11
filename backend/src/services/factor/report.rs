//! 因子检验的**编排层**（方案 §6.6 / §10.1）—— 把面板、物化、检验、落库串起来。
//!
//! 分层（`AGENTS.md` §2）：
//!
//! ```text
//! routes/factor.rs
//!   → services/factor/report.rs   ← 本文件（编排 + SQL 下沉）
//!     → services/factor/panel.rs  （装载长表面板）
//!     → services/factor/materialize.rs（物化因子列）
//!     → services/factor/validate.rs（纯计算：IC / 分层 / 多空）
//!     → repositories/factor.rs（SQL）
//! ```
//!
//! ★ **因子只在 Rust 侧算**（`AGENTS.md` §3）：本文件从面板物化因子列，
//!   再把**列**喂给 `validate` —— `validate` 是纯 Rust，不碰 polars，
//!   两侧不可能算出不一样的数。

use chrono::NaiveDate;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::services::factor::materialize;
use crate::services::factor::panel::Panel;
use crate::services::factor::validate::{
    self, CostModel, GroupWeighting, Rebalance, Sample, ValidationConfig,
};
use crate::services::factor::{registry, store};

/// 批量检验的护栏（方案 §6.6：≤ 96 因子 / ≤ 1000 标的 / 默认 180 交易日）。
pub const MAX_BATCH_FACTORS: usize = 96;
/// 单次批量检验的标的数上限。
pub const MAX_BATCH_SYMBOLS: usize = 1000;
/// 单次批量检验的交易日数上限。
pub const MAX_BATCH_DAYS: usize = 180;
/// 单次同步试算的交易日数上限（`/factors/trial`，方案 §10.1：20..120）。
pub const MAX_TRIAL_DAYS: usize = 120;
/// 单次同步试算的最少交易日数。
pub const MIN_TRIAL_DAYS: usize = 20;

/// 一次检验的请求（`POST /factors/report`）。
#[derive(Debug, Clone)]
pub struct ReportRequest {
    /// 因子 id（内置目录或用户因子）。
    pub factor_id: String,
    /// 区间起。
    pub start: NaiveDate,
    /// 区间止。
    pub end: NaiveDate,
    /// 前向收益天数。
    pub horizon: u32,
    /// 调仓频率。
    pub rebalance: Rebalance,
    /// 分层数。
    pub n_groups: u8,
    /// 权重方式。
    pub weighting: GroupWeighting,
    /// 资产类别。
    pub asset_type: String,
    /// 成本模型。
    pub cost: CostModel,
    /// 标的池（`None` = 全市场）。
    pub symbols: Option<Vec<String>>,
}

/// 批量检验的请求（`POST /factors/batch-report`）。
#[derive(Debug, Clone)]
pub struct BatchReportRequest {
    /// 因子 id 列表（≤ 96）。
    pub factor_ids: Vec<String>,
    /// 标的池（≤ 1000）。
    pub symbols: Option<Vec<String>>,
    /// 交易日数（≤ 180）。
    pub days: usize,
    /// 前向收益天数。
    pub horizon: u32,
    /// 调仓频率。
    pub rebalance: Rebalance,
    /// 分层数。
    pub n_groups: u8,
    /// 权重方式。
    pub weighting: GroupWeighting,
    /// 资产类别。
    pub asset_type: String,
    /// 成本模型。
    pub cost: CostModel,
}

/// 检验的结论 + 落库 id。
#[derive(Debug, Clone)]
pub struct ReportOutcome {
    /// 报告 id（`factor_reports.id`）。
    pub id: Uuid,
    /// 指纹。
    pub fingerprint: String,
    /// 报告本体。
    pub report: validate::FactorReport,
}

/// 批量检验的结果。
#[derive(Debug, Clone)]
pub struct BatchOutcome {
    /// 每个因子的报告。
    pub reports: Vec<ReportOutcome>,
    /// 批内 q 值（`factor_id` → q）—— **必须批内统一**（方案 §6.6）。
    pub q_values: std::collections::BTreeMap<String, Option<f64>>,
}

/// 跑一次单因子检验并落库。
pub async fn run_report(
    db: &PgPool,
    user_id: Uuid,
    req: &ReportRequest,
) -> AppResult<ReportOutcome> {
    let (config, samples, fingerprint) = prepare(db, user_id, req).await?;
    let report = validate::validate(&config, &samples);
    let id = crate::repositories::factor::insert_report(db, user_id, &report, &fingerprint).await?;
    Ok(ReportOutcome {
        id,
        fingerprint,
        report,
    })
}

/// 跑一次批量检验并落库。
///
/// ★ **q 值批内统一计算**（方案 §6.6）：挖 N 个因子必有一个「显著」，
///   不做 FDR 校正等于自欺。
pub async fn run_batch_report(
    db: &PgPool,
    user_id: Uuid,
    req: &BatchReportRequest,
) -> AppResult<BatchOutcome> {
    if req.factor_ids.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    if req.factor_ids.len() > MAX_BATCH_FACTORS {
        return Err(AppError::ValidationTooLarge(format!(
            "批量检验最多 {} 个因子，收到 {} 个",
            MAX_BATCH_FACTORS,
            req.factor_ids.len()
        )));
    }
    if let Some(symbols) = &req.symbols {
        if symbols.len() > MAX_BATCH_SYMBOLS {
            return Err(AppError::ValidationTooLarge(format!(
                "批量检验最多 {} 个标的，收到 {} 个",
                MAX_BATCH_SYMBOLS,
                symbols.len()
            )));
        }
    }
    if req.days > MAX_BATCH_DAYS {
        return Err(AppError::ValidationTooLarge(format!(
            "批量检验最多 {} 个交易日，收到 {} 个",
            MAX_BATCH_DAYS, req.days
        )));
    }

    // 区间：最近 `days` 个交易日。
    let dates = recent_trading_dates(db, req.days).await?;
    let Some(end) = dates.first().copied() else {
        return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
    };
    let Some(start) = dates.last().copied() else {
        return Err(AppError::DataInsufficient("没有可用的交易日".to_string()));
    };

    // 面板只装一次 —— 所有因子共用（同一批数据，公平比较）。
    let panel = load_panel(db, req.symbols.as_deref(), start, end).await?;

    let mut reports: Vec<validate::FactorReport> = Vec::new();
    for factor_id in &req.factor_ids {
        let samples = materialize_samples(&panel, factor_id, user_id, db).await?;
        let config = ValidationConfig {
            factor_id: factor_id.clone(),
            factor_version: factor_version(db, user_id, factor_id).await?,
            asset_type: req.asset_type.clone(),
            start,
            end,
            horizon: req.horizon,
            rebalance: req.rebalance,
            n_groups: req.n_groups,
            weighting: req.weighting,
            cost: req.cost,
        };
        reports.push(validate::validate(&config, &samples));
    }

    // 批内统一做 FDR 校正，然后才落库（q 值要进 payload）。
    validate::apply_batch_fdr(&mut reports);

    let mut outcomes = Vec::with_capacity(reports.len());
    let mut q_values = std::collections::BTreeMap::new();
    for report in reports {
        let fingerprint = fingerprint_of(&FingerprintSpec::of_report(&report, &req.symbols));
        let id =
            crate::repositories::factor::insert_report(db, user_id, &report, &fingerprint).await?;
        q_values.insert(report.factor_id.clone(), report.significance.q_value);
        outcomes.push(ReportOutcome {
            id,
            fingerprint,
            report,
        });
    }

    Ok(BatchOutcome {
        reports: outcomes,
        q_values,
    })
}

/// 准备一次检验的输入：配置 + 样本 + 指纹。
async fn prepare(
    db: &PgPool,
    user_id: Uuid,
    req: &ReportRequest,
) -> AppResult<(ValidationConfig, Vec<Sample>, String)> {
    if req.start > req.end {
        return Err(AppError::ValidationRequired);
    }
    if !(1..=5).contains(&req.horizon) {
        return Err(AppError::ValidationOutOfRange);
    }
    if !(2..=10).contains(&req.n_groups) {
        return Err(AppError::ValidationOutOfRange);
    }
    if let Some(symbols) = &req.symbols {
        if symbols.len() > MAX_BATCH_SYMBOLS {
            return Err(AppError::ValidationTooLarge(format!(
                "检验最多 {} 个标的，收到 {} 个",
                MAX_BATCH_SYMBOLS,
                symbols.len()
            )));
        }
    }

    let panel = load_panel(db, req.symbols.as_deref(), req.start, req.end).await?;
    let samples = materialize_samples(&panel, &req.factor_id, user_id, db).await?;
    let config = ValidationConfig {
        factor_id: req.factor_id.clone(),
        factor_version: factor_version(db, user_id, &req.factor_id).await?,
        asset_type: req.asset_type.clone(),
        start: req.start,
        end: req.end,
        horizon: req.horizon,
        rebalance: req.rebalance,
        n_groups: req.n_groups,
        weighting: req.weighting,
        cost: req.cost,
    };
    let fingerprint = fingerprint_of(&FingerprintSpec::of_config(&config, &req.symbols));
    Ok((config, samples, fingerprint))
}

/// 装载检验用的长表面板。
///
/// ★ 区间要**往后多取 `horizon` 根 bar** —— 前向收益要看到区间末尾之后的
///   价格，否则最后 `horizon` 天的前向收益全空（IC 会莫名其妙少几天）。
async fn load_panel(
    db: &PgPool,
    symbols: Option<&[String]>,
    start: NaiveDate,
    end: NaiveDate,
) -> AppResult<Panel> {
    // 末端多取 10 根 bar（够 1/3/5 日前向收益用）。
    let extended_end = end + chrono::Duration::days(20);
    Panel::load(db, symbols, Some(start), Some(extended_end)).await
}

/// 在面板上物化因子列，并抽成检验用的样本。
async fn materialize_samples(
    panel: &Panel,
    factor_id: &str,
    user_id: Uuid,
    db: &PgPool,
) -> AppResult<Vec<Sample>> {
    // 内置目录因子 → 走注册表；用户因子 → 走表达式编译。
    let df = if registry::resolve(factor_id).is_some() {
        let out = materialize::materialize(panel, std::slice::from_ref(&factor_id.to_string()))
            .map_err(|e| AppError::Internal(format!("materialize factor {factor_id}: {e}")))?;
        out.df
    } else {
        // 用户因子：读定义 → 编译表达式 → 物化。
        let Some(row) = crate::repositories::factor::get(db, user_id, factor_id).await? else {
            return Err(AppError::NotFoundFactor);
        };
        let def = row.to_def();
        if def.kind == "composite" {
            // 复合因子需要成员 z 分（§6.9），本轮不实现 → 明确报错，不静默近似。
            return Err(AppError::FactorFormula(format!(
                "复合因子 {factor_id} 的检验暂不支持（成员 z 分加权未实现）"
            )));
        }
        let own = store::user_factor_ids(db, user_id).await?;
        let ctx = crate::services::factor::compile_context_with(false, &own);
        let outcome = crate::services::expr::compile(&def.formula_text, &ctx);
        let Some(compiled) = outcome.compiled else {
            let detail = outcome
                .errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(AppError::FactorFormula(format!("{factor_id}: {detail}")));
        };
        materialize::materialize_compiled(panel, &compiled, factor_id)
            .map_err(|e| AppError::Internal(format!("materialize factor {factor_id}: {e}")))?
    };

    // 抽出 (symbol, date, factor, close)。
    //
    // ★ 面板的 `date` 列是 `Date` 类型（不是 DateTime）—— `Column::date()`
    //   拿它；`datetime()` 会解不出来。
    let symbols_col = df
        .column("symbol")
        .map_err(|_| AppError::Internal("panel has no symbol column".to_string()))?
        .str()
        .map_err(|e| AppError::Internal(format!("panel symbol column: {e}")))?;
    let dates_col = df
        .column("date")
        .map_err(|_| AppError::Internal("panel has no date column".to_string()))?
        .date()
        .map_err(|e| AppError::Internal(format!("panel date column: {e}")))?;
    let close_col = df
        .column("close")
        .map_err(|_| AppError::Internal("panel has no close column".to_string()))?
        .f64()
        .map_err(|e| AppError::Internal(format!("panel close column: {e}")))?;
    let factor_col = df
        .column(factor_id)
        .map_err(|_| AppError::Internal(format!("materialized frame has no {factor_id} column")))?
        .f64()
        .map_err(|e| AppError::Internal(format!("factor column {factor_id}: {e}")))?;

    // 逐列 zip（不要在循环里 `nth(i)` —— 那是 O(n²)）。
    //
    // ★ 四列**同步推进**：symbol 为 null 时不能 `continue`（那会让 date
    //   少推进一格，后续行的日期整体错位）。
    let mut out = Vec::with_capacity(df.height());
    let mut dates = dates_col.as_date_iter().flatten();
    for i in 0..df.height() {
        let symbol = symbols_col.get(i);
        let date = dates.next();
        let (Some(symbol), Some(date)) = (symbol, date) else {
            continue;
        };
        out.push(Sample {
            symbol: symbol.to_string(),
            date,
            factor: factor_col.get(i),
            close: close_col.get(i),
        });
    }
    Ok(out)
}

/// 因子的版本号（内置目录恒为 1，用户因子用定义版本）。
async fn factor_version(db: &PgPool, user_id: Uuid, factor_id: &str) -> AppResult<u32> {
    if registry::resolve(factor_id).is_some() {
        return Ok(1);
    }
    let row = crate::repositories::factor::get(db, user_id, factor_id).await?;
    Ok(row.map(|r| r.version.max(1) as u32).unwrap_or(1))
}

/// 最近 N 个交易日（降序）。
async fn recent_trading_dates(db: &PgPool, days: usize) -> AppResult<Vec<NaiveDate>> {
    let rows: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(days as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("recent trade dates: {e}")))?;
    Ok(rows)
}

/// 指纹 —— 同一份数据 + 同一份配置 → 同一个指纹。
///
/// 指纹进 `factor_reports.fingerprint`，让「同一份报告是不是同一份数据算的」
/// 可判定（方案 §6.6 的字段契约）。
fn fingerprint_of(spec: &FingerprintSpec) -> String {
    let mut hasher = Sha256::new();
    hasher.update(spec.factor_id.as_bytes());
    hasher.update(b"|v");
    hasher.update(spec.factor_version.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(spec.start.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(spec.end.to_string().as_bytes());
    hasher.update(b"|h");
    hasher.update(spec.horizon.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(spec.rebalance.as_str().as_bytes());
    hasher.update(b"|");
    hasher.update(spec.n_groups.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(spec.weighting.as_str().as_bytes());
    hasher.update(b"|c");
    hasher.update(format!("{:.12e}", spec.round_trip).as_bytes());
    hasher.update(b"|u");
    match &spec.symbols {
        Some(list) => {
            let mut sorted: Vec<&String> = list.iter().collect();
            sorted.sort();
            for s in sorted {
                hasher.update(s.as_bytes());
                hasher.update(b",");
            }
        }
        None => hasher.update(b"all"),
    }
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 指纹的输入（配置 + 标的池）。
#[derive(Debug, Clone)]
struct FingerprintSpec {
    factor_id: String,
    factor_version: u32,
    start: NaiveDate,
    end: NaiveDate,
    horizon: u32,
    rebalance: Rebalance,
    n_groups: u8,
    weighting: GroupWeighting,
    round_trip: f64,
    symbols: Option<Vec<String>>,
}

impl FingerprintSpec {
    fn of_config(config: &ValidationConfig, symbols: &Option<Vec<String>>) -> Self {
        Self {
            factor_id: config.factor_id.clone(),
            factor_version: config.factor_version,
            start: config.start,
            end: config.end,
            horizon: config.horizon,
            rebalance: config.rebalance,
            n_groups: config.n_groups,
            weighting: config.weighting,
            round_trip: config.cost.round_trip(),
            symbols: symbols.clone(),
        }
    }

    fn of_report(report: &validate::FactorReport, symbols: &Option<Vec<String>>) -> Self {
        Self {
            factor_id: report.factor_id.clone(),
            factor_version: report.factor_version,
            start: report.start,
            end: report.end,
            horizon: report.horizon,
            rebalance: report.rebalance,
            n_groups: report.n_groups,
            weighting: report.weighting,
            round_trip: report.cost.round_trip,
            symbols: symbols.clone(),
        }
    }
}
