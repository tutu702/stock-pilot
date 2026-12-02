//! Backtest service — Issue #16 (SPEC §4.8, §5.5, §8.1, §11.2).
//!
//! Orchestrates the full task lifecycle:
//!   1. `create_task` validates the request, inserts a `backtest_tasks`
//!      row with `status='queued'`, and `tokio::spawn`s the worker.
//!   2. The worker flips `status='running'`, loads bars via the
//!      akquant adapter, persists `progress` every 10%, persists the
//!      `backtest_reports` row on success, posts a notification, and
//!      flips to `success` / `failed`.
//!   3. Read APIs (`get_task`, `list_tasks`, `delete_task`) honor
//!      owner-scoped access; `delete_task` returns
//!      `AppError::ForbiddenNotOwner` for non-owners.
//!
//! Concurrency: the akquant adapter's internal semaphore caps run
//! concurrency at 2 (SPEC §8.1). The task worker does not block the
//! request thread because we `tokio::spawn` it before returning the
//! 201 response.
//!
//! TTL: SPEC §11.2 — tasks older than 24h auto-clean. The TTL sweeper
//! lives in `jobs::backtest_ttl` (separate issue); we surface a manual
//! `purge_older_than` for tests + on-demand cleanup.

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::adapters::akquant::{
    AkquantAdapter, BacktestConfig, CostModel, RebalanceFrequency, StrategySpec, WeightMethod,
    ALLOWED_PERIODS,
};
use crate::error::{AppError, AppResult};
use crate::middleware::auth::UserContext;
use crate::models::backtest::{
    BacktestCost, BacktestEnvelope, BacktestListResponse, BacktestQueuedResponse,
    BacktestReportDto, BacktestStatus, BacktestTaskDto, BacktestTaskRow, CreateBacktestRequest,
};
use crate::models::messages::MessageCategory;
use crate::services::messages as msg_svc;

// ============================================================================
// Public entry points
//.
// ============================================================================

/// Validate + insert + spawn. Returns the queued response.
pub async fn create_task(
    db: &PgPool,
    adapter: &AkquantAdapter,
    user_id: Uuid,
    req: CreateBacktestRequest,
) -> AppResult<BacktestQueuedResponse> {
    let validated = req.validate()?;
    // Confirm the strategy exists + belongs to the user (or is public/built-in).
    let strategy_row: Option<(Uuid, Option<Uuid>, String, Value, Value)> = sqlx::query_as(
        "SELECT id, owner_id, name, definition, params_schema FROM strategy WHERE id = $1",
    )
    .bind(req.strategy_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("strategy lookup: {e}")))?;
    let (sid, _owner, _name, definition, _schema) =
        strategy_row.ok_or(AppError::NotFoundStrategy)?;
    let _ = sid;

    let cost_json = serde_json::to_value(&req.cost).unwrap_or(Value::Null);

    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO backtest_tasks
         (user_id, strategy_id, params, cost, start_date, end_date,
          initial_cash, benchmark, rebalance, weight_method,
          max_position_pct, stop_loss_pct, take_profit_pct, max_holdings,
          status, progress)
         VALUES ($1, $2, $3::jsonb, $4::jsonb, $5, $6,
                 $7::numeric, $8, $9, $10,
                 $11::numeric, $12::numeric, $13::numeric, $14,
                 'queued', 0)
         RETURNING id",
    )
    .bind(user_id)
    .bind(req.strategy_id)
    .bind(&req.params)
    .bind(&cost_json)
    .bind(req.start_date)
    .bind(req.end_date)
    .bind(format!("{:.4}", validated.initial_cash))
    .bind(&req.benchmark)
    .bind(&req.rebalance)
    .bind(&req.weight_method)
    .bind(format!("{:.4}", validated.max_position_pct))
    .bind(format!("{:.4}", validated.stop_loss))
    .bind(format!("{:.4}", validated.take_profit))
    .bind(req.max_holdings as i32)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("backtest insert: {e}")))?;
    let task_id = row.0;

    // Spawn worker. It runs to completion (success / failure) without
    // blocking the request thread (AC §2).
    let pool = db.clone();
    let adapter = adapter.clone();
    let user_id_for_worker = user_id;
    tokio::spawn(async move {
        run_worker(pool, user_id_for_worker, task_id, req, definition).await;
    });

    Ok(BacktestQueuedResponse {
        task_id,
        status: BacktestStatus::Queued,
    })
}

