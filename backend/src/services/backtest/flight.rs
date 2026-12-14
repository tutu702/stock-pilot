//! 任务编排的**进程内**状态（方案 §8.6）：**取消** + **单飞**。
//!
//! ★ 两样东西都**只在进程内**，因为它们服务的对象就是**本进程跑的
//!   那一次计算**：
//!
//!   - **取消**：`task_id → CancellationToken`。用户点「停止」时路由
//!     把 token 翻掉，worker 在检查点看到它就收工。
//!   - **单飞**：`job_key → 共享槽位`。同一份请求 + 同一份数据 + 同一份
//!     代码 ⇒ **同一次计算**；后来的请求搭车或复用，不重算。
//!
//! ★ **单飞的键必须覆盖「哪份代码」与「哪份数据」**（§8.6 第 2 条）：
//!   策略的 sha256 + 数据代次 + 规范化后的请求。少覆盖一项，就会出现
//!   「代码变了却复用了旧结果」—— 那比不单飞更糟。
//!
//! ★ **搭车者各自写自己的行**（§8.6 第 2 条）：搭车者有自己的
//!   backtest_tasks / backtest_reports 行（user_id 各自），
//!   共享的是**同一次计算**与**同一个 lock_hash**。取消**只影响发起者**。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{watch, RwLock, Semaphore};
use uuid::Uuid;

use crate::services::backtest::types::BacktestReport;

/// 取消信号表 —— `task_id → token`。
#[derive(Default)]
pub struct Cancels {
    inner: RwLock<HashMap<Uuid, tokio_util::sync::CancellationToken>>,
}

impl Cancels {
    /// Register a task and hand back its token.
    pub async fn register(&self, task_id: Uuid) -> tokio_util::sync::CancellationToken {
        let token = tokio_util::sync::CancellationToken::new();
        self.inner.write().await.insert(task_id, token.clone());
        token
    }

    /// Flip the token of one task.
    ///
    /// ★ `false` = 本进程里没有这个任务（跑完了，或它在别的进程上）——
    ///   调用方据此只改数据库状态，不假装中止了谁。
    pub async fn cancel(&self, task_id: Uuid) -> bool {
        let map = self.inner.read().await;
        match map.get(&task_id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Drop the token of a finished task.
    pub async fn release(&self, task_id: Uuid) {
        self.inner.write().await.remove(&task_id);
    }

    /// How many tasks are still running here.
    pub async fn len(&self) -> usize {
        self.inner.read().await.len()
    }

    /// Whether no task is running here.
    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }
}

/// 一次共享计算的**结果**。
#[derive(Clone)]
pub enum Outcome {
    /// 跑完了 —— 报告与证据链（搭车者落的是**同一份**）。
    Done(Box<Done>),
    /// 跑挂了 —— 错误码与错误文本。
    Failed { code: String, message: String },
    /// 发起者被取消了 —— 搭车者**不能**拿到半成品（§8.6 第 2 条）。
    Cancelled,
}

/// 跑完之后**可以落库**的东西。
#[derive(Clone)]
pub struct Done {
    /// The report —— the metrics, the curve, the trades.
    pub report: BacktestReport,
    /// The evidence chain (§8.7).
    pub evidence: Value,
    /// The RunSpec (§8.2).
    pub spec_json: Value,
    /// The fingerprint (§8.2).
    pub lock_hash: String,
    /// The strategy's display name —— the notification needs it.
    pub strategy_name: String,
}

/// 槽位的当前状态 —— 进度 + 结果。
#[derive(Clone, Default)]
pub struct SlotState {
    /// The progress of the shared run (the frontend polls it).
    pub progress: u8,
    /// The outcome —— `None` while the run is still going.
    pub outcome: Option<Outcome>,
}

/// 一个**进行中**的共享计算。
///
/// ★ 槽位自带 key —— worker 结束时要把结果**按 key** 发布出去。
#[derive(Clone)]
pub struct Slot {
    key: String,
    tx: watch::Sender<SlotState>,
}

impl Slot {
    /// The key of this slot.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Publish the progress.
    pub fn progress(&self, progress: u8) {
        self.tx.send_modify(|state| {
            // 只许前进 —— 进度条不许往回走（那会让前端画出一条折返的线）。
            if progress > state.progress {
                state.progress = progress;
            }
        });
    }

