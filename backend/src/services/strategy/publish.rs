//! 发布闸门（方案 §7.6 / §10.2）—— 策略上线的**唯一**人审入口。
//!
//! 三道前置条件，**缺一不可**：
//!
//! 1. **来源是 AI 且处于草稿态** —— 只有 AI 生成的策略要过人审；
//!    用户手写的策略不需要（那是用户自己的事）。
//! 2. **至少一次成功 run** —— 没跑过的策略不许上线。
//! 3. **抽样一致性校验通过** —— Rust 侧与 Python 侧对同一批因子列
//!    逐元素比对（容差 1e-9）；超容差 → 拒绝发布。
//!
//! ★ **一致性校验的诚实边界**：本轮的比对覆盖的是**算子层**
//!   （`services::factor::consistency`）—— 两边用同一批输入、同一份
//!   算子定义各自求值后逐元素比对。策略自己写出来的派生列（如
//!   shift().over("symbol")）**不在**本轮的覆盖范围内。**这一点必须
//!   写进发布的响应里**，不能假装覆盖了。

use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::services::strategy::loader;
use crate::services::strategy::registry::Registry;
use crate::services::strategy::types::StrategySource;

/// The result of a publish attempt.
#[derive(Debug, Clone, Serialize)]
pub struct PublishOutcome {
    /// The strategy id.
    pub slug: String,
    /// Whether it is published now.
    pub published: bool,
    /// The checks that ran.
    pub checks: Vec<PublishCheck>,
    /// The caveats the user must see.
    pub limitations: Vec<String>,
}

/// One publish precondition.
#[derive(Debug, Clone, Serialize)]
pub struct PublishCheck {
    /// The check's name.
    pub name: String,
    /// Whether it passed.
    pub ok: bool,
    /// The detail.
    pub detail: String,
}

/// The tolerance of the cross-host sampling check (§7.2 第五条).
pub const CONSISTENCY_TOLERANCE: f64 = 1e-9;

/// Publish one strategy.
///
/// The strategy must be an **AI-generated draft** that has already run
/// at least once and whose factor columns agree across the two hosts.
pub async fn publish(
    db: &PgPool,
    registry: &Registry,
    runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    user_id: Uuid,
    slug: &str,
) -> AppResult<PublishOutcome> {
    let mut checks = Vec::new();

    // --- ① source + draft ------------------------------------------------
    let Some(registered) = registry.get(slug) else {
        return Err(AppError::NotFoundStrategy);
    };
    let source = registered.source;
    let research_only = registered.def.research_only;
    let is_ai = source == StrategySource::Ai;
    let is_draft = research_only;
    checks.push(PublishCheck {
        name: "来源与草稿态".to_string(),
        ok: is_ai && is_draft,
        detail: format!(
            "来源 {}，{}",
            source.as_str(),
            if is_draft { "草稿态" } else { "已发布" }
        ),
    });
    if !is_ai {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {slug} 的来源是 {}，只有 AI 生成的策略需要发布闸门",
            source.as_str()
        )));
    }
    if !is_draft {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {slug} 已经发布过了"
        )));
    }

    // --- ② at least one successful run ------------------------------------
    let runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM strategy_cache
          WHERE user_id = $1 AND strategy_id = $2 AND total >= 0",
    )
    .bind(user_id)
    .bind(slug)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("count strategy runs: {e}")))?;
    checks.push(PublishCheck {
        name: "至少一次成功 run".to_string(),
        ok: runs > 0,
        detail: format!("成功运行 {runs} 次"),
    });
    if runs == 0 {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {slug} 还没有成功运行过 —— 先跑一次再发布"
        )));
    }

    // --- ③ the sampling consistency check ---------------------------------
    //
    // ★ This one **runs** the cross-host comparison (方案 §7.2 第五条).
    //   A runtime that is unavailable fails loudly (502) — "could not
    //   check" is not the same as "checked and passed".
    let consistency = consistency::check(registry, slug, runtime).await?;
    let consistency_detail = consistency.detail.clone();
    checks.push(PublishCheck {
        name: "抽样一致性校验".to_string(),
        ok: consistency.ok,
        detail: consistency.detail,
    });

    if !consistency.ok {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {slug} 未通过跨宿主一致性校验（容差 {:e}）—— {}",
            consistency.tolerance, consistency_detail
        )));
    }

    let limitations = consistency.limitations;

    // --- the publish itself ------------------------------------------------
    // The file is the carrier — publishing flips the file's research_only
    // flag and rewrites it through the write / verify / roll back flow.
    let path = registered.path.clone();
    let source_text = tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| AppError::Internal(format!("read strategy carrier: {e}")))?;
    let published_text = mark_published(&source_text);
    if published_text == source_text {
        return Err(AppError::ValidationStrategyConfig(format!(
            "策略 {slug} 的载体里没有 research_only 标记，无法发布"
        )));
    }
    // The published source must still parse — the flag flip is a source
    // edit, and a broken edit must not land.
    loader::analyze(&published_text, slug, StrategySource::Ai).map_err(|problems| {
        AppError::ValidationStrategyCode(format!(
            "发布前的源码校验失败: {}",
            loader::problems_text(&problems)
        ))
    })?;

    tokio::fs::write(&path, &published_text)
        .await
        .map_err(|e| AppError::Internal(format!("write strategy carrier: {e}")))?;

    Ok(PublishOutcome {
        slug: slug.to_string(),
        published: true,
        checks,
        limitations,
    })
}

