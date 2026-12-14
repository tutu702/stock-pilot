//! 因子列**预热**（方案 §6.7 末段）。
//!
//! 在日更管道（`jobs/daily_sync.rs` → `jobs/daily_metrics.rs`）之后，把
//! **策略引用到的因子**对默认面板（最近 N 个交易日 × 全市场）预计算一遍，
//! 写进 Redis —— 用户第一次点「检验」时就不用等物化。
//!
//! ★ **默认关闭**（`FACTOR_WARM_ENABLED=false`）：预热是**加速器**，不是
//!   功能 —— 关掉不影响任何正确性，只是第一次检验慢一点。
//! ★ **TTL 到次日凌晨**（不是 24h）：日更在凌晨跑完，热缓存就该在凌晨
//!   过期。别依赖「数据代次变了所以不会命中」这一层保险 —— TTL 语义要
//!   **写死**（§18.14 的同款纪律）。
//! ★ **fail-open**：Redis 不可用 ⇒ 这一轮什么都不写，作业**不算失败**
//!   （缓存不是功能）。

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use redis::aio::ConnectionManager;
use sqlx::PgPool;
use tokio::sync::RwLock;

use crate::error::AppResult;
use crate::services::factor::materialize;
use crate::services::factor::panel::Panel;
use crate::services::strategy::registry::Registry;

/// 预热作业的输入（由 `main.rs` 组装）。
#[derive(Clone)]
pub struct WarmPlan {
    /// Redis 连接（`None` = 这一轮什么都不写）。
    pub redis: Option<ConnectionManager>,
    /// 面板的交易日数（默认 180，与批量检验的默认区间一致）。
    pub days: usize,
    /// 策略注册表（运行时可热更新 —— 策略改了，引用到的因子也变了）。
    pub registry: Arc<RwLock<Registry>>,
}

/// 一轮预热的产出。
#[derive(Debug, Clone, Copy, Default)]
pub struct WarmSummary {
    /// 预热了多少个因子。
    pub factors: usize,
    /// 写进 Redis 的列数（含依赖列）。
    pub columns: usize,
    /// 面板行数。
    pub rows: usize,
}

/// 热缓存的失效时刻：**次日凌晨 04:00（CST）**。
///
/// ★ 04:00 CST = 20:00 UTC（**前一日**）—— 写死这个换算，别用「本地
///   时区的凌晨 4 点」（服务器时区不一定是 CST）。
pub fn ttl_until_next_dawn(now: DateTime<Utc>) -> u64 {
    let today = Utc
        .with_ymd_and_hms(now.year(), now.month(), now.day(), 20, 0, 0)
        .single()
        .unwrap_or(now);
    let next = if today > now {
        today
    } else {
        today + Duration::days(1)
    };
    // 最少一分钟 —— TTL=0 会让 Redis 立刻删掉这条键。
    (next - now).num_seconds().max(60) as u64
}

/// 跑一轮预热。
pub async fn run_once(db: &PgPool, plan: &WarmPlan) -> AppResult<WarmSummary> {
    let Some(redis) = plan.redis.clone() else {
        return Ok(WarmSummary::default());
    };

    // 1. 收集**策略引用到的因子**。
    let factor_ids = collect_factor_ids(db, plan).await;
    if factor_ids.is_empty() {
        return Ok(WarmSummary::default());
    }

    // 2. 面板：最近 `days` 个交易日 × 全市场。
    let dates = recent_trading_dates(db, plan.days).await?;
    let Some(end) = dates.first().copied() else {
        return Ok(WarmSummary::default());
    };
    let Some(start) = dates.last().copied() else {
        return Ok(WarmSummary::default());
    };
    let panel = Panel::load(db, None, Some(start), Some(end)).await?;

    // 3. 一次物化（求值计划会把依赖因子一起算出来）。
    let ids: Vec<String> = factor_ids.into_iter().collect();
    let out = match materialize::materialize(&panel, &ids) {
        Ok(out) => out,
        Err(err) => {
            // 预热失败**不算作业失败** —— 用户第一次检验时现算即可。
            tracing::warn!(err = %err, "factor warm: materialization failed, skipping");
            return Ok(WarmSummary::default());
        }
    };

    // 4. 写 Redis（TTL 到次日凌晨）。
    let ttl = ttl_until_next_dawn(Utc::now());
    let mut columns = 0usize;
    for name in out.df.get_columns().iter().map(|c| c.name().to_string()) {
        let Some(spec) = materialize::builtin_column_spec(&name) else {
            continue;
        };
        let Some(key) = materialize::column_cache_key(&panel, &spec) else {
            continue;
        };
        let Some(values) = crate::services::factor::cache::column_values(&out.df, &name) else {
            continue;
        };
        let bytes = crate::services::factor::cache::encode_column(&values);
        if crate::services::factor::cache::put_column_with_ttl(Some(&redis), &key, &bytes, ttl)
            .await
        {
            columns += 1;
        }
    }

    Ok(WarmSummary {
        factors: ids.len(),
        columns,
        rows: panel.height(),
    })
}