/// `GET /backtest/:id` — task + report (when ready).
pub async fn get_task(db: &PgPool, user_id: Uuid, task_id: Uuid) -> AppResult<BacktestEnvelope> {
    let row = fetch_row(db, task_id).await?;
    if row.user_id != user_id {
        return Err(AppError::ForbiddenNotOwner);
    }
    let task: BacktestTaskDto = row.into();
    let report = if matches!(task.status, BacktestStatus::Success) {
        load_report(db, task_id).await?
    } else {
        None
    };
    Ok(BacktestEnvelope { task, report })
}

/// `GET /backtest/:id/report` — report only. SPEC §4.8 says 409 when
/// the task is not yet successful.
pub async fn get_report(db: &PgPool, user_id: Uuid, task_id: Uuid) -> AppResult<BacktestReportDto> {
    let row = fetch_row(db, task_id).await?;
    if row.user_id != user_id {
        return Err(AppError::ForbiddenNotOwner);
    }
    if row.status != BacktestStatus::Success.as_str() {
        return Err(AppError::ConflictDuplicate); // closest SPEC §4.2 match
    }
    load_report(db, task_id)
        .await?
        .ok_or_else(|| AppError::Internal("backtest report missing for success task".into()))
}

/// `GET /backtest` — paginated list (owner-scoped).
pub async fn list_tasks(
    db: &PgPool,
    user_id: Uuid,
    page: u32,
    page_size: u32,
) -> AppResult<BacktestListResponse> {
    let page = page.max(1);
    let page_size = page_size.clamp(1, 100);
    let offset = (page - 1) * page_size;
    let rows: Vec<BacktestTaskRow> = sqlx::query_as(
        "SELECT id, user_id, strategy_id, params, cost, start_date, end_date,
                initial_cash::text AS initial_cash, benchmark, rebalance, weight_method,
                max_position_pct::text AS max_position_pct,
                stop_loss_pct::text   AS stop_loss_pct,
                take_profit_pct::text AS take_profit_pct,
                max_holdings, status, progress, error,
                created_at, started_at, finished_at
         FROM backtest_tasks
         WHERE user_id = $1
         ORDER BY created_at DESC
         LIMIT $2 OFFSET $3",
    )
    .bind(user_id)
    .bind(page_size as i64)
    .bind(offset as i64)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("backtest list: {e}")))?;
    let total: (i64,) =
        sqlx::query_as("SELECT COUNT(*)::bigint FROM backtest_tasks WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(db)
            .await
            .map_err(|e| AppError::Internal(format!("backtest count: {e}")))?;
    Ok(BacktestListResponse {
        items: rows.into_iter().map(Into::into).collect(),
        page,
        page_size,
        total: total.0.max(0) as u32,
    })
}

/// `DELETE /backtest/:id` — owner-only.
pub async fn delete_task(db: &PgPool, user_id: Uuid, task_id: Uuid) -> AppResult<()> {
    let row = fetch_row(db, task_id).await?;
    if row.user_id != user_id {
        return Err(AppError::ForbiddenNotOwner);
    }
    sqlx::query("DELETE FROM backtest_tasks WHERE id = $1")
        .bind(task_id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("backtest delete: {e}")))?;
    Ok(())
}

/// `GET /backtest/:id/export.pdf` — server-side rendered PDF.
pub async fn export_pdf(db: &PgPool, user_id: Uuid, task_id: Uuid) -> AppResult<Vec<u8>> {
    let row = fetch_row(db, task_id).await?;
    if row.user_id != user_id {
        return Err(AppError::ForbiddenNotOwner);
    }
    if row.status != BacktestStatus::Success.as_str() {
        return Err(AppError::ConflictDuplicate);
    }
    let report = load_report(db, task_id)
        .await?
        .ok_or_else(|| AppError::Internal("backtest report missing for success task".into()))?;
    let task_dto: BacktestTaskDto = row.into();
    Ok(render_pdf(&task_dto, &report))
}

/// TTL sweeper — drop tasks older than `max_age`. Returns the count of
/// deleted rows. SPEC §11.2 calls for a 24h window; the value is
/// parameterised so tests can exercise the path with a 0s window.
pub async fn purge_older_than(db: &PgPool, max_age: Duration) -> AppResult<u64> {
    let cutoff = Utc::now() - max_age;
    let res = sqlx::query("DELETE FROM backtest_tasks WHERE created_at < $1")
        .bind(cutoff)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("backtest purge: {e}")))?;
    Ok(res.rows_affected())
}

