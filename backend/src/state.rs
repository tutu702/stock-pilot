//! Shared application state.
//!
//! Cloned cheaply (`Arc` everywhere) and threaded through every handler via
//! `axum::extract::State`.

use std::sync::Arc;

use redis::aio::ConnectionManager;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

use crate::adapters::llm::{LlmProvider, OpenAiCompatProvider};
use crate::adapters::tickflow::{MarketSource, TickflowClient};
use crate::config::AppConfig;
use crate::jobs::market_sampler::{AtomicMarketHealth, QuoteCache};
use crate::services::kline::CacheMetrics;
use crate::services::stocks::{load_profiles, StockProfile};

/// Single bootstrap SQL — embedded at compile time so the runtime image
/// does not need to carry a migrations directory. See `backend/init_db.sql`
/// for the full schema (was previously split into 8 sqlx migrations).
const INIT_SQL: &str = include_str!("../init_db.sql");

/// Idempotent ALTERs applied AFTER the schema bootstrap. These cover
/// columns that were appended to `init_db.sql` after the live DB was
/// first initialised. Postgres' `ADD COLUMN IF NOT EXISTS` (>= 9.6)
/// makes every entry a no-op when the column already exists — safe to
/// run on every boot.
///
/// Production envs should bypass this and run `make migrate` instead.
const SCHEMA_PATCHES: &str = r#"
ALTER TABLE settings ADD COLUMN IF NOT EXISTS default_watchlist_group varchar(64);
ALTER TABLE news      ADD COLUMN IF NOT EXISTS url text;
ALTER TABLE notifications ADD COLUMN IF NOT EXISTS link text;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS weight_method varchar(16) NOT NULL DEFAULT 'equal';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS rebalance varchar(16) NOT NULL DEFAULT 'daily';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS benchmark varchar(16) NOT NULL DEFAULT 'SH000300';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS started_at timestamptz;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS finished_at timestamptz;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS error text;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS progress int NOT NULL DEFAULT 0;
ALTER TABLE strategy   ADD COLUMN IF NOT EXISTS tags varchar(32)[] NOT NULL DEFAULT '{}';
ALTER TABLE strategy   ADD COLUMN IF NOT EXISTS star_count int NOT NULL DEFAULT 0;
"#;

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

pub struct AppStateInner {
    pub config: AppConfig,
    pub db: PgPool,
    /// Redis connection manager used by the rate-limit middleware and the
    /// auth refresh-token blacklist (Issue #3). ConnectionManager is
    /// cheap to clone and auto-reconnects on failure.
    ///
    /// `None` in tests (`AppState::dummy`) so the rate-limit middleware
    /// can skip cleanly without needing a live Redis instance.
    pub redis: Option<ConnectionManager>,
    /// Market data provider behind a trait so a fallback adapter can replace
    /// TickFlow without touching call-sites (Issue #6 AC).
    pub market: Arc<dyn MarketSource>,
    /// Authoritative in-memory quote cache populated by the market sampler
    /// job (Issue #6, SPEC §5.7).
    pub quotes: QuoteCache,
    /// Shared health flag toggled by the sampler (Issue #6 AC).
    pub market_health: Arc<AtomicMarketHealth>,
    /// Startup-loaded stock profile cache (Issue #8, SPEC §8.2).
    pub profiles: Arc<dashmap::DashMap<String, StockProfile>>,
    /// Broadcast bus for live market events (Issue #7 WS gateway).
    pub market_bus: crate::routes::ws::MarketBroadcaster,
    /// Per-user active connection registry for the WS gateway (Issue #7).
    pub ws_active: Arc<crate::routes::ws::ActiveConnections>,
    /// K-line cache hit/miss counters (Issue #9, SPEC §8.2 observability).
    pub kline_metrics: Arc<CacheMetrics>,
    /// LLM provider behind a trait (Issue #11 + Issue #12). Selected
    /// from `LLM_PROVIDER` env var at boot.
    pub llm: Arc<dyn LlmProvider>,
    /// Active AI streams keyed by `(user_id, conversation_id)`. The
    /// `/stream/stop` route looks up the entry and fires the
    /// cancellation token; the streaming task reacts by aborting the
    /// upstream HTTP call (Issue #12).
    pub ai_streams: Arc<dashmap::DashMap<(uuid::Uuid, uuid::Uuid), CancellationToken>>,
}