/// 收集**所有策略引用到的因子 id**。
///
/// ★ 两个来源都要收：
///
/// - **文件策略**（`.py`，注册表里）—— 全局可见；
/// - **数据库策略**（`strategy` 表）—— 私有 + 公开都算（用户随时会跑）。
///
/// ★ 只收**注册表里解析得出**的因子 id —— 解析不出来的（拼错的 id）
///   交给真正的检验去报错，**预热不替它猜**。
async fn collect_factor_ids(db: &PgPool, plan: &WarmPlan) -> BTreeSet<String> {
    let mut out = BTreeSet::new();

    // 文件策略。
    {
        let registry = plan.registry.read().await;
        for strategy in registry.strategies.values() {
            for (id, _) in strategy.def.referenced_factors() {
                out.insert(id);
            }
        }
    }

    // 数据库策略。
    let rows: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT definition FROM strategy ORDER BY updated_at DESC LIMIT 500")
            .fetch_all(db)
            .await
            .unwrap_or_default();
    for value in rows {
        let Ok(def) = crate::services::strategy::registry::parse_document(&value) else {
            continue;
        };
        for (id, _) in def.referenced_factors() {
            out.insert(id);
        }
    }

    // 只留下**解析得出**的（内置目录 + 用户因子由检验层再判一次）。
    out.into_iter()
        .filter(|id| crate::services::factor::registry::resolve(id).is_some())
        .collect()
}

/// 最近 N 个交易日（降序）。
async fn recent_trading_dates(db: &PgPool, days: usize) -> AppResult<Vec<chrono::NaiveDate>> {
    let rows: Vec<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT DISTINCT trade_date FROM daily_bars ORDER BY trade_date DESC LIMIT $1",
    )
    .bind(days as i64)
    .fetch_all(db)
    .await
    .map_err(|e| crate::error::AppError::Internal(format!("recent trade dates: {e}")))?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ★ TTL 必须落在「次日凌晨 04:00 CST 之前」—— 写死，别依赖服务器时区。
    #[test]
    fn the_ttl_ends_at_the_next_dawn_cst() {
        // 2024-01-02 00:00 UTC = 2024-01-02 08:00 CST。
        // 下一个 04:00 CST 是 2024-01-03 04:00 CST = 2024-01-02 20:00 UTC。
        let now = Utc.with_ymd_and_hms(2024, 1, 2, 0, 0, 0).unwrap();
        let ttl = ttl_until_next_dawn(now);
        assert_eq!(ttl, 20 * 3600);

        // 2024-01-02 23:00 UTC = 2024-01-03 07:00 CST ⇒ 下一次是 24h 后。
        let late = Utc.with_ymd_and_hms(2024, 1, 2, 23, 0, 0).unwrap();
        assert_eq!(ttl_until_next_dawn(late), 21 * 3600);

        // TTL 不得为 0（Redis 会立刻删掉这条键）。
        let exact = Utc.with_ymd_and_hms(2024, 1, 2, 20, 0, 0).unwrap();
        assert!(ttl_until_next_dawn(exact) >= 60);
    }
}
