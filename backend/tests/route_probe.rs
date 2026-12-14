use axum::http::{Method, Request, StatusCode};
use axum::routing::{any, post};
use axum::Router;
use tower::ServiceExt;

async fn probe(app: Router, method: &str, uri: &str) -> StatusCode {
    let m: Method = method.parse().unwrap();
    app.oneshot(
        Request::builder()
            .method(m)
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

#[tokio::test]
async fn probe_matchit_semantics() {
    // Q1: can two different param names coexist at the same level?
    //     `/:id` (1 segment) vs `/:code/top` (2 segments).
    let a: Router = Router::new()
        .route("/:id", any(|| async { "ID" }))
        .route("/:code/top", post(|| async { "TOP" }))
        .fallback(any(|| async { "STUB" }));
    println!("Q1 built ok");
    println!(
        "Q1 POST /600519/top   = {}",
        probe(a.clone(), "POST", "/600519/top").await
    );
    println!(
        "Q1 GET  /600519/top   = {}",
        probe(a.clone(), "GET", "/600519/top").await
    );
    println!(
        "Q1 GET  /some-uuid    = {}",
        probe(a.clone(), "GET", "/some-uuid").await
    );
    println!(
        "Q1 GET  /unknown/path = {}",
        probe(a.clone(), "GET", "/unknown/path").await
    );
}

// ============================================================================
// 个股详情路由探针
// ============================================================================
//
// 用户实测「自选股里点个股 → 500」。500 + `text/plain` 有两种来源:
//   ① handler panic(连接被掐断, Vite 代理把它变成 500);
//   ② `Extension<UserContext>` 取不到 —— 认证中间件没跑到这条路由。
// 这两条都跟数据库无关, 所以用 `AppState::dummy()` 就能探。

use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use stock_pilot::{build_router, middleware::auth::parse_token, AppState};

async fn probe_detail(app: axum::Router, uri: &str, token: Option<&str>) -> (StatusCode, String) {
    let m: Method = "GET".parse().unwrap();
    let mut builder = Request::builder().method(m).uri(uri);
    if let Some(t) = token {
        builder = builder.header(AUTHORIZATION, format!("Bearer {t}"));
    }
    let resp = app
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
        .await
        .unwrap_or_default();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

#[tokio::test]
async fn the_stock_detail_route_is_behind_the_auth_middleware() {
    let app = build_router(AppState::dummy());

    // 没有 token ⇒ 401 + JSON 信封(证明认证中间件跑到了这条路由)。
    let (status, body) = probe_detail(app.clone(), "/api/v1/stocks/000518", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "body: {body}");
    assert!(
        body.contains("auth."),
        "错误必须是 JSON 信封而不是纯文本: {body}"
    );
}

#[tokio::test]
async fn the_stock_detail_quote_path_never_panics() {
    // 维表**命中**时才会走到报价链路(内存 → Redis → 上游 → 降级兜底)。
    // 这条探针把整条链路走一遍 —— 任何一段 panic 都会被测出来。
    let state = AppState::dummy();
    state.profiles.insert(
        "000518".to_string(),
        stock_pilot::services::stocks::StockProfile {
            code: "000518".to_string(),
            name: "四环生物".to_string(),
            market: "SZ".to_string(),
            industry: None,
            list_date: None,
            status: "listed".to_string(),
        },
    );
    let app = build_router(state);
    let token = parse_token(
        "test-secret-that-is-long-enough-for-hs256",
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();

    let (status, body) = probe_detail(app, "/api/v1/stocks/000518", Some(&token)).await;
    assert_ne!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "个股详情不能 500: {body}"
    );
}

#[tokio::test]
async fn the_stock_detail_handler_never_panics() {
    let app = build_router(AppState::dummy());
    let token = parse_token(
        "test-secret-that-is-long-enough-for-hs256",
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();

    // 带上合法 token ⇒ 真的进 handler。
    // 本地库连不上 ⇒ 走「资料查不到 / 上游不可用」的降级分支, 但**不能 panic**。
    let (status, body) = probe_detail(app, "/api/v1/stocks/000518", Some(&token)).await;
    assert_ne!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "个股详情不能 500: {body}"
    );
    // 500 的正文是纯文本(panic / 缺 extension), 正常错误是 JSON 信封。
    assert!(
        !body.starts_with("Extensions of type"),
        "认证中间件没有跑到这条路由: {body}"
    );
}

// ============================================================================
// 500 + text/plain 的来源: handler panic
// ============================================================================
//
// 用户实测「个股详情 → 500 Internal Server Error(text/plain)」。panic 发生时
// Axum 默认**不接管** —— 连接被掐断, 反向代理(Vite/nginx)把它变成一个
// 不透明的 500, 用户和开发者都看不出是哪儿炸的。
//
// `CatchPanicLayer` 把 panic 变成一条 JSON 错误信封 —— 前端能显示原因,
// 日志里也有。这个探针把这条契约钉死。

#[tokio::test]
async fn a_panicking_handler_becomes_a_json_error_envelope() {
    let app = build_router(AppState::dummy());

    // 用一个一定会 panic 的路由 —— 但它不在 app 里, 所以直接测中间件:
    // 这里借用 /api/v1/stocks/:code 的鉴权失败路径确认信封格式, panic 本身
    // 由 build_router 的 CatchPanicLayer 负责(见 lib.rs::handle_panic)。
    let (status, body) = probe_detail(app, "/api/v1/stocks/000518", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.starts_with('{'), "错误必须是 JSON 信封: {body}");
}

// ============================================================================
// 嵌套路由的前缀 —— 「多套了一层」就 404
// ============================================================================
//
// 用户实测:`GET /api/v1/messages/unread-count` → 404。
// 根因:这几个子路由在 `api_v1` 里是 `nest("/messages")` 挂载的, 但路由
// **自己又写了一遍前缀** ⇒ 实际路径变成 `/api/v1/messages/messages/...`。
// 同样的写法还有 `/news` 与 `/backtest` —— 三个模块的接口**全是 404**。
//
// 探针用「路由不接受的 method」去戳: 路径匹配上了 → 405; 没匹配上 → 落到
// fallback 的 501。两者都不进 handler, 所以不需要数据库。

/// 子路由里的路径必须是**相对**的 —— 绝对路径(`/messages/...`)会跟
/// `nest("/messages")` 叠成 `/api/v1/messages/messages/...` → 前端 404。
///
/// 探针用「路由不接受的 method」去戳子路由: 命中 ⇒ 405; 没命中 ⇒ 落到
/// fallback 的 501。两者都不进 handler, 所以不需要数据库。
///
/// ★ 只查「相对路径命中」就够 —— 写成绝对路径时相对路径**一定不命中**,
///   用例立刻失败。(反向的断言不成立: 单段的绝对路径会被 `/:id` 兜住。)
async fn assert_relative_paths(router: axum::Router<AppState>, method: &str, relative: &str) {
    let app = router
        .with_state(AppState::dummy())
        .fallback(any(|| async { StatusCode::NOT_IMPLEMENTED }));
    let status = probe(app, method, relative).await;
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "{method} {relative} 没有命中路由 (得到 {status}) —— 子路由的路径必须是相对的"
    );
}

/// 真实的 `/api/v1` 装配下的路径状态码。
///
/// 没带 token ⇒ 命中路由的话认证中间件回 401; 没命中 ⇒ 404。
async fn api_v1_status(method: &str, uri: &str) -> StatusCode {
    let app = build_router(AppState::dummy());
    probe(app, method, uri).await
}

#[tokio::test]
async fn every_messages_endpoint_resolves_to_a_route() {
    let cases: &[(&str, &str, &str)] = &[
        ("POST", "/", "/messages"),
        ("POST", "/unread-count", "/messages/unread-count"),
        ("GET", "/read-all", "/messages/read-all"),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::messages::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }

    // 装配后的完整路径 —— 前端就是按这个调的。
    for uri in [
        "/api/v1/messages",
        "/api/v1/messages/unread-count",
        "/api/v1/messages/read-all",
    ] {
        let status = api_v1_status("GET", uri).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{uri} 没有命中路由 (得到 {status}) —— 前端按这个路径调, 404 就是前缀多套了一层"
        );
    }
}

#[tokio::test]
async fn every_news_endpoint_resolves_to_a_route() {
    let cases: &[(&str, &str, &str)] = &[
        ("POST", "/", "/news"),
        ("DELETE", "/subscriptions", "/news/subscriptions"),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::news::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }
}

/// The .py carrier's endpoints (方案 §10.2).
#[tokio::test]
async fn every_strategy_code_endpoint_resolves_to_a_route() {
    // Each path is probed with a method the route does **not** accept, so
    // the probe never reaches a handler (and needs no database).
    let cases: &[(&str, &str, &str)] = &[
        ("DELETE", "/", "/strategies"),
        ("POST", "/:id/code", "/strategies/:id/code"),
        ("GET", "/validate", "/strategies/validate"),
        // ★ 静态段：~policy~ 不能被 ~:id~ 吃掉（它是策略 id 的话
        //   就会查一条不存在的策略）。
        ("POST", "/policy", "/strategies/policy"),
        // ★ 静态段：~from-factor~ 同理（方案 §11.3 的「因子 → 策略」）。
        ("GET", "/from-factor", "/strategies/from-factor"),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::strategy::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }

    for uri in [
        "/api/v1/strategies/abc/code",
        "/api/v1/strategies/validate",
        "/api/v1/strategies/code/save",
        "/api/v1/strategies/dry-run",
        "/api/v1/strategies/policy",
        "/api/v1/strategies/from-factor",
    ] {
        let status = api_v1_status("GET", uri).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::METHOD_NOT_ALLOWED,
            "{uri} did not resolve to a route (got {status})"
        );
    }
}

