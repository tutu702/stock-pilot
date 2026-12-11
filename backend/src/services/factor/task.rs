//! 因子检验的**异步任务队列**（方案 §10.1）—— `POST /factors/report` 与
//! `POST /factors/batch-report` 立即返回 `{task_id, status:"queued"}`，
//! 结果走 `GET /factors/tasks/{task_id}`。
//!
//! ## 为什么要任务化
//!
//! 批量检验是 **96 因子 × 1000 标的 × 180 交易日** —— 在请求内算完会直接
//! 打爆 60s 级超时（`AGENTS.md` §3 的限流是 60 次/分钟，**不是** 60 秒）。
//! 所以重活必须任务化（方案 §10.1 的开篇说明）。
//!
//! ## 表的选择
//!
//! 方案 §10.1 说「复用回测那套任务队列（`kind` 区分）」。回测任务表
//! (`backtest_tasks`) 的列是**回测专属**的（`strategy_id NOT NULL`、
//! `cost` / `initial_cash` / `benchmark` 都有业务含义），要塞进因子检验就得
//! 把它们全改成可空 —— 那是 M5 的接线（方案 §9.1 的 `ALTER TABLE
//! backtest_tasks ... DROP NOT NULL`），现在动会踩到回测那条线。
//!
//! 所以本轮给因子检验**自己的一张同构表** `factor_report_tasks`：
//! 状态机、进度、错误码的语义与回测任务**完全一致**（前端两处轮询逻辑
//! 可以共用），等 M5 把回测侧也搬进 `services/backtest/task.rs` 时再合并。

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// 任务状态（与 `backtest_tasks.status` 的取值一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    Queued,
    Running,
    Success,
    Failed,
    Cancelled,
}

impl TaskStatus {
    /// 数据库里的字符串形态。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// 解析数据库里的字符串；不认识的值 → `Failed`（保守：当成失败而不是成功）。
    pub fn parse(s: &str) -> Self {
        match s {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "success" => Self::Success,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

/// 任务的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// 单因子检验。
    FactorReport,
    /// 批量检验（q 值批内统一）。
    FactorBatchReport,
}

impl TaskKind {
    /// 数据库里的字符串形态。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FactorReport => "factor_report",
            Self::FactorBatchReport => "factor_batch_report",
        }
    }
}

/// 任务行。
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TaskRow {
    pub id: Uuid,
    pub user_id: Uuid,
    pub kind: String,
    pub status: String,
    pub progress: i32,
    /// 请求参数（回显给前端，便于复现）。
    pub request: Value,
    /// 结果（成功后写）。
    pub result: Option<Value>,
    /// 错误码（失败时写）。
    pub error_code: Option<String>,
    /// 错误详情。
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// 建任务（`queued`）并返回它的 id。
pub async fn create(
    db: &PgPool,
    user_id: Uuid,
    kind: TaskKind,
    request: &Value,
) -> AppResult<Uuid> {
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO factor_report_tasks (user_id, kind, status, progress, request)
         VALUES ($1, $2, 'queued', 0, $3::jsonb)
         RETURNING id",
    )
    .bind(user_id)
    .bind(kind.as_str())
    .bind(request)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("insert factor report task: {e}")))?;
    Ok(row.0)
}

/// 读一个任务（**按 owner 过滤** —— 别人的任务看不到）。
pub async fn get(db: &PgPool, user_id: Uuid, task_id: Uuid) -> AppResult<Option<TaskRow>> {
    let row = sqlx::query_as::<_, TaskRow>(
        "SELECT id, user_id, kind, status, progress, request, result,
                error_code, error, created_at, started_at, finished_at
           FROM factor_report_tasks
          WHERE id = $1 AND user_id = $2",
    )
    .bind(task_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("get factor report task: {e}")))?;
    Ok(row)
}

/// 标记任务开始执行。
pub async fn mark_running(db: &PgPool, task_id: Uuid) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_report_tasks
            SET status = 'running', started_at = now()
          WHERE id = $1 AND status = 'queued'",
    )
    .bind(task_id)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("mark factor task running: {e}")))?;
    Ok(())
}

/// 更新进度（0..=100）。
pub async fn set_progress(db: &PgPool, task_id: Uuid, progress: i32) -> AppResult<()> {
    sqlx::query("UPDATE factor_report_tasks SET progress = $2 WHERE id = $1")
        .bind(task_id)
        .bind(progress.clamp(0, 100))
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("set factor task progress: {e}")))?;
    Ok(())
}

/// 标记成功并写结果。
pub async fn mark_success(db: &PgPool, task_id: Uuid, result: &Value) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_report_tasks
            SET status = 'success', progress = 100, result = $2::jsonb, finished_at = now()
          WHERE id = $1",
    )
    .bind(task_id)
    .bind(result)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("mark factor task success: {e}")))?;
    Ok(())
}

/// 标记失败并写错误。
pub async fn mark_failed(
    db: &PgPool,
    task_id: Uuid,
    error_code: &str,
    error: &str,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE factor_report_tasks
            SET status = 'failed', error_code = $2, error = $3, finished_at = now()
          WHERE id = $1",
    )
    .bind(task_id)
    .bind(error_code)
    .bind(error)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("mark factor task failed: {e}")))?;
    Ok(())
}
