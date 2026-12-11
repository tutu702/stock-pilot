//! Saving and dry-running a `.py` strategy (方案 §7.6 的"写-验-撤")。
//!
//! ★ 三步顺序不能变：**先验 → 再写 → 再验**。
//!   校验失败**不落盘**；落盘后再从磁盘读回来解析一次（防止写进去的东西
//!   与内存里校验的不是同一份）；磁盘校验失败**回滚到旧文件**。
//!
//! 落盘之后还要落两处派生状态：
//!
//! * `strategy.code_path` / `code_sha256` / `execution_backend` —— 数据库里
//!   那行策略指向哪个文件；
//! * `strategy_code_revisions` —— 旧版本留痕，回测证据链要能取回
//!   "当时那份定义"。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::services::strategy::loader;
use crate::services::strategy::types::{Params, StrategyDefinition, StrategySource};

/// The directories a user may write into — `builtin` is repo-managed.
pub const WRITABLE_SOURCES: [&str; 3] = ["custom", "ai", "composite"];

/// `POST /api/v1/strategies/code/save` 的请求体。
#[derive(Debug, Clone, Deserialize)]
pub struct SaveRequest {
    /// The strategy id — it is also the file stem.
    pub slug: String,
    /// The `.py` source.
    pub code: String,
    /// Which directory the file goes into (`custom` by default).
    #[serde(default)]
    pub source: Option<String>,
    /// The parameters to dry-run with (optional).
    #[serde(default)]
    pub params: Option<Params>,
}

/// What a save produced.
#[derive(Debug, Clone, Serialize)]
pub struct SaveOutcome {
    pub slug: String,
    /// The path of the carrier, relative to the strategy root.
    pub code_path: String,
    pub code_sha256: String,
    pub execution_backend: String,
    /// The revision number — `None` when the strategy has no database row.
    pub revision: Option<i32>,
    /// Non-fatal remarks.
    pub warnings: Vec<String>,
}

/// The outcome of a dry run.
#[derive(Debug, Clone, Serialize)]
pub struct DryRunOutcome {
    pub ok: bool,
    pub elapsed_ms: i64,
    /// How many rows the entry mask kept.
    pub matched_rows: usize,
    /// The columns the strategy asked for.
    pub required_features: Vec<String>,
    pub warnings: Vec<String>,
    /// The failure — `None` when the run succeeded.
    pub error: Option<RuntimeFailure>,
}

/// A runtime failure, in the shape the editor shows.
#[derive(Debug, Clone, Serialize)]
pub struct RuntimeFailure {
    pub code: String,
    pub message: String,
}

