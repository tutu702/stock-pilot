//! 看板的**历史交易日**视图 —— 集成测试(需要活的 Postgres)。
//!
//! 运行:
//! DATABASE_URL=postgres://user:pass@localhost/stockpilot
//! REDIS_URL=redis://localhost:6379
//! cargo test --test market_history_e2e -- --ignored --nocapture
//!
//! 覆盖:
//!   - 本地宽表里有数据的那些天 ⇒ 涨跌家数 / 成交额 / 榜单都算得出来;
//!   - 非交易日(周末)⇒ 落到**之前**最近的交易日;
//!   - 本地没有的日期 ⇒ **去数据源补齐**(不是一句「没有数据」);
//!   - 交易日历就是宽表里那些天, 新 → 旧。

use chrono::{Datelike, NaiveDate};
use sqlx::postgres::PgPoolOptions;

use stock_pilot::error::AppError;
use stock_pilot::services::market_history;

async fn pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set for this test");
    PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .expect("connect to the test database")
}

/// 活的应用状态 —— 补齐要连上游, 光有连接池不够。
async fn state() -> stock_pilot::AppState {
    let config = stock_pilot::AppConfig::from_env().expect("config from env");
    stock_pilot::AppState::new(config)
        .await
        .expect("build the app state")
}

/// 本地宽表里**最新**的那一天 —— 测试的数据前提。
async fn latest_day(db: &sqlx::PgPool) -> Option<NaiveDate> {
    sqlx::query_scalar("SELECT MAX(trade_date) FROM daily_metrics")
        .fetch_one(db)
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily metrics table filled"]
async fn the_stats_of_a_stored_day_are_computed_from_the_wide_table() {
    let db = pool().await;
    let Some(day) = latest_day(&db).await else {
        eprintln!("the daily metrics table is empty — nothing to assert");
        return;
    };

    let stats = market_history::stats(&db, day)
        .await
        .expect("stats for a stored day");
    // 涨跌平加起来就是那天交易的家数 —— 不能为 0。
    let traded = stats.advance + stats.decline + stats.flat;
    assert!(traded > 0, "the stored day has no traded rows");
    assert!(
        stats.total_amount > 0.0,
        "the stored day has no traded value"
    );
    // 均额 = 总成交额 / 家数。
    let expected = stats.total_amount / traded as f64;
    assert!((stats.avg_amount - expected).abs() < 1.0);
    // 时间戳是那天的收盘时刻(CST 15:00)。
    assert_eq!(stats.timestamp.date_naive(), day);
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily metrics table filled"]
async fn the_ranking_of_a_stored_day_is_sorted() {
    let db = pool().await;
    let Some(day) = latest_day(&db).await else {
        eprintln!("the daily metrics table is empty — nothing to assert");
        return;
    };

    let board = market_history::ranking(&db, day, "gainers", 10)
        .await
        .expect("gainers for a stored day");
    assert!(!board.items.is_empty(), "the gainers board is empty");
    // 名次从 1 开始, 且按涨跌幅递减。
    for (i, item) in board.items.iter().enumerate() {
        assert_eq!(item.rank, (i + 1) as u32);
        if i > 0 {
            assert!(
                item.change_pct <= board.items[i - 1].change_pct,
                "the gainers board is not sorted"
            );
        }
    }
    assert_eq!(board.nd_window, stock_pilot::models::market::ND_WINDOW);
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily metrics table filled"]
async fn a_non_trading_day_falls_back_to_the_previous_one() {
    let state = state().await;
    let db = &state.db;
    let Some(day) = latest_day(db).await else {
        eprintln!("the daily metrics table is empty — nothing to assert");
        return;
    };

    // 往后找一天**非交易日**(周末)⇒ 落回那一天之前最近的交易日。
    let mut probe = day + chrono::Duration::days(1);
    while probe.weekday() == chrono::Weekday::Sat || probe.weekday() == chrono::Weekday::Sun {
        probe += chrono::Duration::days(1);
    }
    let weekend = probe - chrono::Duration::days(1);
    let resolved = market_history::resolve_day(&state, weekend)
        .await
        .expect("a weekend resolves to the previous trading day");
    assert!(
        resolved <= weekend,
        "the resolved day must not be after the requested one"
    );
    assert!(
        resolved.weekday() != chrono::Weekday::Sat && resolved.weekday() != chrono::Weekday::Sun,
        "the resolved day must be a trading day"
    );
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily metrics table filled"]
async fn a_day_far_outside_the_window_is_refused_with_a_reason() {
    let state = state().await;
    // 2000 年 —— 远在本地窗口之外, 也不做按天补齐(太重了)。
    let err = market_history::resolve_day(&state, NaiveDate::from_ymd_opt(2000, 1, 4).unwrap())
        .await
        .expect_err("a day outside the window must be refused");
    match err {
        AppError::DataInsufficient(msg) => {
            // 消息里要说清楚**为什么没有** —— 用户据此知道该选哪天。
            assert!(
                msg.contains("本地没有") || msg.contains("补齐"),
                "unhelpful message: {msg}"
            );
        }
        other => panic!("expected data.insufficient, got {other:?}"),
    }
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily bars table filled"]
async fn a_day_that_has_bars_but_no_metrics_is_recomputed_locally() {
    let state = state().await;

    // 日线覆盖得比指标宽表早(指标是**派生**的) —— 找一天「有日线、
    // 没指标」的日子: 它不该去问上游, 本地重算就行。
    let candidate = sqlx::query_scalar::<_, Option<chrono::NaiveDate>>(
        "SELECT MIN(b.trade_date) FROM daily_bars b
         WHERE NOT EXISTS (SELECT 1 FROM daily_metrics m WHERE m.trade_date = b.trade_date)",
    )
    .fetch_one(&state.db)
    .await
    .expect("query the days without metrics");

    let Some(candidate) = candidate else {
        eprintln!("every stored day already has metrics — nothing to assert");
        return;
    };

    let resolved = market_history::resolve_day(&state, candidate)
        .await
        .expect("a day with bars resolves to itself");
    assert_eq!(
        resolved, candidate,
        "the day must not be swapped for another one"
    );

    // 重算之后, 那天**能出数**。
    let stats = market_history::stats(&state.db, candidate)
        .await
        .expect("stats for the recomputed day");
    assert!(
        stats.advance + stats.decline + stats.flat > 0,
        "the recomputed day has no traded rows"
    );
}

#[tokio::test]
#[ignore = "needs a live Postgres + Redis + an upstream with daily bars"]
async fn a_day_the_local_store_does_not_have_is_backfilled_from_the_upstream() {
    let state = state().await;
    let today = chrono::Utc::now()
        .with_timezone(&stock_pilot::models::market::CST)
        .date_naive();

    // 挑一个**过去**的工作日(一个月前, 别碰最近几天) —— 把它从本地
    // 删掉, 模拟「日更还没跑到那天」。补齐会把它**装回来**。
    //
    // ★ 这个用例会改本地库 —— 但改的是**派生**数据, 而且补齐自己会
    //   把它恢复(跑完与跑之前一样)。
    let mut target = today - chrono::Duration::days(30);
    while target.weekday() == chrono::Weekday::Sat || target.weekday() == chrono::Weekday::Sun {
        target -= chrono::Duration::days(1);
    }
    sqlx::query("DELETE FROM daily_metrics WHERE trade_date = $1")
        .bind(target)
        .execute(&state.db)
        .await
        .expect("drop the metrics of the day");
    sqlx::query("DELETE FROM daily_bars WHERE trade_date = $1")
        .bind(target)
        .execute(&state.db)
        .await
        .expect("drop the bars of the day");

    // 第一次调用: 要么当场补齐(上游快), 要么回「正在同步」。
    match market_history::resolve_day(&state, target).await {
        Ok(resolved) => assert_eq!(resolved, target, "a trading day must resolve to itself"),
        Err(AppError::DataSyncing(_)) => {}
        Err(other) => panic!("expected the day itself or data.syncing, got {other:?}"),
    }

    // 补齐要一分多钟(上游限流) —— 轮询到它落库为止。
    let mut ready = false;
    for _ in 0..150 {
        match stock_pilot::services::market_backfill::status_of(&state, target)
            .await
            .expect("the backfill status")
        {
            stock_pilot::services::market_backfill::Backfill::Ready { .. } => {
                ready = true;
                break;
            }
            stock_pilot::services::market_backfill::Backfill::Failed(msg) => {
                panic!("the backfill failed: {msg}");
            }
            _ => tokio::time::sleep(std::time::Duration::from_secs(2)).await,
        }
    }
    assert!(ready, "the day was not backfilled in time");

    // 补齐之后, 那天**能出数** —— 涨跌家数不是 0。
    let stats = market_history::stats(&state.db, target)
        .await
        .expect("stats for the backfilled day");
    let traded = stats.advance + stats.decline + stats.flat;
    assert!(traded > 0, "the backfilled day has no traded rows");
    assert!(
        stats.total_amount > 0.0,
        "the backfilled day has no traded value"
    );
}

#[tokio::test]
#[ignore = "needs a live Postgres with the daily metrics table filled"]
async fn the_trading_day_list_is_the_calendar_of_the_wide_table() {
    let db = pool().await;
    let days = market_history::trading_days(&db, 10)
        .await
        .expect("trading days");
    if days.days.is_empty() {
        eprintln!("the daily metrics table is empty — nothing to assert");
        return;
    }
    // 新 → 旧。
    for pair in days.days.windows(2) {
        assert!(
            pair[0] > pair[1],
            "the trading days are not sorted newest-first"
        );
    }
    assert_eq!(days.latest, days.days.first().copied());
    assert!(days.earliest.is_some());
}

#[tokio::test]
#[ignore = "needs a live Postgres + Redis"]
async fn the_trading_days_endpoint_reports_the_cst_today() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let config = stock_pilot::AppConfig::from_env().expect("config from env");
    let secret = config.jwt_secret.clone();
    let state = stock_pilot::AppState::new(config)
        .await
        .expect("build the app state");
    let app = stock_pilot::build_router(state);
    let token = stock_pilot::parse_token(
        &secret,
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(600),
        "access",
    )
    .expect("mint a token");

    let req = Request::builder()
        .method("GET")
        .uri("/api/v1/market/trading-days?limit=5")
        .header("Authorization", format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.expect("call the endpoint");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();

    // ★ 「今天」按**服务端**的 CST 给 —— 前端拿浏览器本地时区算今天的话,
    //   页头与日期选择器会显示不同的日期。
    let cst_today = chrono::Utc::now()
        .with_timezone(&stock_pilot::models::market::CST)
        .date_naive()
        .to_string();
    assert_eq!(body["today"].as_str(), Some(cst_today.as_str()));
    assert!(body["items"].as_array().is_some());
    assert!(body["earliest"].is_string());
}
/// 造一个带 JWT 的请求 —— 看板的接口都在 protected 作用域里。
fn authed(uri: &str) -> axum::http::Request<axum::body::Body> {
    let config = stock_pilot::AppConfig::from_env().expect("config from env");
    let secret = config.jwt_secret.clone();
    let token = stock_pilot::parse_token(
        &secret,
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(600),
        "access",
    )
    .expect("mint a token");
    axum::http::Request::builder()
        .method("GET")
        .uri(uri)
        .header("Authorization", format!("Bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap()
}

#[tokio::test]
#[ignore = "needs a live Postgres + Redis"]
async fn the_sync_status_endpoint_answers_ready_closed_and_refuses_the_future() {
    use axum::http::Request;
    use tower::ServiceExt;

    let state = state().await;
    let app = stock_pilot::build_router(state.clone());

    // 1. 本地有的那天 ⇒ ready。
    let Some(day) = latest_day(&state.db).await else {
        eprintln!("the daily metrics table is empty — nothing to assert");
        return;
    };
    let resp = app
        .clone()
        .oneshot(authed(&format!("/api/v1/market/history/sync?date={day}")))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["status"].as_str(), Some("ready"));
    assert_eq!(body["date"].as_str(), Some(day.to_string().as_str()));

    // 2. **过去的**周末 ⇒ closed(休市), 不该去打上游。
    //    (周末要在今天之前 —— 未来的日期是 400, 不是 closed。)
    let cst_today = chrono::Utc::now()
        .with_timezone(&stock_pilot::models::market::CST)
        .date_naive();
    let mut weekend = cst_today - chrono::Duration::days(1);
    while weekend.weekday() != chrono::Weekday::Sat {
        weekend -= chrono::Duration::days(1);
    }
    let resp = app
        .clone()
        .oneshot(authed(&format!(
            "/api/v1/market/history/sync?date={weekend}"
        )))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["status"].as_str(), Some("closed"));

    // 3. 未来日期 ⇒ 400 validation.date_range(不是「同步中」)。
    let future = chrono::Utc::now()
        .with_timezone(&stock_pilot::models::market::CST)
        .date_naive()
        + chrono::Duration::days(1);
    let resp = app
        .clone()
        .oneshot(authed(&format!(
            "/api/v1/market/history/sync?date={future}"
        )))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 400);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["code"].as_str(), Some("validation.date_range"));

    // 4. 格式不对 ⇒ 400, 不许悄悄变成「今天」。
    let resp = app
        .clone()
        .oneshot(authed("/api/v1/market/history/sync?date=12%2F09%2F2026"))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 400);

    let _ = Request::builder();
}

#[tokio::test]
#[ignore = "needs a live Postgres + Redis"]
async fn a_day_that_can_never_be_served_is_refused_with_the_coverage() {
    use tower::ServiceExt;

    let state = state().await;
    let app = stock_pilot::build_router(state);

    // 2000 年 —— 远在窗口之外, 也不做按天补齐。
    let resp = app
        .clone()
        .oneshot(authed("/api/v1/market/stats?date=2000-01-04"))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 409);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["code"].as_str(), Some("data.insufficient"));
}
#[tokio::test]
#[ignore = "needs a live Postgres + Redis + an upstream with daily bars"]
async fn a_day_the_store_lacks_answers_syncing_while_the_backfill_runs() {
    use tower::ServiceExt;

    let state = state().await;
    let today = chrono::Utc::now()
        .with_timezone(&stock_pilot::models::market::CST)
        .date_naive();
    let app = stock_pilot::build_router(state.clone());

    // 挑一个**过去**的工作日(一个月前), 把它从本地删掉 —— 模拟
    // 「日更还没跑到那天」。补齐会把它装回来。
    let mut target = today - chrono::Duration::days(30);
    while target.weekday() == chrono::Weekday::Sat || target.weekday() == chrono::Weekday::Sun {
        target -= chrono::Duration::days(1);
    }
    sqlx::query("DELETE FROM daily_metrics WHERE trade_date = $1")
        .bind(target)
        .execute(&state.db)
        .await
        .expect("drop the metrics of the day");
    sqlx::query("DELETE FROM daily_bars WHERE trade_date = $1")
        .bind(target)
        .execute(&state.db)
        .await
        .expect("drop the bars of the day");

    // 1. 看板 ⇒ 409 `data.syncing`(不是 5xx, 也不是「没有数据」)。
    let resp = app
        .clone()
        .oneshot(authed(&format!("/api/v1/market/stats?date={target}")))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 409);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["code"].as_str(), Some("data.syncing"));

    // 2. 进度接口 ⇒ syncing。
    let resp = app
        .clone()
        .oneshot(authed(&format!(
            "/api/v1/market/history/sync?date={target}"
        )))
        .await
        .expect("call the endpoint");
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(body["status"].as_str(), Some("syncing"));

    // 3. 补齐完了 ⇒ 看板给得出数。
    let mut ready = false;
    for _ in 0..150 {
        let resp = app
            .clone()
            .oneshot(authed(&format!("/api/v1/market/stats?date={target}")))
            .await
            .expect("call the endpoint");
        if resp.status() == 200 {
            let body: serde_json::Value = serde_json::from_slice(
                &axum::body::to_bytes(resp.into_body(), 65536).await.unwrap(),
            )
            .unwrap();
            assert!(body["advance"].as_u64().unwrap() + body["decline"].as_u64().unwrap() > 0);
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    assert!(ready, "the day was not backfilled in time");
}
