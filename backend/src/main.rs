//! Stock Pilot backend entry point.
//!
//! Wires up tracing, config, the Axum router, and starts the server.
//! The library (`lib.rs`) owns the actual `build_router()` / `AppState` so
//! integration tests can boot the app in-process.

use std::net::SocketAddr;

use anyhow::Context;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use stock_pilot::{build_router, jobs::run_market_sampler, state::AppState, AppConfig};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Tracing — JSON in prod, pretty in dev.
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("stock_pilot=info,tower_http=info"));

    if std::env::var("APP_ENV").as_deref() == Ok("production") {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
            .init();
    } else {
        tracing_subscriber::registry()
            .with(env_filter)
            .with(tracing_subscriber::fmt::layer().with_target(true).pretty())
            .init();
    }

    // 2. Config from env + .env (dev only).
    let _ = dotenvy::dotenv();
    let cfg = AppConfig::from_env().context("failed to load config")?;
    tracing::info!(host = %cfg.host, port = cfg.port, "starting Stock Pilot backend");

    // 进程内因子物化缓存的**字节**预算（方案 §6.7 / §9.4 的
    // `FACTOR_CACHE_MB`）—— 必须在任何一次物化之前设好。
    stock_pilot::services::factor::materialize::set_cache_budget(cfg.factor_cache_mb * 1024 * 1024);

    // 3. Shared state.
    let state = AppState::new(cfg.clone()).await?;

    // 4. Spawn the market data sampler (Issue #6, SPEC §5.7). It runs
    //    forever, owns its own task, and never panics upstream. The cache
    //    and health handle live on `AppState` so routes can read them.
    {
        let resolver = state.data_sources.clone();
        let cache = state.quotes.clone();
        let health = state.market_health.clone();
        let redis = state.redis.clone();
        // 实时推送总线 —— 采样器每轮把刷新到的报价推进去,
        // SSE(/intraday/stream)与 WS(/ws/market)都从它取数。
        let bus = state.market_bus.clone();
        // 「有人在看」的票 —— 采样器每轮额外刷新它们(不在 TOP_N 快照里的
        // 那部分), 否则前端个股分析页(已关轮询)的报价会冻住。
        let hot = state.hot_codes.clone();
        tokio::spawn(async move {
            run_market_sampler(resolver, cache, health, redis, bus, hot).await;
        });
    }

    // 5. Keep the local market data fresh. The strategy engine scans the
    //    stored daily bars, so the store has to be filled before the
    //    first selection can run. The job runs in the background — the
    //    server serves requests while it fills.
    {
        let db = state.db.clone();
        let resolver = state.data_sources.clone();
        // 因子列预热（方案 §6.7）—— 默认关。
        let warm = if cfg.factor_warm_enabled {
            Some(stock_pilot::jobs::factor_warm::WarmPlan {
                redis: state.redis.clone(),
                days: cfg.factor_warm_days,
                registry: state.strategies.clone(),
            })
        } else {
            None
        };
        stock_pilot::jobs::daily_sync::spawn(db, resolver, warm);
    }

    // 6. Router.
    let app = build_router(state);

    // 7. Bind + serve. auto-restart on TLS cert rotation is the responsibility
    //    of the upstream reverse proxy (nginx) in production.
    let addr: SocketAddr = format!("{}:{}", cfg.host, cfg.port)
        .parse()
        .context("invalid host:port binding")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind to {addr}"))?;

    tracing::info!(%addr, "listening");
    axum::serve(listener, app.into_make_service())
        .await
        .context("server crashed")?;

    Ok(())
}