    /// Publish the outcome (the last word).
    pub fn finish(&self, outcome: Outcome) {
        self.tx.send_modify(|state| {
            state.progress = 100;
            state.outcome = Some(outcome);
        });
    }
}

/// 拿到这个 key 的**归属**是什么。
pub enum Join {
    /// 自己跑（拿到了这个 key 的所有权）。
    Owner(Slot),
    /// 搭车 —— 订阅别人的计算。
    Rider(watch::Receiver<SlotState>),
    /// 复用**已完成**的结果（TTL 内）。
    Cached(Outcome),
}

/// 单飞注册表。
pub struct Flight {
    inner: RwLock<FlightInner>,
}

#[derive(Default)]
struct FlightInner {
    /// The running computations, by key.
    active: HashMap<String, Slot>,
    /// The finished ones, by key — with the moment they finished.
    finished: HashMap<String, (Outcome, Instant)>,
}

/// How long a finished result is reusable (§8.6 第 2 条).
pub const FINISHED_TTL: Duration = Duration::from_secs(300);

/// How many computations may run at once (§8.6 第 2 条).
pub const MAX_ACTIVE: usize = 8;

/// How many finished results are kept (§8.6 第 2 条).
pub const MAX_FINISHED: usize = 16;

/// How many backtests may **really** run at once (§8.6 第 3 条).
///
/// ★ 「任务表容量」与「真并发」是**两件事**（§8.6 第 2 条的原文）：
///   `MAX_ACTIVE = 8` 是单飞注册表能占住的 key 数（**含排队**），
///   这里的 permits 才是**真并发**（§8.6 第 3 条：现有并发 2 保留）。
///
/// ★ 没拿到号的任务**留在 `queued`** —— 前端看到的是「排队中」，
///   不是「在跑」（进度条不许假装在跑）。
pub const MAX_CONCURRENCY: usize = 2;

impl Default for Flight {
    fn default() -> Self {
        Self {
            inner: RwLock::new(FlightInner::default()),
        }
    }
}

impl Flight {
    /// Claim a key — or find the computation that already owns it.
    ///
    /// ★ 三种结果，**顺序不能换**：
    ///   1. TTL 内的**已完成**结果 ⇒ 直接复用（不重算）；
    ///   2. **进行中**的同名计算 ⇒ 搭车；
    ///   3. 都没有 ⇒ 自己跑（并占住这个 key）。
    pub async fn join(&self, key: &str) -> Result<Join, JoinError> {
        let mut inner = self.inner.write().await;

        // ① 已完成 —— 先清掉过期的，再看有没有可复用的。
        let now = Instant::now();
        inner
            .finished
            .retain(|_, (_, at)| now.duration_since(*at) < FINISHED_TTL);
        if let Some((outcome, _)) = inner.finished.get(key) {
            return Ok(Join::Cached(outcome.clone()));
        }

        // ② 进行中 —— 搭车。
        if let Some(slot) = inner.active.get(key) {
            return Ok(Join::Rider(slot.tx.subscribe()));
        }

        // ③ 自己跑。
        if inner.active.len() >= MAX_ACTIVE {
            return Err(JoinError::TooManyActive);
        }
        let (tx, _rx) = watch::channel(SlotState::default());
        let slot = Slot {
            key: key.to_string(),
            tx,
        };
        inner.active.insert(key.to_string(), slot.clone());
        Ok(Join::Owner(slot))
    }

