//! `dataset_revision` —— 数据代次。
//!
//! `daily_bars` 与 `daily_metrics` **都没有 `updated_at`**,全仓也没有
//! revision / etag 机制(方案 §4.4)。而内容寻址缓存键、单飞键、
//! `RunSpec.data` 的 `DataLock`、以及「数据换代 → 进行中的结果作废」
//! 这四条链**全部依赖它**。
//!
//! ★ 触发器做不到这件事:这两张表没有可用的时间戳列,所以代次只能由
//!   **写侧显式 bump**。

use std::collections::BTreeMap;

use sqlx::PgPool;

use crate::error::{AppError, AppResult};

/// The datasets that carry a revision.
pub const DAILY_BARS: &str = "daily_bars";
pub const DAILY_METRICS: &str = "daily_metrics";
pub const ADJ_FACTOR: &str = "adj_factor";

/// Bump one dataset's revision and return the new value.
pub async fn bump(pool: &PgPool, table_name: &str, bumped_by: &str) -> AppResult<i64> {
    let revision: i64 = sqlx::query_scalar(
        "INSERT INTO dataset_revision (table_name, revision, bumped_by)
         VALUES ($1, 2, $2)
         ON CONFLICT (table_name) DO UPDATE
            SET revision = dataset_revision.revision + 1,
                bumped_at = now(),
                bumped_by = $2
         RETURNING revision",
    )
    .bind(table_name)
    .bind(bumped_by)
    .fetch_one(pool)
    .await
    .map_err(|e| AppError::Internal(format!("bump dataset_revision: {e}")))?;
    Ok(revision)
}

/// Read one dataset's current revision.
pub async fn get(pool: &PgPool, table_name: &str) -> AppResult<i64> {
    let revision: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM dataset_revision WHERE table_name = $1")
            .bind(table_name)
            .fetch_one(pool)
            .await
            .map_err(|e| AppError::Internal(format!("read dataset_revision: {e}")))?;
    Ok(revision.unwrap_or(1))
}

/// Read every dataset's revision — the fingerprint a cache key or a
/// `DataLock` is built from.
pub async fn snapshot(pool: &PgPool) -> AppResult<BTreeMap<String, i64>> {
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT table_name, revision FROM dataset_revision")
            .fetch_all(pool)
            .await
            .map_err(|e| AppError::Internal(format!("read dataset_revision snapshot: {e}")))?;
    Ok(rows.into_iter().collect())
}