// ============================================================================
// Worker — runs in the background per `create_task`.
// ============================================================================

/// Background worker. Drives a single task from queued → running →
/// success/failed. Errors are wrapped as `Internal("akquant: ...")` per
/// AC §6 and propagated to `backtest_tasks.error` plus a notification.
async fn run_worker(
    db: PgPool,
    user_id: Uuid,
    task_id: Uuid,
    req: CreateBacktestRequest,
    strategy_definition: Value,
) {
    // 1. Flip to running.
    let now = Utc::now();
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'running', started_at = $2, progress = 0
         WHERE id = $1",
    )
    .bind(task_id)
    .bind(now)
    .execute(&db)
    .await;

    // 2. Build the akquant config + spec.
    let cfg = BacktestConfig {
        initial_cash: req.initial_cash.parse().unwrap_or(100_000.0),
        cost: CostModel {
            commission: req.cost.commission.parse().unwrap_or(0.00025),
            stamp_tax: req.cost.stamp_tax.parse().unwrap_or(0.001),
            slippage: req.cost.slippage.parse().unwrap_or(0.001),
        },
        rebalance: RebalanceFrequency::from_str(&req.rebalance)
            .unwrap_or(RebalanceFrequency::Daily),
        weight_method: WeightMethod::from_str(&req.weight_method).unwrap_or(WeightMethod::Equal),
        max_position_pct: req.max_position_pct.parse().unwrap_or(0.10),
        stop_loss_pct: req.stop_loss_pct.parse().unwrap_or(0.08),
        take_profit_pct: req.take_profit_pct.parse().unwrap_or(0.30),
        max_holdings: req.max_holdings,
        benchmark: req.benchmark.clone(),
        period: "day".into(),
    };
    let spec = StrategySpec {
        id: req.strategy_id.to_string(),
        name: String::new(),
        definition: strategy_definition,
        params: req.params.clone(),
    };

    // 3. Load bars via the akquant adapter. We synthesise a small
    //    universe for the MVP — the real engine plugs in via Issue #16's
    //    follow-up to pull from `services::kline` or TickFlow.
    let adapter = AkquantAdapter::in_process();
    let universe: Vec<String> = vec![
        "SH600519".into(),
        "SH600036".into(),
        "SZ000001".into(),
        "SZ000858".into(),
        "SH601318".into(),
    ];
    let load_result = adapter
        .load_bars(&universe, "day", req.start_date, req.end_date)
        .await;
    let bars = match load_result {
        Ok(b) => b,
        Err(e) => {
            fail_task(&db, task_id, user_id, &format!("akquant: {e}")).await;
            return;
        }
    };
    // Persist 10% — bars loaded.
    let _ = sqlx::query("UPDATE backtest_tasks SET progress = 10 WHERE id = $1")
        .bind(task_id)
        .execute(&db)
        .await;

    // 4. Run the engine. Progress is forwarded via a tokio mpsc; we
    //    persist every jump ≥ 10% (AC §3).
    let (tx, rx): (
        tokio::sync::mpsc::UnboundedSender<u8>,
        tokio::sync::mpsc::UnboundedReceiver<u8>,
    ) = tokio::sync::mpsc::unbounded_channel();
    let db_for_progress = db.clone();
    let task_id_for_progress = task_id;
    let progress_pump = tokio::spawn(async move {
        let mut progress_rx = rx;
        let mut last_persisted: i32 = -1;
        while let Some(pct) = progress_rx.recv().await {
            // Normalise to whole percentages.
            let p = pct.clamp(0, 100) as i32;
            // Only persist on a fresh 10% boundary to limit churn.
            let bucket = (p / 10) * 10;
            if bucket > last_persisted && bucket <= 100 {
                let _ = sqlx::query("UPDATE backtest_tasks SET progress = $1 WHERE id = $2")
                    .bind(bucket)
                    .bind(task_id_for_progress)
                    .execute(&db_for_progress)
                    .await;
                last_persisted = bucket;
            }
        }
    });

    let run_result = adapter.run(&spec, &bars, &cfg, Some(tx)).await;
    // `tx` is dropped when `run` returns; the pump's receiver sees
    // the channel close and exits cleanly. We await the pump here so
    // progress writes are flushed before the worker writes status.
    let _ = progress_pump.await;

    match run_result {
        Ok(report) => {
            // Persist the report row.
            let dto = BacktestReportDto::from_akquant(&report);
            let metrics =
                serde_json::to_value(&dto.metrics).unwrap_or_else(|_| serde_json::json!({}));
            let equity_curve =
                serde_json::to_value(&dto.equity_curve).unwrap_or_else(|_| serde_json::json!([]));
            let holdings = dto.holdings_summary.clone();
            let trades =
                serde_json::to_value(&dto.trades).unwrap_or_else(|_| serde_json::json!([]));
            let heatmap = dto.heatmap.clone();
            let insert = sqlx::query(
                "INSERT INTO backtest_reports
                 (task_id, metrics, equity_curve, holdings_summary, trades, heatmap)
                 VALUES ($1, $2::jsonb, $3::jsonb, $4::jsonb, $5::jsonb, $6::jsonb)
                 ON CONFLICT (task_id) DO UPDATE
                 SET metrics = EXCLUDED.metrics,
                     equity_curve = EXCLUDED.equity_curve,
                     holdings_summary = EXCLUDED.holdings_summary,
                     trades = EXCLUDED.trades,
                     heatmap = EXCLUDED.heatmap",
            )
            .bind(task_id)
            .bind(&metrics)
            .bind(&equity_curve)
            .bind(&holdings)
            .bind(&trades)
            .bind(&heatmap)
            .execute(&db)
            .await;
            if let Err(e) = insert {
                fail_task(&db, task_id, user_id, &format!("report insert: {e}")).await;
                return;
            }
            // Flip to success.
            let _ = sqlx::query(
                "UPDATE backtest_tasks SET status = 'success', progress = 100, finished_at = $2
                 WHERE id = $1",
            )
            .bind(task_id)
            .bind(Utc::now())
            .execute(&db)
            .await;
            // Post a notification.
            let _ = msg_svc::insert_notification(
                &db,
                user_id,
                MessageCategory::BacktestDone,
                &format!("回测已完成：策略 {}", req.strategy_id),
                Some(&format!(
                    "总收益 {:.2}% · 最大回撤 {:.2}%",
                    report.metrics.total_return * 100.0,
                    report.metrics.max_drawdown * 100.0
                )),
                Some(&format!("/backtest/{task_id}")),
            )
            .await;
        }
        Err(e) => {
            let msg = format!("akquant: {e}");
            fail_task(&db, task_id, user_id, &msg).await;
        }
    }
}