/// Flip the research_only flag in the source.
///
/// The carrier is a Python file, so the flag lives in the META literal.
/// The edit is textual and then **re-verified by the loader** — a broken
/// edit never lands (the caller parses the result before writing).
fn mark_published(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut changed = false;
    for line in source.lines() {
        if !changed {
            let trimmed = line.trim();
            if trimmed.contains("research_only") && trimmed.contains("True") {
                out.push_str(&line.replace("True", "False"));
                out.push('\n');
                changed = true;
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// The cross-host sampling check (§7.2 第五条第 3 项).
pub mod consistency {
    use super::*;
    use crate::services::strategy::factors;

    /// The result of the consistency check.
    #[derive(Debug, Clone)]
    pub struct ConsistencyReport {
        /// Whether the two hosts agree.
        pub ok: bool,
        /// A human-readable summary.
        pub detail: String,
        /// The tolerance that was used.
        pub tolerance: f64,
        /// The caveats that must be shown.
        pub limitations: Vec<String>,
    }

    /// Run the cross-host sampling check.
    ///
    /// The two Polars implementations are independent (Rust 0.49.1 vs
    /// Python 1.x), so a column computed on both sides may differ at the
    /// boundary. The check recomputes the **same operators** on both hosts
    /// over the same inputs and compares them element-wise
    /// (`services::factor::consistency`).
    ///
    /// ★ **本轮的诚实边界**：比对覆盖的是**算子层**。策略依赖的列
    ///   仍然是 Rust 侧算的（策略不得重算因子，§7.2 第五条），所以
    ///   这里**不**比对策略的因子列本身，而是比对「两个宿主对同一份
    ///   算子定义是否给出同样的数」—— 因子列的正确性依赖这一条。
    ///   策略自己写的派生列不在覆盖范围内，这一点写进 `limitations`。
    pub async fn check(
        registry: &Registry,
        slug: &str,
        runtime: &dyn crate::adapters::strategy_runtime::StrategyRuntime,
    ) -> AppResult<ConsistencyReport> {
        // The columns the strategy reads — the file is the source of
        // truth (§7.0), so the columns come from the carrier.
        let Some(registered) = registry.get(slug) else {
            return Ok(ConsistencyReport {
                ok: false,
                detail: "策略不在注册表里".to_string(),
                tolerance: crate::services::factor::consistency::TOLERANCE,
                limitations: Vec::new(),
            });
        };
        let Ok(text) = std::fs::read_to_string(&registered.path) else {
            return Ok(ConsistencyReport {
                ok: false,
                detail: "读不到策略载体文件".to_string(),
                tolerance: crate::services::factor::consistency::TOLERANCE,
                limitations: Vec::new(),
            });
        };
        let declared = loader::analyze(&text, slug, StrategySource::Ai)
            .map(|a| a.strategy.required_features)
            .unwrap_or_default();

        // The known columns are the ones both hosts can compute. A column
        // the Rust side does not know is a different problem (the column
        // gate already refuses it) — it is not a consistency mismatch.
        let known: Vec<String> = declared
            .iter()
            .filter(|c| factors::is_known(c))
            .cloned()
            .collect();
        let unknown: Vec<String> = declared
            .iter()
            .filter(|c| !factors::is_known(c))
            .cloned()
            .collect();

        let mut limitations = Vec::new();
        if !unknown.is_empty() {
            limitations.push(format!(
                "以下列不在引擎的因子注册表里，本轮不做跨宿主比对: {}",
                unknown.join(", ")
            ));
        }

        // --- the actual comparison ----------------------------------------
        //
        // ★ A runtime failure propagates as 502 — "could not check" must
        //   not read as "checked and passed".
        let report = crate::services::factor::consistency::run(runtime).await?;

        limitations.extend(report.limitations.iter().cloned());
        if !known.is_empty() {
            limitations.push(format!(
                "策略依赖的 {} 个列都是引擎因子（因子只在 Rust 侧算，策略不得重算）",
                known.len()
            ));
        }

        Ok(ConsistencyReport {
            ok: report.ok,
            detail: report.detail(),
            tolerance: report.tolerance,
            limitations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The source of a draft strategy.
    ///
    /// The literal is written with a raw string so the file has no
    /// escape sequences to get wrong.
    fn draft_source() -> &'static str {
        r#"
META = {
    "id": "ai_x",
    "research_only": True,
}
"#
    }

    /// The published form of the source above.
    fn published_source() -> &'static str {
        r#"
META = {
    "id": "ai_x",
    "research_only": False,
}
"#
    }

    #[test]
    fn the_research_only_flag_is_flipped() {
        let published = mark_published(draft_source());
        assert!(published.contains("research_only"));
        assert!(published.contains("False"));
        assert!(!published.contains("True"));
        assert!(published_source().contains("False"));
    }

    #[test]
    fn a_source_without_the_flag_is_unchanged() {
        let source = concat!("META = {\n", "    \"id\": \"ai_x\",\n", "}\n",);
        assert_eq!(mark_published(source), source);
    }
}
