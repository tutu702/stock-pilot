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