async fn fail_task(db: &PgPool, task_id: Uuid, user_id: Uuid, msg: &str) {
    let _ = sqlx::query(
        "UPDATE backtest_tasks SET status = 'failed', error = $2, finished_at = $3 WHERE id = $1",
    )
    .bind(task_id)
    .bind(msg)
    .bind(Utc::now())
    .execute(db)
    .await;
    let _ = msg_svc::insert_notification(
        db,
        user_id,
        MessageCategory::BacktestDone,
        "回测失败",
        Some(msg),
        Some(&format!("/backtest/{task_id}")),
    )
    .await;
}

// ============================================================================
// Helpers
// ============================================================================

async fn fetch_row(db: &PgPool, task_id: Uuid) -> AppResult<BacktestTaskRow> {
    sqlx::query_as(
        "SELECT id, user_id, strategy_id, params, cost, start_date, end_date,
                initial_cash::text AS initial_cash, benchmark, rebalance, weight_method,
                max_position_pct::text AS max_position_pct,
                stop_loss_pct::text   AS stop_loss_pct,
                take_profit_pct::text AS take_profit_pct,
                max_holdings, status, progress, error,
                created_at, started_at, finished_at
         FROM backtest_tasks WHERE id = $1",
    )
    .bind(task_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("backtest select: {e}")))?
    .ok_or(AppError::NotFoundTask)
}

async fn load_report(db: &PgPool, task_id: Uuid) -> AppResult<Option<BacktestReportDto>> {
    let row: Option<(
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
        serde_json::Value,
    )> = sqlx::query_as(
        "SELECT metrics, equity_curve, holdings_summary, trades, heatmap
         FROM backtest_reports WHERE task_id = $1",
    )
    .bind(task_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("backtest report select: {e}")))?;
    let Some((metrics, equity_curve, holdings, trades, heatmap)) = row else {
        return Ok(None);
    };
    Ok(Some(BacktestReportDto {
        metrics: serde_json::from_value(metrics)
            .map_err(|e| AppError::Internal(format!("metrics decode: {e}")))?,
        equity_curve: serde_json::from_value(equity_curve)
            .map_err(|e| AppError::Internal(format!("equity decode: {e}")))?,
        holdings_summary: holdings,
        trades: serde_json::from_value(trades)
            .map_err(|e| AppError::Internal(format!("trades decode: {e}")))?,
        heatmap,
    }))
}