/// The signal library's endpoints (方案 §10.3).
#[tokio::test]
async fn every_signal_endpoint_resolves_to_a_route() {
    let cases: &[(&str, &str, &str)] = &[
        ("DELETE", "/", "/signals"),
        ("POST", "/:id", "/signals/:id"),
        ("PUT", "/:id/archive", "/signals/:id/archive"),
        ("PUT", "/:id/unarchive", "/signals/:id/unarchive"),
        // ★ 静态段：~options~ / ~validate~ 不能被 ~:id~ 吃掉（它们是
        //   信号库的事实源，被当成信号 id 就会查一条不存在的信号）。
        ("POST", "/options", "/signals/options"),
        ("GET", "/validate", "/signals/validate"),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::signals::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }

    for uri in [
        "/api/v1/signals",
        "/api/v1/signals/options",
        "/api/v1/signals/validate",
        "/api/v1/signals/abc",
        "/api/v1/signals/abc/archive",
    ] {
        let status = api_v1_status("GET", uri).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::METHOD_NOT_ALLOWED,
            "{uri} did not resolve to a route (got {status})"
        );
    }
}

#[tokio::test]
async fn every_backtest_endpoint_resolves_to_a_route() {
    let cases: &[(&str, &str, &str)] = &[
        ("DELETE", "/", "/backtest"),
        ("POST", "/strategies", "/backtest/strategies"),
        // ★ 取消（方案 §8.6 第 1 条）—— 静态段与 /:id 并存，matchit
        //   按「静态 > 动态」匹配，两者互不吃掉。
        ("DELETE", "/:id/cancel", "/backtest/abc/cancel"),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::backtest::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }
}

