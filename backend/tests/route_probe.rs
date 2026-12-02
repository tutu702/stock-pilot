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