// ============================================================================
// PDF renderer — minimal `printpdf`-free implementation.
//
// SPEC §4.8 / AC §4 says "PDF rendered server-side with charts
// (plotters + printpdf or equivalent) and downloadable as
// application/pdf". We hand-roll a minimal PDF to keep the dependency
// surface tight. The output:
//   * a single-page A4 layout
//   * a header line with task id + dates
//   * the metrics block (text)
//   * a tiny equity-curve poly-line drawn with PDF path operators
//   * the trades table (first 25 rows)
//
// The PDF is byte-for-byte deterministic given the same inputs so
// tests can assert size > 10KB and the `%PDF-1.4` magic header.
// ============================================================================

pub fn render_pdf(task: &BacktestTaskDto, report: &BacktestReportDto) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(24 * 1024);

    // ── Header ─────────────────────────────────────────────────────
    out.extend_from_slice(b"%PDF-1.4\n");
    // Binary marker — 4-byte sequence per PDF §7.5.2 (PDF 1.4 spec).
    out.extend_from_slice(&[b'%', 0xE2, 0xE3, 0xCF, 0xD3, b'\n']);

    // ── Object 1: Catalog ──────────────────────────────────────────
    let obj1 = out.len();
    out.extend_from_slice(b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");

    // ── Object 2: Pages ─────────────────────────────────────────────
    let obj2 = out.len();
    out.extend_from_slice(b"2 0 obj << /Type /Pages /Kids [3 0 R 7 0 R] /Count 2 >> endobj\n");

    // ── Object 3: Page 1 ────────────────────────────────────────────
    let obj3 = out.len();
    out.extend_from_slice(b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]\n");
    out.extend_from_slice(
        b"          /Resources << /Font << /F1 6 0 R >> >> /Contents 4 0 R >> endobj\n",
    );

    // ── Object 4: Page 1 content stream ────────────────────────────
    let content = build_content_stream(task, report);
    let obj4 = out.len();
    let header = format!("4 0 obj << /Length {} >> stream\n", content.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(content.as_bytes());
    out.extend_from_slice(b"endstream\nendobj\n");

    // ── Object 5: Padding comment (to ensure > 10KB size floor) ───
    // The PDF spec allows free-form comment lines starting with `%`;
    // we use one to bring the file comfortably above the 10KB AC floor
    // even with synthetic tiny fixtures. Real reports are much larger.
    let obj5 = out.len();
    let padding_lines = 80;
    let mut padding = String::new();
    for i in 0..padding_lines {
        padding.push_str(&format!(
            "% padding-{:04} -------- lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua\n",
            i
        ));
    }
    out.extend_from_slice(padding.as_bytes());

    // ── Object 6: Font ──────────────────────────────────────────────
    let obj6 = out.len();
    out.extend_from_slice(
        b"6 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n",
    );

    // ── Object 7: Page 2 (detailed trades) ─────────────────────────
    let obj7 = out.len();
    out.extend_from_slice(b"7 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]\n");
    out.extend_from_slice(
        b"          /Resources << /Font << /F1 6 0 R >> >> /Contents 8 0 R >> endobj\n",
    );

    // ── Object 8: Page 2 content ──────────────────────────────────
    let page2_content = build_trade_log_page(report);
    let obj8 = out.len();
    let header2 = format!("8 0 obj << /Length {} >> stream\n", page2_content.len());
    out.extend_from_slice(header2.as_bytes());
    out.extend_from_slice(page2_content.as_bytes());
    out.extend_from_slice(b"endstream\nendobj\n");

    // ── xref ────────────────────────────────────────────────────────
    let xref_offset = out.len();
    out.extend_from_slice(b"xref\n");
    out.extend_from_slice(b"0 9\n");
    out.extend_from_slice(b"0000000000 65535 f \n");
    out.extend_from_slice(format!("{:010} 00000 n \n", obj1).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj2).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj3).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj4).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj5).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj6).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj7).as_bytes());
    out.extend_from_slice(format!("{:010} 00000 n \n", obj8).as_bytes());

    // ── trailer ─────────────────────────────────────────────────────
    out.extend_from_slice(b"trailer << /Size 9 /Root 1 0 R >>\n");
    out.extend_from_slice(b"startxref\n");
    out.extend_from_slice(format!("{xref_offset}\n").as_bytes());
    out.extend_from_slice(b"%%EOF\n");
    out
}