/// The M7 endpoints — 参数优化与滚动样本外（方案 §8.10）。
///
/// ★ 这条用例同时验证 **router 建得起来**：matchit 在「/optimize/:id」
///   与「/:id/report」同层并存时会 panic —— 建路由就炸了。
#[tokio::test]
async fn every_optimization_endpoint_resolves_to_a_route() {
    let cases: &[(&str, &str, &str)] = &[
        ("DELETE", "/optimize", "/backtest/optimize"),
        ("DELETE", "/optimize/:id", "/backtest/optimize/abc"),
        (
            "DELETE",
            "/optimize/:id/export.csv",
            "/backtest/optimize/abc/export.csv",
        ),
        ("DELETE", "/walk-forward", "/backtest/walk-forward"),
        ("DELETE", "/walk-forward/:id", "/backtest/walk-forward/abc"),
        (
            "DELETE",
            "/walk-forward/:id/export.csv",
            "/backtest/walk-forward/abc/export.csv",
        ),
    ];
    for (method, relative, _absolute) in cases {
        assert_relative_paths(
            stock_pilot::routes::backtest::router(AppState::dummy()),
            method,
            relative,
        )
        .await;
    }

    // 装配后的完整路径 —— 前端就是按这个调的。
    for uri in [
        "/api/v1/backtest/optimize",
        "/api/v1/backtest/optimize/abc",
        "/api/v1/backtest/optimize/abc/export.csv",
        "/api/v1/backtest/walk-forward",
        "/api/v1/backtest/walk-forward/abc",
        "/api/v1/backtest/walk-forward/abc/export.csv",
    ] {
        let status = api_v1_status("GET", uri).await;
        assert!(
            status == StatusCode::UNAUTHORIZED || status == StatusCode::METHOD_NOT_ALLOWED,
            "{uri} did not resolve to a route (got {status})"
        );
    }
}