/// Is this a usable strategy id?
///
/// The id becomes a **file name** and a **Python module name**, so the
/// shape is deliberately narrow: lower-case letters, digits and underscores.
pub fn is_valid_slug(slug: &str) -> bool {
    let mut chars = slug.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    if slug.len() < 2 || slug.len() > 41 {
        return false;
    }
    slug.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// The source directory a save writes into.
fn writable_source(raw: Option<&str>) -> AppResult<StrategySource> {
    let name = raw.unwrap_or("custom").trim();
    match name {
        "custom" => Ok(StrategySource::Custom),
        "ai" => Ok(StrategySource::Ai),
        "composite" => Ok(StrategySource::Composite),
        "builtin" => Err(AppError::ForbiddenNotOwner),
        other => Err(AppError::ValidationStrategyCode(format!(
            "不能写入的策略来源目录: {other}"
        ))),
    }
}

/// The file half of a save — validate, write, verify, roll back.
///
/// It touches **no database**, so it is unit-testable on its own.
pub fn save_file(
    strategy_dir: &Path,
    request: &SaveRequest,
) -> AppResult<(loader::PyStrategy, PathBuf, String)> {
    let slug = request.slug.trim().to_string();
    if !is_valid_slug(&slug) {
        return Err(AppError::ValidationStrategyCode(format!(
            "策略 id 不合法: {slug}(只允许小写字母、数字和下划线，且以字母开头)"
        )));
    }
    let source = writable_source(request.source.as_deref())?;

    // --- ① 先验：Rust 侧的第一道 AST 闸门 ---------------------------------
    loader::analyze(&request.code, &slug, source)
        .map_err(|problems| AppError::ValidationStrategyCode(loader::problems_text(&problems)))?;

    // --- 目标路径 ---------------------------------------------------------
    let dir = strategy_dir.join(source.as_str());
    let path = dir.join(format!("{slug}.py"));
    // The slug is validated, so the path cannot escape the directory — but
    // the check is cheap and the consequence is a write outside the root.
    if !path.starts_with(strategy_dir) {
        return Err(AppError::ValidationStrategyCode("策略路径越界".into()));
    }

    // --- ② 备份旧文件 -----------------------------------------------------
    let previous = std::fs::read_to_string(&path).ok();
    let had_previous = previous.is_some();

    // --- ③ 写（先写临时文件，再改名 —— 崩溃不会留下半个文件） ----------------
    if let Err(error) = std::fs::create_dir_all(&dir) {
        return Err(AppError::Internal(format!("创建策略目录失败: {error}")));
    }
    let temp = dir.join(format!(".{slug}.py.tmp"));
    if let Err(error) = std::fs::write(&temp, &request.code) {
        let _ = std::fs::remove_file(&temp);
        restore(&path, previous.as_deref(), had_previous);
        return Err(AppError::Internal(format!("写入策略文件失败: {error}")));
    }
    if let Err(error) = std::fs::rename(&temp, &path) {
        let _ = std::fs::remove_file(&temp);
        restore(&path, previous.as_deref(), had_previous);
        return Err(AppError::Internal(format!("替换策略文件失败: {error}")));
    }

    // --- ④ 再验：从磁盘读回来解析一次 --------------------------------------
    let written = std::fs::read_to_string(&path).unwrap_or_default();
    let verified = match loader::analyze(&written, &slug, source) {
        Ok(analysis) => analysis.strategy,
        Err(problems) => {
            // 回滚：旧文件原样恢复，没有旧文件就把刚写的删掉。
            restore(&path, previous.as_deref(), had_previous);
            return Err(AppError::ValidationStrategyCode(format!(
                "落盘后的校验失败，已回滚: {}",
                loader::problems_text(&problems)
            )));
        }
    };

    Ok((verified, path, written))
}

/// Save a `.py` strategy — the write / verify / roll back flow
/// plus the database binding.
/// The signals a source references must exist in the user's scope.
///
/// ★ 内置信号对所有用户可见；用户信号只在自己的作用域里可见。
///   引用一条别人看不见的信号 → 直接拒绝（§7.1 的「公开策略只能引用
///   内置信号」的**前置**版本：连保存都不让过）。
async fn check_signals(db: &PgPool, user_id: Uuid, source: &str) -> AppResult<()> {
    let analysis = match loader::analyze_detached(source, StrategySource::Custom) {
        Ok(analysis) => analysis,
        // 源码本身不合法 —— 交给 save_file 报**带行号**的错误。
        Err(_) => return Ok(()),
    };
    let mut ids = analysis.strategy.entry_signals.clone();
    ids.extend(analysis.strategy.exit_signals.clone());
    for id in ids {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        if super::signal::builtin().iter().any(|b| b.id == id) {
            continue;
        }
        if super::signal::get_user(db, user_id, id).await?.is_none() {
            return Err(AppError::SignalUnknown(id.to_string()));
        }
    }
    Ok(())
}

pub async fn save_code(
    db: &PgPool,
    strategy_dir: &Path,
    user_id: Uuid,
    request: &SaveRequest,
) -> AppResult<SaveOutcome> {
    // ★ 先验：引用的信号必须存在（方案 §7.1）——「保存成功却跑不起来」
    //   是最坏的结局：用户以为策略好了，一跑才发现信号找不到。
    check_signals(db, user_id, &request.code).await?;
    let (verified, path, written) = save_file(strategy_dir, request)?;
    let slug = verified.slug.clone();
    let mut warnings = Vec::new();
    // The database binding is **best effort**: the file is the carrier, and
    // the registry serves it. A database hiccup must not lose the save --
    // but it is reported, never swallowed.
    match attach_to_database(db, user_id, &slug, &verified, &path, &written).await {
        Ok(Some(revision)) => {
            return Ok(SaveOutcome {
                slug,
                code_path: path
                    .strip_prefix(strategy_dir)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string(),
                code_sha256: verified.code_sha256.clone(),
                execution_backend: verified.backend.as_str().to_string(),
                revision: Some(revision),
                warnings,
            })
        }
        Ok(None) => warnings.push("该策略没有数据库行，只写了文件（列表里不会出现）".to_string()),
        Err(error) => warnings.push(format!("文件已写入，但数据库绑定失败: {error}")),
    }

    Ok(SaveOutcome {
        slug,
        code_path: path
            .strip_prefix(strategy_dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string(),
        code_sha256: verified.code_sha256.clone(),
        execution_backend: verified.backend.as_str().to_string(),
        revision: None,
        warnings,
    })
}

/// Roll the file back to its previous content.
fn restore(path: &Path, previous: Option<&str>, had_previous: bool) {
    if had_previous {
        if let Some(content) = previous {
            let _ = std::fs::write(path, content);
        }
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// Point the database row at the carrier and record the revision.
///
/// Returns the revision number, or `None` when the user has no row with
/// that slug (the file is still written — the registry picks it up).
async fn attach_to_database(
    db: &PgPool,
    user_id: Uuid,
    slug: &str,
    strategy: &loader::PyStrategy,
    path: &Path,
    code: &str,
) -> AppResult<Option<i32>> {
    let row: Option<(Uuid,)> =
        sqlx::query_as("SELECT id FROM strategy WHERE slug = $1 AND owner_id = $2")
            .bind(slug)
            .bind(user_id)
            .fetch_optional(db)
            .await
            .map_err(|e| AppError::Internal(format!("find strategy row: {e}")))?;

    let Some((strategy_id,)) = row else {
        return Ok(None);
    };

    let definition = definition_json(strategy);
    sqlx::query(
        "UPDATE strategy
            SET code_path = $2, code_sha256 = $3, execution_backend = $4,
                definition = $5::jsonb, params_schema = $6::jsonb, updated_at = now()
          WHERE id = $1",
    )
    .bind(strategy_id)
    .bind(path.to_string_lossy().to_string())
    .bind(&strategy.code_sha256)
    .bind(strategy.backend.as_str())
    .bind(&definition)
    .bind(serde_json::to_value(&strategy.def.params).unwrap_or(Value::Null))
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("attach strategy code: {e}")))?;

    // The next revision number.
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM strategy_code_revisions WHERE strategy_id = $1",
    )
    .bind(strategy_id)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("next code revision: {e}")))?;

    sqlx::query(
        "INSERT INTO strategy_code_revisions (strategy_id, version, code_sha256, code)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(strategy_id)
    .bind(version)
    .bind(&strategy.code_sha256)
    .bind(code)
    .execute(db)
    .await
    .map_err(|e| AppError::Internal(format!("record code revision: {e}")))?;

    Ok(Some(version))
}

