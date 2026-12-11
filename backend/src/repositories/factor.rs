//! `factor_defs` / `factor_def_revisions` —— 用户因子的 SQL（方案 §9.1）。
//!
//! 内置目录因子**不进表**；这张表只放用户自己的因子（`uf_*` / `cf_*`）。
//! 公式变更 → **新版本**（`version + 1`）并回落 `draft`（§6.8 的状态机）。

use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::factor::{UserFactorDef, UserFactorRow};

/// 一行用户因子的完整字段。
const COLUMNS: &str = "user_id, factor_id, version, label, group_key, kind, formula_text, lang, \
     direction, unit, status, asset_types, dependencies, warmup_bars, pit, components, tags, \
     archived_at, created_at, updated_at";

/// 读一个用户的全部因子（不含归档）。
pub async fn list(pool: &PgPool, user_id: Uuid) -> AppResult<Vec<UserFactorRow>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM factor_defs
         WHERE user_id = $1 AND archived_at IS NULL
         ORDER BY group_key ASC, factor_id ASC"
    );
    let rows = sqlx::query_as::<_, UserFactorRow>(&sql)
        .bind(user_id)
        .fetch_all(pool)
        .await
        .map_err(|e| AppError::Internal(format!("list factor defs: {e}")))?;
    Ok(rows)
}

/// 读一个用户的全部因子 —— **含归档**。
///
/// 因子库的「显示已归档」开关（方案 §11.3）要用它：归档项默认不显示，
/// 但用户得能把它翻出来取消归档，否则这个操作就是单向门。
pub async fn list_including_archived(
    pool: &PgPool,
    user_id: Uuid,
) -> AppResult<Vec<UserFactorRow>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM factor_defs
         WHERE user_id = $1
         ORDER BY group_key ASC, factor_id ASC"
    );
    let rows = sqlx::query_as::<_, UserFactorRow>(&sql)
        .bind(user_id)
        .fetch_all(pool)
        .await
        .map_err(|e| AppError::Internal(format!("list factor defs: {e}")))?;
    Ok(rows)
}

/// 读一个因子。
pub async fn get(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
) -> AppResult<Option<UserFactorRow>> {
    let sql = format!("SELECT {COLUMNS} FROM factor_defs WHERE user_id = $1 AND factor_id = $2");
    let row = sqlx::query_as::<_, UserFactorRow>(&sql)
        .bind(user_id)
        .bind(factor_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| AppError::Internal(format!("get factor def: {e}")))?;
    Ok(row)
}

/// 新建一个因子（落 `draft`）。
#[allow(clippy::too_many_arguments)]
pub async fn insert(pool: &PgPool, user_id: Uuid, def: &UserFactorDef) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO factor_defs
             (user_id, factor_id, version, label, group_key, kind, formula_text, lang, direction,
              unit, status, asset_types, dependencies, warmup_bars, pit, components, tags)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)",
    )
    .bind(user_id)
    .bind(&def.factor_id)
    .bind(def.version)
    .bind(&def.label)
    .bind(&def.group_key)
    .bind(&def.kind)
    .bind(&def.formula_text)
    .bind(&def.lang)
    .bind(&def.direction)
    .bind(&def.unit)
    .bind(&def.status)
    .bind(&def.asset_types)
    .bind(&def.dependencies)
    .bind(def.warmup_bars)
    .bind(&def.pit)
    .bind(&def.components)
    .bind(&def.tags)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("insert factor def: {e}")))?;
    Ok(())
}

/// 更新一个因子的当前定义。
#[allow(clippy::too_many_arguments)]
pub async fn update(pool: &PgPool, user_id: Uuid, def: &UserFactorDef) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_defs
            SET version = $3, label = $4, group_key = $5, kind = $6, formula_text = $7,
                lang = $8, direction = $9, unit = $10, status = $11, asset_types = $12,
                dependencies = $13, warmup_bars = $14, pit = $15, components = $16, tags = $17,
                updated_at = now()
          WHERE user_id = $1 AND factor_id = $2",
    )
    .bind(user_id)
    .bind(&def.factor_id)
    .bind(def.version)
    .bind(&def.label)
    .bind(&def.group_key)
    .bind(&def.kind)
    .bind(&def.formula_text)
    .bind(&def.lang)
    .bind(&def.direction)
    .bind(&def.unit)
    .bind(&def.status)
    .bind(&def.asset_types)
    .bind(&def.dependencies)
    .bind(def.warmup_bars)
    .bind(&def.pit)
    .bind(&def.components)
    .bind(&def.tags)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("update factor def: {e}")))?;
    Ok(())
}

/// 改状态（`draft → active` 等）。
pub async fn set_status(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    status: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_defs SET status = $3, updated_at = now()
          WHERE user_id = $1 AND factor_id = $2",
    )
    .bind(user_id)
    .bind(factor_id)
    .bind(status)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("set factor status: {e}")))?;
    Ok(())
}

/// 归档 / 取消归档。
pub async fn set_archived(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    archived: bool,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_defs SET archived_at = CASE WHEN $3 THEN now() ELSE NULL END, updated_at = now()
          WHERE user_id = $1 AND factor_id = $2",
    )
    .bind(user_id)
    .bind(factor_id)
    .bind(archived)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("set factor archived: {e}")))?;
    Ok(())
}

/// 删除一个因子。
pub async fn delete(pool: &PgPool, user_id: Uuid, factor_id: &str) -> AppResult<u64> {
    let res = sqlx::query("DELETE FROM factor_defs WHERE user_id = $1 AND factor_id = $2")
        .bind(user_id)
        .bind(factor_id)
        .execute(pool)
        .await
        .map_err(|e| AppError::Internal(format!("delete factor def: {e}")))?;
    Ok(res.rows_affected())
}