impl AppState {
    pub async fn new(config: AppConfig) -> anyhow::Result<Self> {
        let db = PgPoolOptions::new()
            .max_connections(config.database_max_connections)
            .connect(&config.database_url)
            .await?;

        // Apply the schema bootstrap once at boot in dev. Production applies
        // it explicitly via `make migrate` so the operator controls timing.
        // We skip the second-run case via a cheap `users`-table probe so a
        // populated database doesn't fail on every restart.
        if config.env != "production" && !schema_initialized(&db).await? {
            sqlx::raw_sql(INIT_SQL).execute(&db).await?;
        }

        // Schema patches — idempotent `ADD COLUMN IF NOT EXISTS` for any
        // column added to `init_db.sql` after the live DB was first
        // initialised. Skipped in production where migrations are
        // operator-controlled via `make migrate`.
        if config.env != "production" && schema_initialized(&db).await? {
            for stmt in SCHEMA_PATCHES.split(';') {
                let trimmed = stmt.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Err(e) = sqlx::query(trimmed).execute(&db).await {
                    // Patches must NEVER block boot — log and continue.
                    // Most likely cause for an error is "column already
                    // exists with a different type", which is benign in
                    // dev sandboxes.
                    tracing::warn!(
                        err = %e,
                        stmt = trimmed,
                        "schema patch failed (continuing)"
                    );
                }
            }
        }

        // Redis. ConnectionManager wraps a single multiplexed connection
        // and is `Clone`. Errors here fail fast — the service refuses to
        // boot without its hard dependency on Redis.
        let redis_client = redis::Client::open(config.redis_url.clone())?;
        let redis = ConnectionManager::new(redis_client).await?;

        // Market data source. `TICKFLOW_BASE_URL` unset → use a disabled
        // client (every call → 502). Real deployments set both vars in
        // `.env` (see `backend/.env.example`).
        let market_client = match config.tickflow_base_url.as_deref() {
            Some(url) if !url.is_empty() => {
                TickflowClient::new(url, config.tickflow_api_key.clone())
                    .map_err(|e| anyhow::anyhow!("tickflow client init: {e}"))?
            }
            _ => TickflowClient::disabled(),
        };
        let market: Arc<dyn MarketSource> = Arc::new(market_client);

        // Load `stock_basic` rows once at startup so /stocks/search and the
        // profile lookup in /stocks/:code never hit Postgres. SPEC §8.2.
        let profiles = load_profiles(&db)
            .await
            .map_err(|e| anyhow::anyhow!("load_profiles: {e}"))?;

        Ok(Self {
            inner: Arc::new(AppStateInner {
                config,
                db,
                redis: Some(redis),
                market,
                quotes: crate::jobs::market_sampler::new_quote_cache(),
                market_health: Arc::new(AtomicMarketHealth::new()),
                profiles,
                market_bus: crate::routes::ws::MarketBroadcaster::new(),
                ws_active: Arc::new(crate::routes::ws::ActiveConnections::new()),
                kline_metrics: Arc::new(CacheMetrics::default()),
                llm: crate::adapters::llm::provider_from_env(),
                ai_streams: Arc::new(dashmap::DashMap::new()),
            }),
        })
    }

    /// Stub used by integration tests that don't need a real DB / Redis.
    /// `redis` is `None` so the rate-limit middleware safely short-circuits.
    #[allow(dead_code)]
    pub fn dummy() -> Self {
        Self {
            inner: Arc::new(AppStateInner {
                config: AppConfig::dummy(),
                db: dummy_pool(),
                redis: None,
                market: Arc::new(TickflowClient::disabled()),
                quotes: crate::jobs::market_sampler::new_quote_cache(),
                market_health: Arc::new(AtomicMarketHealth::new()),
                profiles: Arc::new(dashmap::DashMap::new()),
                market_bus: crate::routes::ws::MarketBroadcaster::new(),
                ws_active: Arc::new(crate::routes::ws::ActiveConnections::new()),
                kline_metrics: Arc::new(CacheMetrics::default()),
                llm: Arc::new(OpenAiCompatProvider::new()),
                ai_streams: Arc::new(dashmap::DashMap::new()),
            }),
        }
    }

    /// Test-only — install a mock LLM provider so e2e tests can
    /// drive the streaming endpoint without a real upstream. The
    /// function is `#[allow(dead_code)]` because production builds
    /// never call it; integration tests in `tests/` do.
    #[allow(dead_code)]
    pub fn set_llm_for_testing(&mut self, provider: Arc<dyn LlmProvider>) {
        Arc::get_mut(&mut self.inner)
            .expect("AppState must be the sole owner to swap llm")
            .llm = provider;
    }
}

impl std::ops::Deref for AppState {
    type Target = AppStateInner;
    fn deref(&self) -> &AppStateInner {
        &self.inner
    }
}

impl AppConfig {
    /// Used only by `AppState::dummy` in tests.
    #[allow(dead_code)]
    pub fn dummy() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 0,
            database_url: "postgres://test".into(),
            database_max_connections: 1,
            redis_url: "redis://test".into(),
            jwt_secret: "a".repeat(64),
            jwt_access_ttl: std::time::Duration::from_secs(900),
            jwt_refresh_ttl: std::time::Duration::from_secs(604800),
            encryption_key_hex: "0".repeat(64),
            cors_allowed_origins: vec!["http://localhost:5173".into()],
            tickflow_base_url: None,
            tickflow_api_key: None,
            feature_ai: true,
            feature_backtest: true,
            env: "test".into(),
        }
    }
}

#[allow(dead_code)]
fn dummy_pool() -> PgPool {
    PgPool::connect_lazy("postgres://test@127.0.0.1:0/test").expect("lazy pool")
}

#[allow(dead_code)]
fn dummy_redis() {}

/// Returns true once the public schema has been applied. Used by the dev
/// bootstrap path to avoid re-running `init_db.sql` on every restart.
async fn schema_initialized(pool: &PgPool) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM information_schema.tables
             WHERE table_schema = 'public' AND table_name = 'users'
         )",
    )
    .fetch_one(pool)
    .await
}
