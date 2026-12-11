//! 用户因子的生命周期（方案 §6.8）—— 创建 / 更新 / 状态流转 / 删除 / 归档。
//!
//! 状态机 `Draft → Active → Watch → Retired`：
//!
//! - 编辑器保存一律落 `Draft`；**公式变更保存为新版本并回落 `Draft`**
//!   （要重新检验后手动激活）；只改 `label` / `group` / `tags` 不影响状态；
//! - `draft → active` 的前置校验（fail-closed）：① 表达式编译通过；
//!   ② 近 40 个交易日的输出**非全 null**；③ 依赖全部 Active；④ `asset_types` 非空；
//! - 删除前扫引用（策略文档 + 打分权重表），有引用 → 409 `factor.referenced`，
//!   `?force=true` 可强删。

use std::collections::BTreeSet;

use chrono::NaiveDate;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::factor::{FactorDefInput, UserFactorDef};
use crate::repositories;
use crate::services::expr;
use crate::services::factor::panel::Panel;
use crate::services::factor::registry;
use crate::services::factor::spec::FactorSpec;

/// 激活前的输出检查窗口（交易日）。
pub const LIVENESS_DAYS: usize = 40;
/// 输出检查抽样多少只票（全市场太重）。
pub const LIVENESS_SAMPLE: usize = 200;

/// 用户因子 id 的前缀规则。
pub fn is_valid_user_id(id: &str) -> bool {
    let prefix = if id.starts_with(crate::services::factor::spec::USER_PREFIX) {
        crate::services::factor::spec::USER_PREFIX
    } else if id.starts_with(crate::services::factor::spec::COMPOSITE_PREFIX) {
        crate::services::factor::spec::COMPOSITE_PREFIX
    } else {
        return false;
    };
    // 前缀后至少要有一个字符（`uf_` 本身不是合法 id）。
    id.len() > prefix.len() && FactorSpec::is_valid_id(id)
}

/// 归一化因子方向 —— **非法值报 400，不静默降级**。
///
/// 接受内置目录的 wire 形式（`high` / `low` / `unknown`），
/// 也接受 TSP 的口径（`higher_is_better` / `lower_is_better`）。
fn normalize_direction(value: &str) -> AppResult<String> {
    let v = value.trim().to_lowercase();
    match v.as_str() {
        "high" | "higher_is_better" | "higher-is-better" | "positive" => Ok("high".to_string()),
        "low" | "lower_is_better" | "lower-is-better" | "negative" => Ok("low".to_string()),
        "unknown" | "" => Ok("unknown".to_string()),
        _ => Err(AppError::FactorDirectionUnknown(v)),
    }
}

/// 归一化因子单位 —— **非法值报 400，不静默降级**。
fn normalize_unit(value: &str) -> AppResult<String> {
    let v = value.trim().to_lowercase();
    match v.as_str() {
        "ratio" | "percent" | "price" | "volume" | "amount" | "score" | "none" | "" => Ok(v),
        _ => Err(AppError::ValidationExpression(format!(
            "未知的因子单位: {v}(可用: ratio/percent/price/volume/amount/score/none)"
        ))),
    }
}

