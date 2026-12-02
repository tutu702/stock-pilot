//! AI 报告归档 —— 大盘复盘与个股分析共用的存储层。
//!
//! 两个报告表结构相似但语义不同，因此分成两组函数而不是做成泛型：
//!   - `recap_reports`            —— 以「交易日」为主键维度
//!   - `stock_analysis_reports`   —— 以「标的」为主键维度
//!
//! **所有查询都带 `user_id`** —— 参考实现是单用户本地软件（报告存 JSON
//! 文件），本项目是多用户，必须隔离。

use chrono::NaiveDate;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::recap::{RecapReport, StockAnalysisReport};

/// 每用户保留的报告条数上限，超出后裁剪最旧的。
pub const MAX_REPORTS: i64 = 50;

// ---------------------------------------------------------------------------
// Market recap reports
// ---------------------------------------------------------------------------

/// Input of a new recap report.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NewRecapReport {
    pub as_of: NaiveDate,
    #[serde(default)]
    pub focus: String,
    pub content: String,
    #[serde(default)]
    pub summary: String,
    pub emotion_score: Option<i32>,
    #[serde(default)]
    pub emotion_label: String,
}

/// List the archived recap reports of one user, newest first.
pub async fn list_recap_reports(db: &sqlx::PgPool, user_id: Uuid) -> AppResult<Vec<RecapReport>> {
    let rows = sqlx::query_as::<_, RecapReport>(
        "SELECT id, user_id, as_of, focus, content, summary, emotion_score, emotion_label, created_at
         FROM recap_reports
         WHERE user_id = $1
         ORDER BY created_at DESC
         LIMIT $2",
    )
    .bind(user_id)
    .bind(MAX_REPORTS)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("recap report list: {e}")))?;
    Ok(rows)
}

/// Archive one recap report and trim the user's history to the cap.
pub async fn save_recap_report(
    db: &sqlx::PgPool,
    user_id: Uuid,
    input: NewRecapReport,
) -> AppResult<RecapReport> {
    let row = sqlx::query_as::<_, RecapReport>(
        "INSERT INTO recap_reports (user_id, as_of, focus, content, summary, emotion_score, emotion_label)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id, user_id, as_of, focus, content, summary, emotion_score, emotion_label, created_at",
    )
    .bind(user_id)
    .bind(input.as_of)
    .bind(&input.focus)
    .bind(&input.content)
    .bind(&input.summary)
    .bind(input.emotion_score)
    .bind(&input.emotion_label)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("recap report insert: {e}")))?;
    trim_recap_reports(db, user_id).await;
    Ok(row)
}

/// Delete one recap report. Returns false when it does not exist (or is
/// owned by somebody else — the two cases are indistinguishable on purpose).
pub async fn delete_recap_report(db: &sqlx::PgPool, user_id: Uuid, id: Uuid) -> AppResult<bool> {
    let affected = sqlx::query("DELETE FROM recap_reports WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("recap report delete: {e}")))?
        .rows_affected();
    Ok(affected > 0)
}

/// Drop the oldest rows above the per-user cap. Failures are logged, not
/// propagated — a stale history must not fail the archive call.
async fn trim_recap_reports(db: &sqlx::PgPool, user_id: Uuid) {
    if let Err(e) = sqlx::query(
        "DELETE FROM recap_reports
         WHERE user_id = $1
           AND id NOT IN (
             SELECT id FROM recap_reports WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2
           )",
    )
    .bind(user_id)
    .bind(MAX_REPORTS)
    .execute(db)
    .await
    {
        tracing::warn!("recap report trim failed: {e}");
    }
}

// ---------------------------------------------------------------------------
// Stock analysis reports
// ---------------------------------------------------------------------------

/// Input of a new stock-analysis report.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NewStockAnalysisReport {
    pub code: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub focus: String,
    pub content: String,
    #[serde(default)]
    pub summary: String,
    pub close: Option<f64>,
    #[serde(default)]
    pub levels: Option<serde_json::Value>,
}

/// List the archived stock-analysis reports of one user, newest first.
///
/// `code` filters by symbol when supplied.
pub async fn list_stock_analysis_reports(
    db: &sqlx::PgPool,
    user_id: Uuid,
    code: Option<&str>,
) -> AppResult<Vec<StockAnalysisReport>> {
    let rows = sqlx::query_as::<_, StockAnalysisReport>(
        "SELECT id, user_id, code, name, focus, content, summary, close, levels, created_at
         FROM stock_analysis_reports
         WHERE user_id = $1
           AND ($2::text IS NULL OR code = $2)
         ORDER BY created_at DESC
         LIMIT $3",
    )
    .bind(user_id)
    .bind(code)
    .bind(MAX_REPORTS)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("stock analysis report list: {e}")))?;
    Ok(rows)
}

/// Archive one stock-analysis report and trim the user's history.
pub async fn save_stock_analysis_report(
    db: &sqlx::PgPool,
    user_id: Uuid,
    input: NewStockAnalysisReport,
) -> AppResult<StockAnalysisReport> {
    let row = sqlx::query_as::<_, StockAnalysisReport>(
        "INSERT INTO stock_analysis_reports (user_id, code, name, focus, content, summary, close, levels)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, user_id, code, name, focus, content, summary, close, levels, created_at",
    )
    .bind(user_id)
    .bind(&input.code)
    .bind(&input.name)
    .bind(&input.focus)
    .bind(&input.content)
    .bind(&input.summary)
    .bind(input.close)
    .bind(&input.levels)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("stock analysis report insert: {e}")))?;
    trim_stock_analysis_reports(db, user_id).await;
    Ok(row)
}

/// Delete one stock-analysis report.
pub async fn delete_stock_analysis_report(
    db: &sqlx::PgPool,
    user_id: Uuid,
    id: Uuid,
) -> AppResult<bool> {
    let affected = sqlx::query("DELETE FROM stock_analysis_reports WHERE id = $1 AND user_id = $2")
        .bind(id)
        .bind(user_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("stock analysis report delete: {e}")))?
        .rows_affected();
    Ok(affected > 0)
}

async fn trim_stock_analysis_reports(db: &sqlx::PgPool, user_id: Uuid) {
    if let Err(e) = sqlx::query(
        "DELETE FROM stock_analysis_reports
         WHERE user_id = $1
           AND id NOT IN (
             SELECT id FROM stock_analysis_reports WHERE user_id = $1 ORDER BY created_at DESC LIMIT $2
           )",
    )
    .bind(user_id)
    .bind(MAX_REPORTS)
    .execute(db)
    .await
    {
        tracing::warn!("stock analysis report trim failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_payload_serialises_with_defaults() {
        let payload = NewRecapReport {
            as_of: NaiveDate::from_ymd_opt(2026, 11, 25).unwrap(),
            focus: String::new(),
            content: "# body".into(),
            summary: String::new(),
            emotion_score: None,
            emotion_label: String::new(),
        };
        let json = serde_json::to_value(&payload).expect("serialise");
        assert_eq!(json["content"], "# body");
        assert_eq!(json["focus"], "");
    }
}
