//! Trace/correlation-id propagation.
//!
//! Every inbound request gets a `x-request-id` (caller-supplied UUID is
//! honoured; otherwise a fresh v4 is generated). The id is mirrored back on
//! the response and recorded in every log line emitted while handling the
//! request via the `tracing` span `request_id`.

use axum::{
    extract::Request,
    http::{HeaderName, HeaderValue},
    middleware::Next,
    response::Response,
};
use uuid::Uuid;

pub const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// Returns a middleware that ensures every request carries an `x-request-id`.
/// If the inbound request already has one (e.g. from an upstream gateway)
/// we keep it; otherwise we mint a fresh UUID v4.
pub async fn middleware(mut req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get(&REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    // Stash on the request extensions so handlers can read it via Extension.
    req.extensions_mut().insert(RequestId(id.clone()));

    // Echo back on the response.
    let mut response = async {
        let span = tracing::info_span!("http_request", request_id = %id);
        async {
            tracing::info!(method = %req.method(), uri = %req.uri(), "request received");
            let response = next.run(req).await;
            tracing::info!(status = %response.status(), "response sent");
            response
        }
        .instrument(span)
        .await
    }
    .await;

    response.headers_mut().insert(
        REQUEST_ID_HEADER.clone(),
        HeaderValue::from_str(&id).unwrap_or(HeaderValue::from_static("invalid")),
    );
    response
}

/// Per-request correlation id, available via `Extension`.
#[derive(Debug, Clone)]
pub struct RequestId(pub String);

impl AsRef<str> for RequestId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

use tracing::Instrument;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use axum::middleware::from_fn;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    #[tokio::test]
    async fn generates_request_id_when_absent() {
        async fn handler() -> &'static str {
            "ok"
        }
        let app = Router::new()
            .route("/", get(handler))
            .layer(from_fn(middleware));

        let response = app
            .oneshot(HttpRequest::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert!(response.headers().contains_key(REQUEST_ID_HEADER));
        let id = response
            .headers()
            .get(REQUEST_ID_HEADER)
            .unwrap()
            .to_str()
            .unwrap();
        // Generated UUID v4 should parse.
        assert!(Uuid::parse_str(id).is_ok());
    }

    #[tokio::test]
    async fn preserves_inbound_request_id() {
        async fn handler() -> &'static str {
            "ok"
        }
        let app = Router::new()
            .route("/", get(handler))
            .layer(from_fn(middleware));

        let inbound = "test-correlation-id-12345";
        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/")
                    .header(REQUEST_ID_HEADER, inbound)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            response
                .headers()
                .get(REQUEST_ID_HEADER)
                .unwrap()
                .to_str()
                .unwrap(),
            inbound,
        );
    }
}