/// 新建一个用户因子（落 `draft`）。
pub async fn create(
    db: &PgPool,
    user_id: Uuid,
    input: &FactorDefInput,
) -> AppResult<UserFactorDef> {
    if !is_valid_user_id(&input.factor_id) {
        return Err(AppError::ValidationExpression(format!(
            "用户因子 id 必须以 uf_ 或 cf_ 开头,只允许小写字母/数字/下划线: {}",
            input.factor_id
        )));
    }
    if input.label.trim().is_empty() {
        return Err(AppError::ValidationExpression("因子显示名不能为空".into()));
    }
    if input.group_key.trim().is_empty() {
        return Err(AppError::ValidationExpression("因子分组不能为空".into()));
    }
    let asset_types = input
        .asset_types
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| vec!["stock".to_string()]);
    if asset_types.is_empty() {
        return Err(AppError::ValidationExpression(
            "因子至少要支持一种资产类别".into(),
        ));
    }
    if repositories::factor::get(db, user_id, &input.factor_id)
        .await?
        .is_some()
    {
        return Err(AppError::ConflictDuplicate);
    }

    let kind = input.kind.clone().unwrap_or_else(|| "custom".to_string());
    let formula_text = input.formula_text.clone().unwrap_or_default();
    let own = user_factor_ids(db, user_id).await?;
    let deps = compile_formula(&input.factor_id, &formula_text, &kind, &own)?;

    let def = UserFactorDef {
        factor_id: input.factor_id.clone(),
        version: 1,
        label: input.label.trim().to_string(),
        group_key: input.group_key.trim().to_string(),
        kind,
        formula_text,
        lang: input.lang.clone().unwrap_or_else(|| "polars".to_string()),
        direction: input
            .direction
            .as_deref()
            .map(normalize_direction)
            .transpose()?
            .unwrap_or_else(|| "unknown".to_string()),
        unit: input
            .unit
            .as_deref()
            .map(normalize_unit)
            .transpose()?
            .unwrap_or_else(|| "none".to_string()),
        status: "draft".to_string(),
        asset_types,
        dependencies: deps,
        warmup_bars: 1,
        pit: "none".to_string(),
        components: input.components.clone(),
        tags: input.tags.clone().unwrap_or_default(),
        archived_at: None,
    };

    let def = finalize(def, &own)?;
    repositories::factor::insert(db, user_id, &def).await?;
    snapshot(db, user_id, &def).await?;
    Ok(def)
}

/// 更新一个用户因子。
///
/// ★ **公式变更 → 版本 +1 且状态回落 `draft`**；只改元数据不动状态（§6.8）。
pub async fn update(
    db: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    input: &FactorDefInput,
) -> AppResult<UserFactorDef> {
    let Some(existing) = repositories::factor::get(db, user_id, factor_id).await? else {
        return Err(AppError::NotFoundFactor);
    };
    let mut def = existing.to_def();

    let formula_changed = match &input.formula_text {
        Some(text) => text.trim() != def.formula_text.trim(),
        None => false,
    };

    if !input.label.trim().is_empty() {
        def.label = input.label.trim().to_string();
    }
    if !input.group_key.trim().is_empty() {
        def.group_key = input.group_key.trim().to_string();
    }
    if let Some(kind) = &input.kind {
        def.kind = kind.clone();
    }
    if let Some(text) = &input.formula_text {
        def.formula_text = text.clone();
    }
    if let Some(lang) = &input.lang {
        def.lang = lang.clone();
    }
    if let Some(direction) = &input.direction {
        def.direction = normalize_direction(direction)?;
    }
    if let Some(unit) = &input.unit {
        def.unit = normalize_unit(unit)?;
    }
    if let Some(asset_types) = &input.asset_types {
        if !asset_types.is_empty() {
            def.asset_types = asset_types.clone();
        }
    }
    if let Some(tags) = &input.tags {
        def.tags = tags.clone();
    }
    if input.components.is_some() {
        def.components = input.components.clone();
    }

    if formula_changed {
        let own = user_factor_ids(db, user_id).await?;
        def.dependencies = compile_formula(factor_id, &def.formula_text, &def.kind, &own)?;
        def.version += 1;
        def.status = "draft".to_string();
    }

    let own = user_factor_ids(db, user_id).await?;
    let def = finalize(def, &own)?;
    repositories::factor::update(db, user_id, &def).await?;
    snapshot(db, user_id, &def).await?;
    Ok(def)
}