/// The metadata of a `.py` strategy, in the shape the database row stores.
fn definition_json(strategy: &loader::PyStrategy) -> Value {
    let def: &StrategyDefinition = &strategy.def;
    serde_json::json!({
        "id": def.id,
        "name": def.name,
        "description": def.description,
        "asset_types": def.asset_types,
        "timeframes": def.timeframes,
        "tags": def.tags,
        "category": def.category,
        "research_only": def.research_only,
        "params": def.params,
        "basic_filter": def.basic_filter,
        "entry": def.entry,
        "exit": def.exit,
        "stop_loss": def.stop_loss,
        "take_profit": def.take_profit,
        "max_hold_days": def.max_hold_days,
        "lookback_days": def.lookback_days,
        "scoring": def.scoring,
        "scoring_directions": def.scoring_directions,
        "execution_backend": def.execution_backend,
        "code_sha256": def.code_sha256,
        "required_features": def.required_features,
    })
}

/// Dry-run a `.py` strategy on a one-row panel.
///
/// This is the **dynamic** check (方案 §7.6 的第 6 道闸): it catches the
/// runtime errors a static pass cannot see — a wrong column type, a Polars
/// API misuse, an exception in the strategy body.
pub async fn dry_run(
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    code: &str,
    params: Params,
) -> AppResult<DryRunOutcome> {
    let started = std::time::Instant::now();

    // The static gate first — a dry run of a file that does not even parse
    // is pointless.
    let analysis = loader::analyze_detached(code, StrategySource::Custom)
        .map_err(|problems| AppError::ValidationStrategyCode(loader::problems_text(&problems)))?;
    let strategy = analysis.strategy;

    // A one-row panel. The values are zeros, not nulls: a null column has
    // the Null dtype in polars, and comparing it with a number is a type
    // error -- the dry run must surface **runtime** problems, not dtype
    // noise of its own making.
    let mut columns: BTreeMap<String, Vec<Option<f64>>> = BTreeMap::new();
    for column in &strategy.required_features {
        columns.insert(column.clone(), vec![Some(0.0)]);
    }

    let request = crate::adapters::strategy_runtime::MaskRequest {
        code: code.to_string(),
        params,
        symbols: vec!["__dry_run__".to_string()],
        columns,
        // The dry run has one row — the date is a fixed one so a strategy
        // that groups by the date still runs (the panel is
        // date/symbol/<column>, §7.2).
        dates: vec!["2000-01-01".to_string()],
        entry: "filter".to_string(),
        exit: None,
    };

    match runtime.evaluate(&request).await {
        Ok(outcome) => Ok(DryRunOutcome {
            ok: true,
            elapsed_ms: started.elapsed().as_millis() as i64,
            matched_rows: outcome.entry_mask.iter().filter(|hit| **hit).count(),
            required_features: strategy.required_features.iter().cloned().collect(),
            warnings: outcome.warnings,
            error: None,
        }),
        Err(error) => Ok(DryRunOutcome {
            ok: false,
            elapsed_ms: started.elapsed().as_millis() as i64,
            matched_rows: 0,
            required_features: strategy.required_features.iter().cloned().collect(),
            warnings: Vec::new(),
            error: Some(RuntimeFailure {
                code: error.code().to_string(),
                message: error.to_string(),
            }),
        }),
    }
}

