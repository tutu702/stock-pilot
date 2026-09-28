//! Shared application state.
//!
//! Cloned cheaply (`Arc` everywhere) and threaded through every handler via
//! `axum::extract::State`.

use std::sync::Arc;

use redis::aio::ConnectionManager;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::config::AppConfig;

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
}

impl AppState {
    pub async fn new(config: AppConfig) -> anyhow::Result<Self> {
        let db = PgPoolOptions::new()
            .max_connections(config.database_max_connections)
            .connect(&config.database_url)
            .await?;

        // Run embedded migrations once at boot in dev. Production runs them
        // explicitly via `make migrate` so the operator controls timing.
        if config.env != "production" {
            sqlx::migrate!("./migrations").run(&db).await?;
        }

        // Redis. ConnectionManager wraps a single multiplexed connection
        // and is `Clone`. Errors here fail fast — the service refuses to
        // boot without its hard dependency on Redis.
        let redis_client = redis::Client::open(config.redis_url.clone())?;
        let redis = ConnectionManager::new(redis_client).await?;

        Ok(Self {
            inner: Arc::new(AppStateInner {
                config,
                db,
                redis: Some(redis),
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
            }),
        }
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