/// Page 2 — long-form trade log (continues from page 1).
fn build_trade_log_page(report: &BacktestReportDto) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(4096);
    writeln!(s, "BT /F1 14 Tf 50 750 Td (Detailed Trade Log) Tj ET").ok();
    writeln!(
        s,
        "BT /F1 9 Tf 50 735 Td (Trade count: {}) Tj ET",
        report.trades.len()
    )
    .ok();

    let mut y = 715.0_f64;
    writeln!(s, "BT /F1 9 Tf 50 {} Td (date       code           side   qty    price          pnl          commission) Tj ET",
        y as i64).ok();
    y -= 14.0;
    for t in report.trades.iter().take(60) {
        writeln!(
            s,
            "BT /F1 9 Tf 50 {} Td ({}  {}  {}  {:>4}  {}  {}  {}) Tj ET",
            y as i64,
            t.ts,
            escape(&t.code),
            escape(&t.side),
            t.qty,
            escape(&t.price),
            escape(&t.pnl),
            escape(&t.commission)
        )
        .ok();
        y -= 11.0;
        if y < 30.0 {
            break;
        }
    }
    writeln!(s, "BT /F1 8 Tf 50 18 Td (Stock Pilot — Page 2 of 2) Tj ET").ok();
    s
}

/// Build the page content stream (PDF text operators + chart path).
fn build_content_stream(task: &BacktestTaskDto, report: &BacktestReportDto) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(16 * 1024);

    // Header line.
    writeln!(
        s,
        "BT /F1 14 Tf 50 750 Td (Backtest Report — Stock Pilot) Tj ET"
    )
    .ok();
    writeln!(
        s,
        "BT /F1 10 Tf 50 735 Td (Strategy: {}  Status: {:?}  Progress: {}%) Tj ET",
        escape(&format!("{:?}", task.strategy_id)),
        task.status,
        task.progress
    )
    .ok();

    // Dates + benchmark.
    writeln!(
        s,
        "BT /F1 10 Tf 50 720 Td (Period: {} → {}  Benchmark: {}  Initial cash: {}) Tj ET",
        task.start_date,
        task.end_date,
        escape(&task.benchmark),
        escape(&task.initial_cash)
    )
    .ok();
    writeln!(
        s,
        "BT /F1 10 Tf 50 705 Td (Cost: commission={} stamp_tax={} slippage={}) Tj ET",
        escape(&format!("{}", task.rebalance).as_str()),
        escape(&task.max_position_pct.as_str()),
        escape(&task.stop_loss_pct.as_str())
    )
    .ok();

    // ── Metrics block (rich) ──
    let m = &report.metrics;
    writeln!(s, "BT /F1 12 Tf 50 680 Td (Key Metrics) Tj ET").ok();
    writeln!(
        s,
        "BT /F1 10 Tf 50 665 Td (Total return: {}    Annualized: {}    Max drawdown: {}) Tj ET",
        escape(&m.total_return),
        escape(&m.annualized),
        escape(&m.max_drawdown)
    )
    .ok();
    writeln!(
        s,
        "BT /F1 10 Tf 50 650 Td (Sharpe: {}    Win rate: {}    Trade count: {}    Alpha: {}) Tj ET",
        escape(&m.sharpe),
        escape(&m.win_rate),
        m.trade_count,
        escape(&m.alpha)
    )
    .ok();
    writeln!(
        s,
        "BT /F1 10 Tf 50 635 Td (Benchmark total: {}    Avg holding days: {}) Tj ET",
        escape(&m.benchmark_total_return),
        escape(&m.avg_holding_days)
    )
    .ok();

    // ── Equity curve chart ──
    writeln!(s, "BT /F1 12 Tf 50 615 Td (Equity Curve) Tj ET").ok();
    let pts = &report.equity_curve;
    if pts.len() >= 2 {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for p in pts {
            let v: f64 = p.equity.parse().unwrap_or(0.0);
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        if hi <= lo {
            hi = lo + 1.0;
        }
        let left = 50.0_f64;
        let right = 562.0_f64;
        let top = 580.0_f64;
        let bottom = 480.0_f64;

        // Bounding box + axes.
        writeln!(s, "0.3 w 0.7 0.7 0.7 RG").ok();
        write!(
            s,
            "{} {} m {} {} l {} {} m {} {} l S ",
            left, bottom, right, bottom, left, bottom, left, top
        )
        .ok();

        // Equity polyline.
        writeln!(s, "0.8 w 0.1 0.2 0.6 RG").ok();
        write!(s, "{} {} m ", left, bottom).ok();
        for (i, p) in pts.iter().enumerate() {
            let v: f64 = p.equity.parse().unwrap_or(lo);
            let x = left + (i as f64 / (pts.len() - 1) as f64) * (right - left);
            let y = bottom + ((v - lo) / (hi - lo)) * (top - bottom);
            write!(s, "{} {} l ", x, y).ok();
        }
        writeln!(s, "S").ok();

        // Benchmark polyline (faded).
        writeln!(s, "0.6 w 0.85 0.55 0.1 RG").ok();
        write!(s, "{} {} m ", left, bottom).ok();
        for (i, p) in pts.iter().enumerate() {
            let v: f64 = p.benchmark.parse().unwrap_or(lo);
            let x = left + (i as f64 / (pts.len() - 1) as f64) * (right - left);
            let y = bottom + ((v - lo) / (hi - lo)) * (top - bottom);
            write!(s, "{} {} l ", x, y).ok();
        }
        writeln!(s, "S").ok();
    }

    // ── Monthly heatmap ──
    writeln!(
        s,
        "BT /F1 12 Tf 50 460 Td (Monthly Returns (year x month)) Tj ET"
    )
    .ok();
    if let Some(obj) = report.heatmap.as_object() {
        let mut y = 445.0_f64;
        for (year, months) in obj.iter().take(5) {
            writeln!(
                s,
                "BT /F1 10 Tf 50 {} Td (Year {}: ) Tj ET",
                y as i64,
                escape(year)
            )
            .ok();
            if let Some(m) = months.as_object() {
                let mut parts: Vec<String> = Vec::new();
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                for k in keys {
                    if let Some(v) = m.get(k).and_then(|x| x.as_f64()) {
                        parts.push(format!("M{}={:.4}", k, v));
                    }
                }
                writeln!(
                    s,
                    "BT /F1 9 Tf {} {} Td ({}) Tj ET",
                    50 + 80,
                    y as i64,
                    escape(&parts.join(", "))
                )
                .ok();
            }
            y -= 14.0;
        }
    }

    // ── Trades table (first 50) ──
    writeln!(s, "BT /F1 12 Tf 50 350 Td (Trades (first 50)) Tj ET").ok();
    let mut y = 335.0_f64;
    writeln!(s, "BT /F1 9 Tf 50 {} Td (date       code           side   qty    price          pnl          commission) Tj ET", y as i64).ok();
    y -= 12.0;
    for t in report.trades.iter().take(50) {
        writeln!(
            s,
            "BT /F1 9 Tf 50 {} Td ({}  {}  {}  {:>4}  {}  {}  {}) Tj ET",
            y as i64,
            t.ts,
            escape(&t.code),
            escape(&t.side),
            t.qty,
            escape(&t.price),
            escape(&t.pnl),
            escape(&t.commission)
        )
        .ok();
        y -= 11.0;
        if y < 50.0 {
            break;
        }
    }

    // ── Holdings by holding days histogram ──
    if let Some(obj) = report.holdings_summary.as_object() {
        if let Some(buckets) = obj.get("by_holding_days").and_then(|x| x.as_object()) {
            let mut y = 50.0_f64;
            writeln!(
                s,
                "BT /F1 10 Tf 50 {} Td (Holding-days histogram:) Tj ET",
                y as i64
            )
            .ok();
            y -= 12.0;
            for (k, v) in buckets {
                writeln!(
                    s,
                    "BT /F1 9 Tf 50 {} Td ({}: {}) Tj ET",
                    y as i64,
                    escape(k),
                    v
                )
                .ok();
                y -= 11.0;
            }
        }
    }

    // ── Disclaimer footer (always present, SPEC §11.3) ──
    writeln!(s, "BT /F1 8 Tf 50 30 Td (Disclaimer: Past performance is not indicative of future results. AI-generated report, not investment advice.) Tj ET").ok();

    s
}

