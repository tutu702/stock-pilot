//! Shared application state.
//!
//! Cloned cheaply (`Arc` everywhere) and threaded through every handler via
//! `axum::extract::State`.

use std::sync::Arc;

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
    // Redis pool / clients added by Issue #2.
    #[allow(dead_code)]
    pub redis_pending: (),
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

        Ok(Self {
            inner: Arc::new(AppStateInner {
                config,
                db,
                redis_pending: (),
            }),
        })
    }

    /// Stub used by integration tests that don't need a real DB.
    /// The scaffold doesn't depend on this — Issue #3 will replace it
    /// with a TestServer-backed state that uses `sqlx::test`.
    #[allow(dead_code)]
    pub fn dummy() -> Self {
        Self {
            inner: Arc::new(AppStateInner {
                config: AppConfig::dummy(),
                db: dummy_pool(),
                redis_pending: (),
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
    // sqlx PgPool::connect_lazy never actually opens a TCP connection, so this
    // is safe in unit tests without a running Postgres. The runtime assertion
    // happens only when an endpoint is invoked.
    PgPool::connect_lazy("postgres://test@127.0.0.1:0/test").expect("lazy pool")
}