/// 状态流转。
///
/// `draft → active` 要过四道前置校验（§6.8）；其它流转只查状态名合法。
pub async fn set_status(
    db: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    status: &str,
) -> AppResult<UserFactorDef> {
    let Some(existing) = repositories::factor::get(db, user_id, factor_id).await? else {
        return Err(AppError::NotFoundFactor);
    };
    let mut def = existing.to_def();

    if !matches!(status, "draft" | "active" | "watch" | "retired") {
        return Err(AppError::ValidationExpression(format!(
            "未知的因子状态: {status}"
        )));
    }

    if status == "active" {
        // ① 表达式编译通过。
        let own = user_factor_ids(db, user_id).await?;
        compile_formula(factor_id, &def.formula_text, &def.kind, &own)?;
        // ③ 依赖全部 Active。
        ensure_dependencies_active(db, user_id, &def).await?;
        // ④ asset_types 非空。
        if def.asset_types.is_empty() {
            return Err(AppError::ValidationExpression(
                "因子至少要支持一种资产类别才能激活".into(),
            ));
        }
        // ② 近 40 个交易日的输出非全 null。
        if !output_is_live(db, user_id, &def).await? {
            return Err(AppError::FactorFormula(
                "近 40 个交易日的输出全为空,不能激活".into(),
            ));
        }
    }

    def.status = status.to_string();
    repositories::factor::set_status(db, user_id, factor_id, status).await?;
    Ok(def)
}

/// 删除一个因子。
///
/// 有引用 → 409 `factor.referenced`（`force = true` 强删）。
pub async fn delete(db: &PgPool, user_id: Uuid, factor_id: &str, force: bool) -> AppResult<()> {
    let Some(existing) = repositories::factor::get(db, user_id, factor_id).await? else {
        return Err(AppError::NotFoundFactor);
    };
    if !force {
        let refs = repositories::factor::count_references(db, user_id, factor_id).await?;
        if refs > 0 {
            return Err(AppError::FactorReferenced(format!("因子被 {refs} 处引用")));
        }
    }
    repositories::factor::delete(db, user_id, &existing.factor_id).await?;
    Ok(())
}

/// 归档 / 取消归档。
pub async fn set_archived(
    db: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    archived: bool,
) -> AppResult<UserFactorDef> {
    let Some(existing) = repositories::factor::get(db, user_id, factor_id).await? else {
        return Err(AppError::NotFoundFactor);
    };
    let mut def = existing.to_def();
    repositories::factor::set_archived(db, user_id, factor_id, archived).await?;
    def.archived_at = if archived {
        Some(chrono::Utc::now())
    } else {
        None
    };
    Ok(def)
}

/// 编译公式，返回依赖列表（列 + 因子 id）。
///
/// 编译失败 → `AppError::FactorFormula`（400），响应体带错误列表。
fn compile_formula(
    factor_id: &str,
    formula: &str,
    kind: &str,
    own: &BTreeSet<String>,
) -> AppResult<Vec<String>> {
    if kind == "composite" {
        // 复合因子的公式由成员加权生成（§6.9），不在这里编译。
        return Ok(Vec::new());
    }
    let ctx = crate::services::factor::compile_context_with(false, own);
    let outcome = expr::compile(formula, &ctx);
    if !outcome.ok() {
        let detail = outcome
            .errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("; ");
        return Err(AppError::FactorFormula(format!("{factor_id}: {detail}")));
    }
    let compiled = outcome.compiled.expect("ok 时必有编译结果");
    let mut deps: BTreeSet<String> = compiled.columns.iter().cloned().collect();
    deps.extend(compiled.factors.iter().cloned());
    // 依赖里不能有自己（自环）。
    if deps.contains(factor_id) {
        return Err(AppError::FactorCircular(format!("{factor_id} 依赖自己")));
    }
    Ok(deps.into_iter().collect())
}

/// 补齐派生字段（预热根数等）并做最后的一致性检查。
fn finalize(mut def: UserFactorDef, own: &BTreeSet<String>) -> AppResult<UserFactorDef> {
    if def.kind == "custom" {
        let ctx = crate::services::factor::compile_context_with(false, own);
        let outcome = expr::compile(&def.formula_text, &ctx);
        if let Some(compiled) = &outcome.compiled {
            def.warmup_bars = compiled.max_window.min(i32::MAX as usize) as i32;
        }
    }
    Ok(def)
}