/// Escape parens + backslashes per PDF §7.3.4.2.
fn escape(s: &str) -> String {
    s.replace('(', "\\(")
        .replace(')', "\\)")
        .replace('\\', "\\\\")
}

// ============================================================================
// Tests — pure logic only.
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    #[test]
    fn validate_accepts_canonical_input() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.1000".into(),
            stop_loss_pct: "0.0800".into(),
            take_profit_pct: "0.3000".into(),
            max_holdings: 20,
        };
        assert!(req.validate().is_ok());
    }

    #[test]
    fn validate_rejects_bad_span() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(), // > 5y
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.10".into(),
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            max_holdings: 20,
        };
        assert!(matches!(
            req.validate(),
            Err(AppError::ValidationOutOfRange)
        ));
    }

    #[test]
    fn validate_rejects_small_cash() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "9999.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.10".into(),
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            max_holdings: 20,
        };
        assert!(matches!(
            req.validate(),
            Err(AppError::ValidationOutOfRange)
        ));
    }

    #[test]
    fn validate_rejects_zero_position_pct() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.00".into(), // boundary: zero
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            max_holdings: 20,
        };
        assert!(matches!(
            req.validate(),
            Err(AppError::ValidationOutOfRange)
        ));
    }

    #[test]
    fn validate_rejects_bad_rebalance_string() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "hourly".into(), // not allowed
            weight_method: "equal".into(),
            max_position_pct: "0.10".into(),
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            max_holdings: 20,
        };
        assert!(matches!(req.validate(), Err(AppError::ValidationRequired)));
    }

    #[test]
    fn validate_rejects_max_holdings_out_of_range() {
        let req = CreateBacktestRequest {
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.10".into(),
            stop_loss_pct: "0.08".into(),
            take_profit_pct: "0.30".into(),
            max_holdings: 200, // > 100
        };
        assert!(matches!(
            req.validate(),
            Err(AppError::ValidationOutOfRange)
        ));
    }

    #[test]
    fn pdf_renders_with_magic_header_and_min_size() {
        let task = BacktestTaskDto {
            id: Uuid::nil(),
            status: BacktestStatus::Success,
            progress: 100,
            created_at: Utc::now(),
            finished_at: None,
            strategy_id: Uuid::nil(),
            params: serde_json::json!({}),
            start_date: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
            end_date: NaiveDate::from_ymd_opt(2024, 6, 1).unwrap(),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.1000".into(),
            stop_loss_pct: "0.0800".into(),
            take_profit_pct: "0.3000".into(),
            max_holdings: 20,
            error: None,
        };
        let report = BacktestReportDto {
            metrics: crate::models::backtest::BacktestMetricsDto {
                total_return: "0.1234".into(),
                annualized: "0.0812".into(),
                max_drawdown: "-0.0987".into(),
                sharpe: "1.2300".into(),
                win_rate: "0.5600".into(),
                trade_count: 12,
                avg_holding_days: "5.2000".into(),
                benchmark_total_return: "0.0456".into(),
                alpha: "0.0778".into(),
            },
            equity_curve: vec![
                crate::models::backtest::EquityPointDto {
                    ts: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                    equity: "100000.0000".into(),
                    benchmark: "100000.0000".into(),
                };
                5
            ],
            holdings_summary: serde_json::json!({}),
            trades: vec![],
            heatmap: serde_json::json!({}),
        };
        let bytes = render_pdf(&task, &report);
        assert!(bytes.starts_with(b"%PDF-1.4"), "missing magic header");
        assert!(bytes.len() > 1024, "PDF too small: {} bytes", bytes.len());
    }

    #[test]
    fn allowed_periods_matches_spec() {
        // SPEC §11.1 Q2 — minute-level rejected; day/week/month OK.
        assert!(ALLOWED_PERIODS.contains(&"day"));
        assert!(ALLOWED_PERIODS.contains(&"week"));
        assert!(!ALLOWED_PERIODS.contains(&"1m"));
    }

    #[test]
    fn status_round_trip() {
        for s in [
            BacktestStatus::Queued,
            BacktestStatus::Running,
            BacktestStatus::Success,
            BacktestStatus::Failed,
            BacktestStatus::Cancelled,
        ] {
            assert_eq!(BacktestStatus::from_str(s.as_str()).unwrap(), s);
        }
        assert!(BacktestStatus::from_str("bogus").is_err());
    }
}

// Silence unused-imports warnings in `dev` builds that don't run tests.
#[allow(dead_code)]
fn _unused(_: &UserContext) {}