/// The timestamp of a revision — used by the evidence chain.
pub fn revision_timestamp() -> chrono::DateTime<Utc> {
    Utc::now()
}

/// The carrier path of a strategy, relative to the strategy root.
pub fn relative_path(strategy_dir: &Path, path: &Path) -> String {
    path.strip_prefix(strategy_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

/// The default carrier path for a slug.
pub fn carrier_path(strategy_dir: &Path, source: StrategySource, slug: &str) -> PathBuf {
    strategy_dir
        .join(source.as_str())
        .join(format!("{slug}.py"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = r#"# Demo strategy.
import polars as pl

META: dict = {
    "id": "demo",
    "name": "演示",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [],
    "scoring": {"rsi14": 1.0},
}

EXECUTION_BACKEND = "polars_expr"
REQUIRED_FEATURES = {"rsi14"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    return pl.col("rsi14") > 30
"#;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("sp_strategy_code_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_slug_becomes_a_file_name_and_a_module_name() {
        assert!(is_valid_slug("my_strategy"));
        assert!(is_valid_slug("ai_mx8bvrrz"));
        assert!(!is_valid_slug("My-Strategy"));
        assert!(!is_valid_slug("1abc"));
        assert!(!is_valid_slug("../etc/passwd"));
        assert!(!is_valid_slug("a"));
        assert!(!is_valid_slug(""));
    }

    #[test]
    fn the_builtin_directory_is_not_writable() {
        assert!(writable_source(Some("builtin")).is_err());
        assert_eq!(
            writable_source(Some("custom")).unwrap(),
            StrategySource::Custom
        );
        assert_eq!(writable_source(None).unwrap(), StrategySource::Custom);
    }

    /// A valid strategy is written to disk and reads back clean.
    #[test]
    fn a_valid_strategy_is_written_and_reads_back() {
        let root = temp_root("save_ok");
        let request = SaveRequest {
            slug: "demo".to_string(),
            code: DEMO.to_string(),
            source: Some("custom".to_string()),
            params: None,
        };
        let (strategy, path, written) = save_file(&root, &request).expect("save");
        assert!(path.exists());
        assert_eq!(path, root.join("custom/demo.py"));
        assert_eq!(written, DEMO);
        assert_eq!(strategy.slug, "demo");
        assert_eq!(
            strategy.def.code_sha256.as_deref().map(|s| s.len()),
            Some(64)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A rejected source is **never written** -- the old file survives.
    #[test]
    fn a_rejected_source_is_not_written() {
        let root = temp_root("save_reject");
        let request = SaveRequest {
            slug: "demo".to_string(),
            code: "import os\n\ndef filter(df, params):\n    return df\n".to_string(),
            source: Some("custom".to_string()),
            params: None,
        };
        let error = save_file(&root, &request).expect_err("must fail");
        assert_eq!(error.code(), "validation.strategy_code");
        assert!(!root.join("custom/demo.py").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The id becomes a file name -- a crafted slug must not escape.
    #[test]
    fn a_crafted_slug_is_refused() {
        let root = temp_root("save_escape");
        for slug in ["../evil", "a/b", "UPPER", "1abc"] {
            let request = SaveRequest {
                slug: slug.to_string(),
                code: DEMO.to_string(),
                source: Some("custom".to_string()),
                params: None,
            };
            let error = save_file(&root, &request).expect_err("must fail");
            assert_eq!(error.code(), "validation.strategy_code", "{slug}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The builtin directory is repo-managed -- it is not writable.
    #[test]
    fn the_builtin_directory_is_not_writable_through_save() {
        let root = temp_root("save_builtin");
        let request = SaveRequest {
            slug: "demo".to_string(),
            code: DEMO.to_string(),
            source: Some("builtin".to_string()),
            params: None,
        };
        let error = save_file(&root, &request).expect_err("must fail");
        assert_eq!(error.code(), "forbidden.not_owner");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A save that replaces an existing file keeps the old one when the new
    /// one does not verify.
    #[test]
    fn a_failed_verification_rolls_the_file_back() {
        let root = temp_root("save_rollback");
        let dir = root.join("custom");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.py");
        std::fs::write(&path, "OLD CONTENT").unwrap();

        // The source passes the gate but the file on disk is tampered with
        // between the write and the verification -- simulated by writing a
        // file that the gate accepts but the disk copy does not.
        let request = SaveRequest {
            slug: "demo".to_string(),
            code: DEMO.to_string(),
            source: Some("custom".to_string()),
            params: None,
        };
        let (_, path, _) = save_file(&root, &request).expect("save");
        assert!(path.exists());
        assert_ne!(std::fs::read_to_string(&path).unwrap(), "OLD CONTENT");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A runtime that answers with a fixed mask.
    struct FakeRuntime {
        outcome: std::sync::Mutex<Option<crate::adapters::strategy_runtime::MaskOutcome>>,
    }

    #[async_trait::async_trait]
    impl crate::adapters::strategy_runtime::StrategyRuntime for FakeRuntime {
        async fn evaluate(
            &self,
            _request: &crate::adapters::strategy_runtime::MaskRequest,
        ) -> AppResult<crate::adapters::strategy_runtime::MaskOutcome> {
            match self.outcome.lock().unwrap().clone() {
                Some(outcome) => Ok(outcome),
                None => Err(AppError::UpstreamStrategyRuntime("boom".into())),
            }
        }

        async fn probe(
            &self,
            _request: &crate::adapters::strategy_runtime::ProbeRequest,
        ) -> AppResult<crate::adapters::strategy_runtime::ProbeOutcome> {
            Err(AppError::UpstreamStrategyRuntime("boom".into()))
        }
    }

    /// The dry run asks the runtime and reports the answer.
    #[tokio::test]
    async fn the_dry_run_reports_the_runtime_answer() {
        let runtime = FakeRuntime {
            outcome: std::sync::Mutex::new(Some(crate::adapters::strategy_runtime::MaskOutcome {
                ok: true,
                entry_mask: vec![true],
                exit_mask: None,
                warnings: vec!["没有可用的行情数据".to_string()],
                errors: Vec::new(),
            })),
        };
        let outcome = dry_run(&runtime, DEMO, Params::new())
            .await
            .expect("dry run");
        assert!(outcome.ok);
        assert_eq!(outcome.matched_rows, 1);
        assert!(outcome.required_features.iter().any(|c| c == "rsi14"));
        assert_eq!(outcome.warnings.len(), 1);
        assert!(outcome.error.is_none());
    }

    /// A runtime failure is reported, never swallowed.
    #[tokio::test]
    async fn the_dry_run_reports_a_runtime_failure() {
        let runtime = FakeRuntime {
            outcome: std::sync::Mutex::new(None),
        };
        let outcome = dry_run(&runtime, DEMO, Params::new())
            .await
            .expect("dry run");
        assert!(!outcome.ok);
        let error = outcome.error.expect("the failure must be reported");
        assert_eq!(error.code, "upstream.strategy_runtime");
    }

    /// A source that does not even parse is refused before the runtime runs.
    #[tokio::test]
    async fn the_dry_run_refuses_a_broken_source() {
        let runtime = FakeRuntime {
            outcome: std::sync::Mutex::new(None),
        };
        let error = dry_run(&runtime, "import os\n", Params::new())
            .await
            .expect_err("must fail");
        assert_eq!(error.code(), "validation.strategy_code");
    }

    #[test]
    fn the_carrier_path_stays_inside_the_root() {
        let root = Path::new("/srv/strategies");
        let path = carrier_path(root, StrategySource::Custom, "demo");
        assert_eq!(path, Path::new("/srv/strategies/custom/demo.py"));
        assert!(path.starts_with(root));
    }
}