    /// Publish the outcome of a computation and keep it for the TTL.
    ///
    /// ★ 发布的顺序：**先**放进 finished（后来的请求立刻能复用），
    ///   **再**通知槽位（搭车者醒过来）。反过来的话，搭车者醒过来时
    ///   结果还没进表，可能白跑一遍。
    pub async fn finish(&self, slot: &Slot, outcome: Outcome) {
        {
            let mut inner = self.inner.write().await;
            inner.active.remove(slot.key());
            inner
                .finished
                .insert(slot.key().to_string(), (outcome.clone(), Instant::now()));
            // 超过上限就丢最老的一条 —— 内存闸，不是功能闸。
            while inner.finished.len() > MAX_FINISHED {
                let oldest = inner
                    .finished
                    .iter()
                    .min_by_key(|(_, (_, at))| *at)
                    .map(|(key, _)| key.clone());
                match oldest {
                    Some(key) => {
                        inner.finished.remove(&key);
                    }
                    None => break,
                }
            }
        }
        slot.finish(outcome);
    }

    /// Drop a computation without publishing a result (the owner died).
    pub async fn abandon(&self, slot: &Slot) {
        let mut inner = self.inner.write().await;
        inner.active.remove(slot.key());
    }

    /// How many computations are running.
    pub async fn active_len(&self) -> usize {
        self.inner.read().await.active.len()
    }
}

/// 任务编排的进程内状态（取消 + 单飞 + 并发闸）。
///
/// ★ 挂在 `AppState` 上 —— 单体服务，进程内共享就够了（§7.5 的同款
///   纪律：**不引入分布式锁**）。
#[derive(Clone)]
pub struct Orchestration {
    /// The single-flight registry.
    pub flight: Arc<Flight>,
    /// The cancel registry.
    pub cancels: Arc<Cancels>,
    /// The **concurrency gate** —— 同时只跑 `MAX_CONCURRENCY` 次回测
    /// （方案 §8.6 第 3 条的「全局 Semaphore」）。
    pub slots: Arc<Semaphore>,
}

impl Default for Orchestration {
    fn default() -> Self {
        Self {
            flight: Arc::new(Flight::default()),
            cancels: Arc::new(Cancels::default()),
            slots: Arc::new(Semaphore::new(MAX_CONCURRENCY)),
        }
    }
}

/// Why a key could not be claimed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinError {
    /// Too many computations are running (§8.6 第 2 条的 _MAX_ACTIVE).
    TooManyActive,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn pool() -> Flight {
        Flight::default()
    }

    /// 一份最小的请求 —— 键的测试只关心「改了什么」。
    fn request() -> crate::models::backtest::CreateBacktestRequest {
        crate::models::backtest::CreateBacktestRequest {
            strategy_id: None,
            strategy_ref: None,
            params: serde_json::json!({}),
            universe: Vec::new(),
            start_date: chrono::NaiveDate::from_ymd_opt(2024, 1, 1).expect("date"),
            end_date: chrono::NaiveDate::from_ymd_opt(2024, 6, 1).expect("date"),
            initial_cash: "100000.0000".into(),
            benchmark: "SH000300".into(),
            cost: crate::models::backtest::BacktestCost::default(),
            rebalance: "daily".into(),
            weight_method: "equal".into(),
            max_position_pct: "0.1000".into(),
            stop_loss_pct: "0.0800".into(),
            take_profit_pct: "0.3000".into(),
            trailing_stop_pct: "0".into(),
            max_hold_days: 0,
            max_holdings: 20,
            price_basis: "qfq".into(),
            price_anchor_date: None,
            force: false,
        }
    }

    /// ★ 单飞的键必须覆盖「哪份代码」与「哪份数据」（方案 §8.6 第 2 条）。
    ///
    /// 少覆盖一项，就会出现「代码变了却复用了旧结果」—— 那比不单飞更糟。
    #[test]
    fn the_key_covers_the_code_and_the_data() {
        let revisions = BTreeMap::from([("daily_bars".to_string(), 7)]);
        let other_revisions = BTreeMap::from([("daily_bars".to_string(), 8)]);

        let base = crate::services::backtest::task::job_key(
            &request(),
            &["600000".to_string()],
            Some("sha-a"),
            &revisions,
        );

        // 同样的输入 ⇒ 同样的键。
        assert_eq!(
            base,
            crate::services::backtest::task::job_key(
                &request(),
                &["600000".to_string()],
                Some("sha-a"),
                &revisions,
            )
        );

        // 代码变了 ⇒ 键变了。
        assert_ne!(
            base,
            crate::services::backtest::task::job_key(
                &request(),
                &["600000".to_string()],
                Some("sha-b"),
                &revisions,
            )
        );

        // 数据换代了 ⇒ 键变了。
        assert_ne!(
            base,
            crate::services::backtest::task::job_key(
                &request(),
                &["600000".to_string()],
                Some("sha-a"),
                &other_revisions,
            )
        );

        // 票池不同 ⇒ 键变了（请求里票池为空 = 用户的自选股）。
        assert_ne!(
            base,
            crate::services::backtest::task::job_key(
                &request(),
                &["600001".to_string()],
                Some("sha-a"),
                &revisions,
            )
        );
    }