/// 依赖的用户因子必须全是 `active`（§6.8 的第三条前置校验）。
async fn ensure_dependencies_active(
    db: &PgPool,
    user_id: Uuid,
    def: &UserFactorDef,
) -> AppResult<()> {
    let known = user_factor_ids(db, user_id).await?;
    for dep in &def.dependencies {
        if !known.contains(dep) {
            // 不是用户因子 —— 是内置因子或底层列，跳过。
            continue;
        }
        let Some(row) = repositories::factor::get(db, user_id, dep).await? else {
            return Err(AppError::FactorUnknown(dep.clone()));
        };
        if row.status != "active" {
            return Err(AppError::FactorNotActive(dep.clone()));
        }
    }
    Ok(())
}

/// 近 40 个交易日的输出**非全 null**吗（激活前的第四条前置校验）。
async fn output_is_live(db: &PgPool, user_id: Uuid, def: &UserFactorDef) -> AppResult<bool> {
    if def.kind == "composite" {
        // 复合因子本期不参与输出检查（§6.9 的成员加权还没实现）。
        return Ok(true);
    }
    let dates = recent_dates(db, LIVENESS_DAYS).await?;
    if dates.is_empty() {
        // 没有行情数据 —— 没法判定，**不放行**（fail-closed）。
        return Ok(false);
    }
    let start = dates.last().copied();
    let end = dates.first().copied();
    let symbols = sample_symbols(db, LIVENESS_SAMPLE).await?;
    let panel = Panel::load(db, Some(&symbols), start, end).await?;
    // 用户因子之间可以互相引用 → 编译上下文带上自己的因子。
    let own = user_factor_ids(db, user_id).await?;
    let ctx = crate::services::factor::compile_context_with(false, &own);
    let outcome = expr::compile(&def.formula_text, &ctx);
    let Some(compiled) = outcome.compiled else {
        return Ok(false);
    };
    let out = crate::services::factor::materialize::materialize_compiled(
        &panel,
        &compiled,
        &def.factor_id,
    )
    .map_err(|e| AppError::Internal(format!("{}", e)))?;
    let Ok(column) = out.column(&def.factor_id) else {
        return Ok(false);
    };
    let series = column
        .f64()
        .map_err(|e| AppError::Internal(format!("factor column dtype: {e}")))?
        .into_iter()
        .collect::<Vec<_>>();
    Ok(series.iter().any(|v| v.is_some()))
}

/// 最近 N 个交易日。
async fn recent_dates(db: &PgPool, days: usize) -> AppResult<Vec<NaiveDate>> {
    let dates: Vec<NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(days as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("recent trade dates: {e}")))?;
    Ok(dates)
}

/// 抽样若干只票（输出检查用；全市场太重）。
async fn sample_symbols(db: &PgPool, limit: usize) -> AppResult<Vec<String>> {
    let codes: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT code FROM daily_bars ORDER BY code ASC LIMIT $1")
            .bind(limit as i64)
            .fetch_all(db)
            .await
            .map_err(|e| AppError::Internal(format!("sample symbols: {e}")))?;
    Ok(codes)
}

/// 追加一个版本快照（公式变更留痕）。
async fn snapshot(db: &PgPool, user_id: Uuid, def: &UserFactorDef) -> AppResult<()> {
    let payload = serde_json::to_value(def).unwrap_or(serde_json::Value::Null);
    repositories::factor::insert_revision(db, user_id, &def.factor_id, def.version, &payload)
        .await?;
    Ok(())
}

/// 用户自己的因子 id 集合。
pub async fn user_factor_ids(db: &PgPool, user_id: Uuid) -> AppResult<BTreeSet<String>> {
    let rows = repositories::factor::list(db, user_id).await?;
    Ok(rows.into_iter().map(|r| r.factor_id).collect())
}

/// 内置目录 + 用户因子的合并目录（§6.2）。
///
/// 用户因子排在后面，id 不与内置冲突（内置没有 `uf_` / `cf_` 前缀）。
pub fn merged_catalog(user_defs: &[UserFactorDef]) -> Vec<FactorSpec> {
    let mut out = registry::catalog();
    for def in user_defs {
        out.push(user_def_to_spec(def));
    }
    out
}