/// 追加一个历史版本快照。
pub async fn insert_revision(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    version: i32,
    definition: &serde_json::Value,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO factor_def_revisions (user_id, factor_id, version, definition)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(user_id)
    .bind(factor_id)
    .bind(version)
    .bind(definition)
    .execute(pool)
    .await
    .map_err(|e| AppError::Internal(format!("insert factor revision: {e}")))?;
    Ok(())
}

/// 读一个因子的历史版本。
pub async fn list_revisions(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
) -> AppResult<Vec<(i32, serde_json::Value, chrono::DateTime<chrono::Utc>)>> {
    let rows = sqlx::query_as::<_, (i32, serde_json::Value, chrono::DateTime<chrono::Utc>)>(
        "SELECT version, definition, created_at FROM factor_def_revisions
          WHERE user_id = $1 AND factor_id = $2
          ORDER BY version DESC",
    )
    .bind(user_id)
    .bind(factor_id)
    .fetch_all(pool)
    .await
    .map_err(|e| AppError::Internal(format!("list factor revisions: {e}")))?;
    Ok(rows)
}

/// 有多少个策略引用了这个因子（删除前的引用检查）。
///
/// 扫两处：策略文档的 `definition`（JSON 里出现的因子 id）与
/// `strategy_overrides.scoring`（打分权重表）。
pub async fn count_references(pool: &PgPool, user_id: Uuid, factor_id: &str) -> AppResult<i64> {
    let strategies: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM strategy
          WHERE (owner_id = $1 OR is_public)
            AND definition::text LIKE '%' || $2 || '%'",
    )
    .bind(user_id)
    .bind(factor_id)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("count strategy references: {e}")))?;

    let overrides: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM strategy_overrides
          WHERE user_id = $1 AND payload::text LIKE '%' || $2 || '%'",
    )
    .bind(user_id)
    .bind(factor_id)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("count override references: {e}")))?;

    Ok(strategies + overrides)
}

// ============================================================================
// factor_reports — 因子检验结论（方案 §6.6 / §9.1）
//
// ★ 只存**结论**，不存因子值（决策 3：因子值不物化进 PG）。
// ============================================================================

/// 一行检验报告。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FactorReportRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub factor_id: String,
    pub factor_version: i32,
    pub asset_type: String,
    pub start_date: chrono::NaiveDate,
    pub end_date: chrono::NaiveDate,
    pub horizon: i32,
    pub rebalance: String,
    pub n_groups: i16,
    pub weighting: String,
    /// 完整报告（`ic` / `groups` / `long_short` / `significance` / `verdict` / ...）。
    pub payload: serde_json::Value,
    /// 指纹 —— 同一份数据 + 同一份配置 → 同一个指纹。
    pub fingerprint: String,
    /// 口径限制（`nw_lag: 1` / `horizon` / `executable_short: false` ...）。
    pub limitations: Vec<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// 落一份检验报告。
pub async fn insert_report(
    pool: &PgPool,
    user_id: Uuid,
    report: &crate::services::factor::validate::FactorReport,
    fingerprint: &str,
) -> AppResult<Uuid> {
    let payload = serde_json::to_value(report)
        .map_err(|e| AppError::Internal(format!("serialize factor report: {e}")))?;
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO factor_reports
             (user_id, factor_id, factor_version, asset_type, start_date, end_date,
              horizon, rebalance, n_groups, weighting, payload, fingerprint, limitations)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12, $13)
         RETURNING id",
    )
    .bind(user_id)
    .bind(&report.factor_id)
    .bind(report.factor_version as i32)
    .bind(&report.asset_type)
    .bind(report.start)
    .bind(report.end)
    .bind(report.horizon as i32)
    .bind(report.rebalance.as_str())
    .bind(report.n_groups as i16)
    .bind(report.weighting.as_str())
    .bind(payload)
    .bind(fingerprint)
    .bind(&report.limitations)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("insert factor report: {e}")))?;
    Ok(row.0)
}

/// 某个因子的历史报告（新的在前）。
pub async fn list_reports(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
    limit: i64,
) -> AppResult<Vec<FactorReportRow>> {
    let rows = sqlx::query_as::<_, FactorReportRow>(
        "SELECT id, user_id, factor_id, factor_version, asset_type, start_date, end_date,
                horizon, rebalance, n_groups, weighting, payload, fingerprint,
                limitations, created_at
           FROM factor_reports
          WHERE user_id = $1 AND factor_id = $2
          ORDER BY created_at DESC
          LIMIT $3",
    )
    .bind(user_id)
    .bind(factor_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|e| AppError::Internal(format!("list factor reports: {e}")))?;
    Ok(rows)
}

/// 某个因子的最新一份报告。
pub async fn latest_report(
    pool: &PgPool,
    user_id: Uuid,
    factor_id: &str,
) -> AppResult<Option<FactorReportRow>> {
    let row = sqlx::query_as::<_, FactorReportRow>(
        "SELECT id, user_id, factor_id, factor_version, asset_type, start_date, end_date,
                horizon, rebalance, n_groups, weighting, payload, fingerprint,
                limitations, created_at
           FROM factor_reports
          WHERE user_id = $1 AND factor_id = $2
          ORDER BY created_at DESC
          LIMIT 1",
    )
    .bind(user_id)
    .bind(factor_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| AppError::Internal(format!("latest factor report: {e}")))?;
    Ok(row)
}