    /// ★ 三种归属：自己跑 / 搭车 / 复用（方案 §8.6 第 2 条）。
    #[tokio::test]
    async fn the_same_key_rides_along_and_then_reuses() {
        let flight = pool();

        // ① 第一次 ⇒ 自己跑。
        let owner = match flight.join("k1").await.expect("join") {
            Join::Owner(slot) => slot,
            _ => panic!("the first join must own the key"),
        };

        // ② 第二次（还在跑）⇒ 搭车。
        let rider = match flight.join("k1").await.expect("join") {
            Join::Rider(rx) => rx,
            _ => panic!("a second join must ride along"),
        };

        // ③ 跑完了 ⇒ 复用。
        owner.finish(Outcome::Cancelled);
        flight.finish(&owner, Outcome::Cancelled).await;
        match flight.join("k1").await.expect("join") {
            Join::Cached(Outcome::Cancelled) => {}
            _ => panic!("a finished key must be reusable"),
        }

        // 骑车的那个收到了结果。
        let state = rider.borrow().clone();
        assert!(matches!(state.outcome, Some(Outcome::Cancelled)));
    }

    /// 并发闸：超过 MAX_ACTIVE 就**拒绝**，不排队（§8.6 第 2 条的 _MAX_ACTIVE）。
    #[tokio::test]
    async fn too_many_concurrent_runs_are_refused() {
        let flight = pool();
        for i in 0..MAX_ACTIVE {
            flight
                .join(&format!("k{i}"))
                .await
                .unwrap_or_else(|_| panic!("join {i} must succeed"));
        }
        assert!(matches!(
            flight.join("one-too-many").await,
            Err(JoinError::TooManyActive)
        ));
    }

    /// 取消信号：翻了就翻了。
    #[tokio::test]
    async fn the_cancel_token_flips() {
        let cancels = Cancels::default();
        let token = cancels.register(Uuid::new_v4()).await;
        assert!(!token.is_cancelled());
        let task_id = *cancels.inner.read().await.keys().next().expect("one task");
        assert!(cancels.cancel(task_id).await);
        assert!(token.is_cancelled());
        // 取消一个不存在的任务 ⇒ false（不假装中止了谁）。
        assert!(!cancels.cancel(Uuid::new_v4()).await);
    }

    /// ★ 并发闸（方案 §8.6 第 3 条）：**同时只跑 N 次**。
    ///
    /// 拿不到号的任务**排队**，不是被拒 —— 被拒会浪费一次已经排好的
    /// 请求（策略已经解析了、票池已经算好了）。
    #[tokio::test]
    async fn the_concurrency_gate_hands_out_a_finite_number_of_slots() {
        let slots = Arc::new(Semaphore::new(MAX_CONCURRENCY));
        let first = slots.clone().acquire_owned().await.expect("slot");
        let second = slots.clone().acquire_owned().await.expect("slot");
        // 第三个**拿不到** —— 但它可以排队（等一个释放）。
        let waiting = tokio::time::timeout(
            std::time::Duration::from_millis(50),
            slots.clone().acquire_owned(),
        )
        .await;
        assert!(waiting.is_err(), "the third run must wait for a slot");

        // 放掉一个 ⇒ 排队的那个立刻拿到号。
        drop(first);
        let third = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            slots.clone().acquire_owned(),
        )
        .await
        .expect("the queued run must get the freed slot")
        .expect("slot");
        drop(second);
        drop(third);
    }
}