/// 一个用户因子 → `FactorSpec`。
pub fn user_def_to_spec(def: &UserFactorDef) -> FactorSpec {
    use crate::services::factor::spec::{AssetType, FactorDType, FactorKind, Formula};
    let mut dependencies: BTreeSet<String> = def.dependencies.iter().cloned().collect();
    // 复合因子的依赖是它的成员。
    if let Some(components) = &def.components {
        if let Some(list) = components.as_array() {
            for c in list {
                if let Some(id) = c.get("factor_id").and_then(|v| v.as_str()) {
                    dependencies.insert(id.to_string());
                }
            }
        }
    }
    FactorSpec {
        id: def.factor_id.clone(),
        label: def.label.clone(),
        group: match def.group_key.as_str() {
            "momentum" => crate::services::factor::spec::FactorGroup::Momentum,
            "ma_bias" => crate::services::factor::spec::FactorGroup::MaBias,
            "oscillator" => crate::services::factor::spec::FactorGroup::Oscillator,
            "trend" => crate::services::factor::spec::FactorGroup::Trend,
            "volatility" => crate::services::factor::spec::FactorGroup::Volatility,
            "volume_price" => crate::services::factor::spec::FactorGroup::VolumePrice,
            "price_position" => crate::services::factor::spec::FactorGroup::PricePosition,
            "return_pattern" => crate::services::factor::spec::FactorGroup::ReturnPattern,
            "liquidity" => crate::services::factor::spec::FactorGroup::Liquidity,
            "limit_up_genetics" => crate::services::factor::spec::FactorGroup::LimitUpGenetics,
            "fundamental" => crate::services::factor::spec::FactorGroup::Fundamental,
            "size" => crate::services::factor::spec::FactorGroup::Size,
            _ => crate::services::factor::spec::FactorGroup::Custom,
        },
        kind: if def.kind == "composite" {
            FactorKind::Composite
        } else {
            FactorKind::Custom
        },
        dtype: FactorDType::Number,
        version: def.version.max(1) as u32,
        formula: if def.kind == "composite" {
            Formula::Composite {
                components: components_of(def),
            }
        } else {
            Formula::Polars {
                text: def.formula_text.clone(),
            }
        },
        dependencies,
        direction: def.direction_enum(),
        unit: def.unit_enum(),
        warmup_bars: def.warmup_bars.max(0) as u16,
        pit: if def.pit == "announce" {
            crate::services::factor::spec::PitPolicy::Announce
        } else {
            crate::services::factor::spec::PitPolicy::None
        },
        asset_types: def
            .asset_types
            .iter()
            .map(|a| match a.as_str() {
                "etf" => AssetType::Etf,
                "index" => AssetType::Index,
                _ => AssetType::Stock,
            })
            .collect(),
        status: def.status_enum(),
        tags: def.tags.clone(),
    }
}