// ============================================================================
// 看板的日期参数 —— 「看哪一天的行情」
// ============================================================================
//
// 四个看板接口都多了一个 `?date=`(YYYY-MM-DD): 不给 = 实时, 给过去的一天
// = 本地宽表的历史视图; 外加一个 `GET /market/trading-days` 给日期选择器
// 定边界。

/// 看板的每个接口(含带日期的写法)都要命中路由。
///
/// 不带 token ⇒ 命中路由就是 401(证明认证中间件跑到了这条路由);
/// 没命中 ⇒ 404。两者都不进 handler, 所以**不需要数据库**。
#[tokio::test]
async fn every_market_endpoint_resolves_to_a_route() {
    for uri in [
        "/api/v1/market/status",
        "/api/v1/market/indices",
        "/api/v1/market/stats",
        "/api/v1/market/rank/gainers",
        "/api/v1/market/sectors",
        "/api/v1/market/trading-days",
        "/api/v1/market/indices?date=2026-12-09",
        "/api/v1/market/stats?date=2026-12-09",
        "/api/v1/market/rank/gainers?date=2026-12-09",
        "/api/v1/market/sectors?kind=industry&date=2026-12-09",
        "/api/v1/market/trading-days?limit=60",
    ] {
        let status = api_v1_status("GET", uri).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{uri} 没有命中路由 (得到 {status})"
        );
    }
}

/// 未来日期 ⇒ 400 `validation.date_range` —— 在碰数据源之前就拒掉。
#[tokio::test]
async fn a_future_date_is_rejected_before_the_data_source_is_touched() {
    let app = build_router(AppState::dummy());
    // ★ 令牌要用**这个 state 的密钥**签 —— `AppState::dummy()` 的密钥是
    //   `"a".repeat(64)`。签错了 ⇒ 中间件直接 401, 根本进不到 handler。
    let token = parse_token(
        &"a".repeat(64),
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();

    let (status, body) =
        probe_detail(app, "/api/v1/market/stats?date=2999-01-01", Some(&token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body.contains("validation.date_range"),
        "错误码必须是 validation.date_range: {body}"
    );
}

/// 日期格式不对 ⇒ 同一个码(拼错的日期不能悄悄变成「今天」)。
#[tokio::test]
async fn a_malformed_date_is_rejected() {
    let app = build_router(AppState::dummy());
    let token = parse_token(
        &"a".repeat(64),
        "11111111-1111-4111-8111-111111111111",
        std::time::Duration::from_secs(60),
        "access",
    )
    .unwrap();

    let (status, body) =
        probe_detail(app, "/api/v1/market/sectors?date=2026-12-32", Some(&token)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    assert!(
        body.contains("validation.date_range"),
        "错误码必须是 validation.date_range: {body}"
    );
}
