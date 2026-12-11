//! 参数优化结果的**内存存储** —— 方案 §8.10.
//!
//! ★ **只存内存 + TTL 5 分钟 + 导出 CSV**（§8.10 的原话：「结果只存
//!   内存 TTL 5 分钟 + 导出 CSV（对齐 TSP，避免污染 backtest_reports）」）。
//!   一次网格搜索会产出几百行「结果」—— 那些不是「回测结果」，是
//!   **试算结果**；把它们塞进 backtest_reports 就是污染那张表。
//!
//! ★ **进程重启结果就没了** —— 这是**有意的**：TTL 只有 5 分钟，用户要
//!   的是「看一眼 + 导出 CSV」，不是「存档」。真要存档，用户自己导出。
//!
//! ★ **不许降级**：结果过期了就**告诉用户过期了**（404 + 说明），不许
//!   返回一个「空结果」让人以为「优化没跑出东西」。

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::models::backtest::OptimizationPayload;

/// The default TTL of a stored result —— 方案 §8.10 的 5 分钟。
pub const DEFAULT_TTL: Duration = Duration::from_secs(5 * 60);

/// One stored result.
#[derive(Debug, Clone)]
pub struct StoredResult {
    pub payload: OptimizationPayload,
    /// When it expires.
    pub expires_at: DateTime<Utc>,
}

/// The in-memory store of the optimization results.
#[derive(Debug)]
pub struct OptimizeStore {
    inner: RwLock<HashMap<Uuid, StoredResult>>,
    ttl: Duration,
}

impl OptimizeStore {
    /// A store with the default TTL (5 分钟).
    pub fn new() -> Self {
        Self::with_ttl(DEFAULT_TTL)
    }

    /// A store with an explicit TTL —— 测试用。
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            ttl,
        }
    }

    /// The TTL of the store.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Store a result —— 覆盖同 id 的旧结果。
    pub async fn put(&self, task_id: Uuid, payload: OptimizationPayload) -> DateTime<Utc> {
        let expires_at = Utc::now() + chrono::Duration::from_std(self.ttl).unwrap_or_default();
        let mut guard = self.inner.write().await;
        guard.insert(
            task_id,
            StoredResult {
                payload,
                expires_at,
            },
        );
        expires_at
    }

    /// Read a result —— **过期就当没有**（并顺手清掉）。
    pub async fn get(&self, task_id: Uuid) -> Option<StoredResult> {
        let mut guard = self.inner.write().await;
        let now = Utc::now();
        let expired: Vec<Uuid> = guard
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            guard.remove(&id);
        }
        guard.get(&task_id).cloned()
    }

    /// Drop a result.
    pub async fn remove(&self, task_id: Uuid) {
        let mut guard = self.inner.write().await;
        guard.remove(&task_id);
    }

    /// How many results are still alive.
    pub async fn live_count(&self) -> usize {
        let now = Utc::now();
        let guard = self.inner.read().await;
        guard
            .values()
            .filter(|entry| entry.expires_at > now)
            .count()
    }
}

impl Default for OptimizeStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::backtest::{CombinationDto, OptimizeResult, WindowDto};
    use std::collections::BTreeMap;

    fn payload() -> OptimizationPayload {
        OptimizationPayload::Optimize(OptimizeResult {
            task_id: Uuid::nil(),
            objective: "sharpe".into(),
            k_folds: 4,
            windows: vec![WindowDto {
                index: 0,
                start: chrono::NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                end: chrono::NaiveDate::from_ymd_opt(2024, 3, 31).unwrap(),
            }],
            champion: Some(CombinationDto {
                params: BTreeMap::new(),
                signature: String::new(),
                robust_score: 1.0,
                median: 1.0,
                worst: 1.0,
                total_trades: 100,
                insufficient_trades: false,
                window_values: vec![1.0],
                window_returns: vec![0.1],
            }),
            combinations: vec![],
            plateau: "plateau".into(),
            convergence: "unanimous".into(),
            degradation: 0.0,
            total_runs: 1,
            insufficient_trades: 0,
            limitations: vec![],
            expires_at: Utc::now(),
        })
    }

    #[tokio::test]
    async fn a_stored_result_can_be_read_back() {
        let store = OptimizeStore::with_ttl(Duration::from_secs(60));
        let id = Uuid::new_v4();
        store.put(id, payload()).await;
        assert!(store.get(id).await.is_some());
    }

    #[tokio::test]
    async fn an_expired_result_reads_as_missing() {
        // TTL 0 ⇒ 立刻过期 —— 结果**过期就当没有**，不许返回空结果
        // 让人以为「优化没跑出东西」。
        let store = OptimizeStore::with_ttl(Duration::from_secs(0));
        let id = Uuid::new_v4();
        store.put(id, payload()).await;
        assert!(store.get(id).await.is_none());
    }

    #[tokio::test]
    async fn a_result_can_be_dropped() {
        let store = OptimizeStore::with_ttl(Duration::from_secs(60));
        let id = Uuid::new_v4();
        store.put(id, payload()).await;
        store.remove(id).await;
        assert!(store.get(id).await.is_none());
        assert_eq!(store.live_count().await, 0);
    }
}