/// 复合因子的成员列表。
fn components_of(def: &UserFactorDef) -> Vec<crate::services::factor::spec::CompositeComponent> {
    def.components
        .as_ref()
        .and_then(|c| c.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|c| {
                    Some(crate::services::factor::spec::CompositeComponent {
                        factor_id: c.get("factor_id")?.as_str()?.to_string(),
                        weight: c.get("weight").and_then(|w| w.as_f64()).unwrap_or(1.0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::factor::spec::{FactorDirection, FactorUnit};
    use serde_json::json;

    fn def() -> UserFactorDef {
        UserFactorDef {
            factor_id: "uf_my_factor".to_string(),
            version: 1,
            label: "我的因子".to_string(),
            group_key: "custom".to_string(),
            kind: "custom".to_string(),
            formula_text: "rolling_mean(close, 5)".to_string(),
            lang: "polars".to_string(),
            direction: "high".to_string(),
            unit: "ratio".to_string(),
            status: "draft".to_string(),
            asset_types: vec!["stock".to_string()],
            dependencies: vec!["close".to_string()],
            warmup_bars: 5,
            pit: "none".to_string(),
            components: None,
            tags: vec!["mine".to_string()],
            archived_at: None,
        }
    }

    /// 用户因子的 id 必须带 `uf_` / `cf_` 前缀——否则会和内置目录抢名。
    #[test]
    fn user_factor_ids_must_carry_the_user_prefix() {
        assert!(is_valid_user_id("uf_my_factor"));
        assert!(is_valid_user_id("cf_combo_1"));
        assert!(!is_valid_user_id("rsi14"));
        assert!(!is_valid_user_id("uf_My_Factor"));
        assert!(!is_valid_user_id("uf_"));
        assert!(!is_valid_user_id("xf_my_factor"));
    }

    /// 一个用户因子 → `FactorSpec` 的转换。
    #[test]
    fn a_user_factor_maps_onto_the_factor_spec_contract() {
        let spec = user_def_to_spec(&def());
        assert_eq!(spec.id, "uf_my_factor");
        assert_eq!(spec.label, "我的因子");
        assert_eq!(spec.version, 1);
        assert_eq!(spec.direction, FactorDirection::High);
        assert_eq!(spec.unit, FactorUnit::Ratio);
        assert_eq!(
            spec.status,
            crate::services::factor::spec::FactorStatus::Draft
        );
        assert!(spec.dependencies.contains("close"));
        assert!(matches!(
            spec.formula,
            crate::services::factor::spec::Formula::Polars { .. }
        ));
    }

    /// 合并目录：内置在前，用户因子在后。
    #[test]
    fn the_merged_catalog_puts_user_factors_after_the_builtin_ones() {
        let builtin = registry::catalog();
        let merged = merged_catalog(&[def()]);
        assert_eq!(merged.len(), builtin.len() + 1);
        assert_eq!(merged[builtin.len()].id, "uf_my_factor");
        // 用户因子的 id 不得与内置冲突。
        let builtin_ids: BTreeSet<String> = builtin.iter().map(|s| s.id.clone()).collect();
        assert!(!builtin_ids.contains("uf_my_factor"));
    }

    /// 复合因子的成员与权重。
    #[test]
    fn a_composite_factor_carries_its_members_as_dependencies() {
        let mut d = def();
        d.kind = "composite".to_string();
        d.components = Some(json!([
            {"factor_id": "rsi14", "weight": 0.6},
            {"factor_id": "momentum20", "weight": 0.4}
        ]));
        let spec = user_def_to_spec(&d);
        assert!(spec.dependencies.contains("rsi14"));
        assert!(spec.dependencies.contains("momentum20"));
        match &spec.formula {
            crate::services::factor::spec::Formula::Composite { components } => {
                assert_eq!(components.len(), 2);
                assert_eq!(components[0].factor_id, "rsi14");
                assert!((components[0].weight - 0.6).abs() < 1e-9);
            }
            other => panic!("expected a composite formula, got {other:?}"),
        }
    }

    /// 未知的方向 / 单位 / 状态不能弩成会意外的值。
    #[test]
    fn unknown_enum_strings_degrade_to_unknown() {
        let mut d = def();
        d.direction = "wat".to_string();
        d.unit = "wat".to_string();
        d.status = "wat".to_string();
        assert_eq!(d.direction_enum(), FactorDirection::Unknown);
        assert_eq!(d.unit_enum(), FactorUnit::None);
        assert_eq!(
            d.status_enum(),
            crate::services::factor::spec::FactorStatus::Draft
        );
    }

    /// 方向 / 单位的非法值必须报错，不能静默降级成 `unknown`。
    #[test]
    fn a_bad_direction_or_unit_is_rejected() {
        assert!(normalize_direction("higher_is_better").is_ok());
        assert_eq!(normalize_direction("HIGHER_IS_BETTER").unwrap(), "high");
        assert_eq!(normalize_direction("low").unwrap(), "low");
        assert!(normalize_direction("sideways").is_err());
        assert!(normalize_unit("percent").is_ok());
        assert!(normalize_unit("yuan").is_err());
    }
}
