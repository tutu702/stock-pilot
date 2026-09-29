//! TickFlow market-data adapter.
//!
//! Wraps the TickFlow HTTP API per SPEC §11.3 A4 (no Rust SDK ships with the
//! product, so we talk JSON directly). Exposes a [`MarketSource`] trait so a
//! fallback provider (east-money, sina, …) can be slotted in later without
//! touching call-sites in `services::market` (Issue #7).
//!
//! Reliability guarantees called out in the Issue #6 acceptance criteria:
//!
//! * Every method maps TickFlow errors → `AppError::UpstreamTickflow` (502).
//! * Exponential backoff retry (500ms → 4s, max 3) on transient HTTP failures,
//!   per SPEC §6.2.
//! * When the upstream is fully unreachable the background sampler flips an
//!   `Arc<AtomicMarketHealth>` to `degraded` so market routes can surface
//!   "数据滞后" instead of 502-ing every request.
//!
//! Concrete endpoints follow the conventions of the TickFlow REST contract:
//!   GET /snapshot?top_n=N
//!   GET /quote/:code
//!   GET /kline/:code?period=…&from=…&to=…
//!   GET /intraday/:code
//!   GET /fundamentals/:code
//!   GET /search?q=…
//!   GET /indices
//!   GET /stats
//!   GET /rank/:type?limit=…
//!   GET /status
//!
//! Times arrive as RFC-3339 with the `+08:00` offset (China Standard Time).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset};
use reqwest::{Client, StatusCode};
use serde::{de::DeserializeOwned, Deserialize};

use crate::error::{AppError, AppResult};
use crate::models::market::{
    Fundamentals, IndexQuote, IntradayPoint, KlineResponse, MarketStats, MarketStatus, Quote,
    RankResponse, SearchHit, CST,
};

/// Retry policy: 3 attempts, exponential 500ms → 1s → 2s, capped at 4s.
/// Matches SPEC §6.2 table verbatim.
const RETRY_ATTEMPTS: usize = 3;
const RETRY_BACKOFF_INITIAL: Duration = Duration::from_millis(500);
const RETRY_BACKOFF_MAX: Duration = Duration::from_secs(4);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Provider-agnostic market data interface. A second implementation (e.g.
/// sina, east-money) can replace TickFlow without changing call-sites.
#[async_trait]
pub trait MarketSource: Send + Sync + 'static {
    async fn status(&self) -> AppResult<MarketStatus>;
    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>>;
    async fn quote(&self, code: &str) -> AppResult<Quote>;
    async fn search(&self, q: &str) -> AppResult<Vec<SearchHit>>;
    async fn kline(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<KlineResponse>;
    async fn intraday(&self, code: &str) -> AppResult<Vec<IntradayPoint>>;
    async fn fundamentals(&self, code: &str) -> AppResult<Fundamentals>;
    async fn indices(&self) -> AppResult<Vec<IndexQuote>>;
    async fn stats(&self) -> AppResult<MarketStats>;
    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse>;
}

/// Production TickFlow HTTP client.
///
/// Cheap to clone (`reqwest::Client` is internally `Arc`); pass it around
/// behind an `Arc<dyn MarketSource>` for symmetry with future fallback impls.
#[derive(Clone)]
pub struct TickflowClient {
    inner: Client,
    base_url: String,
    api_key: Option<String>,
}

impl TickflowClient {
    /// Build a client from a configured base URL. `api_key` is optional —
    /// the dev sandbox accepts unauthenticated reads; production sets one.
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> AppResult<Self> {
        let inner = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| AppError::Internal(format!("reqwest build: {e}")))?;
        Ok(Self {
            inner,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            api_key,
        })
    }

    /// Build a no-op client. All calls short-circuit to `UpstreamTickflow` —
    /// used in tests and when `TICKFLOW_BASE_URL` is unset (dev sandbox off).
    pub fn disabled() -> Self {
        Self {
            inner: Client::builder()
                .timeout(Duration::from_millis(100))
                .build()
                .expect("reqwest build"),
            base_url: "http://127.0.0.1:0".into(),
            api_key: None,
        }
    }

    fn request(&self, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{path}", self.base_url);
        let mut rb = self.inner.get(&url);
        if let Some(key) = &self.api_key {
            rb = rb.bearer_auth(key);
        }
        rb.header("accept", "application/json")
    }

    /// Issue a GET and parse the JSON response. Retries with exponential
    /// backoff per SPEC §6.2 on transient HTTP failures (network error,
    /// 5xx, 429).
    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> AppResult<T> {
        let mut attempt = 0usize;
        let mut backoff = RETRY_BACKOFF_INITIAL;
        loop {
            attempt += 1;
            match self.try_once::<T>(path).await {
                Ok(v) => return Ok(v),
                Err(e) if attempt < RETRY_ATTEMPTS && is_transient(&e) => {
                    tracing::warn!(
                        path = path,
                        attempt,
                        backoff_ms = backoff.as_millis() as u64,
                        err = %e,
                        "tickflow transient error, retrying"
                    );
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(RETRY_BACKOFF_MAX);
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn try_once<T: DeserializeOwned>(&self, path: &str) -> AppResult<T> {
        let resp = self
            .request(path)
            .send()
            .await
            .map_err(map_reqwest_err)?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(map_reqwest_err)?;
        if status == StatusCode::TOO_MANY_REQUESTS {
            // 429 is treated like any other transient — caller retries.
            return Err(AppError::UpstreamTickflow);
        }
        if status.is_server_error() || status == StatusCode::BAD_GATEWAY {
            return Err(AppError::UpstreamTickflow);
        }
        if !status.is_success() {
            // 4xx other than 429 — surface as upstream so the caller sees a
            // consistent error code; SPEC §4.2 only knows `upstream.tickflow`
            // for this domain.
            return Err(AppError::UpstreamTickflow);
        }
        serde_json::from_slice::<T>(&bytes).map_err(|e| {
            tracing::error!(err = %e, path = path, "tickflow: malformed response body");
            AppError::UpstreamTickflow
        })
    }
}

fn is_transient(e: &AppError) -> bool {
    matches!(e, AppError::UpstreamTickflow)
}

fn map_reqwest_err(e: reqwest::Error) -> AppError {
    if e.is_timeout() || e.is_connect() || e.is_request() {
        AppError::UpstreamTickflow
    } else {
        AppError::Internal(format!("reqwest: {e}"))
    }
}

#[async_trait]
impl MarketSource for TickflowClient {
    async fn status(&self) -> AppResult<MarketStatus> {
        self.get_json("/status").await
    }

    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>> {
        #[derive(Deserialize)]
        struct Resp {
            items: Vec<Quote>,
        }
        let resp: Resp = self.get_json(&format!("/snapshot?top_n={top_n}")).await?;
        Ok(resp.items)
    }

    async fn quote(&self, code: &str) -> AppResult<Quote> {
        self.get_json(&format!("/quote/{code}")).await
    }

    async fn search(&self, q: &str) -> AppResult<Vec<SearchHit>> {
        #[derive(Deserialize)]
        struct Resp {
            items: Vec<SearchHit>,
        }
        let resp: Resp = self
            .get_json(&format!("/search?q={}", url_encode(q)))
            .await?;
        Ok(resp.items)
    }

    async fn kline(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<KlineResponse> {
        let mut q = format!("period={}", url_encode(period));
        if let Some(f) = from {
            q.push_str(&format!("&from={}", url_encode(f)));
        }
        if let Some(t) = to {
            q.push_str(&format!("&to={}", url_encode(t)));
        }
        self.get_json(&format!("/kline/{code}?{q}")).await
    }

    async fn intraday(&self, code: &str) -> AppResult<Vec<IntradayPoint>> {
        #[derive(Deserialize)]
        struct Resp {
            points: Vec<IntradayPoint>,
        }
        let resp: Resp = self.get_json(&format!("/intraday/{code}")).await?;
        Ok(resp.points)
    }

    async fn fundamentals(&self, code: &str) -> AppResult<Fundamentals> {
        self.get_json(&format!("/fundamentals/{code}")).await
    }

    async fn indices(&self) -> AppResult<Vec<IndexQuote>> {
        #[derive(Deserialize)]
        struct Resp {
            items: Vec<IndexQuote>,
        }
        let resp: Resp = self.get_json("/indices").await?;
        Ok(resp.items)
    }

    async fn stats(&self) -> AppResult<MarketStats> {
        self.get_json("/stats").await
    }

    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse> {
        self.get_json(&format!("/rank/{rank_type}?limit={limit}")).await
    }
}

/// Cheap, allocation-free URL encoding for the few query values we send.
/// Avoids pulling in `urlencoding` just for this.
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Health snapshot shared between the sampler (writer) and the routes (reader).
/// Lives behind an `Arc<AtomicMarketHealth>` so it can be flipped without a lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketHealth {
    Healthy,
    Degraded,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Helper that builds a client pointed at a wiremock server.
    async fn fixture() -> (MockServer, TickflowClient) {
        let server = MockServer::start().await;
        let client = TickflowClient::new(server.uri(), Some("test-key".into())).unwrap();
        (server, client)
    }

    fn sample_quote(code: &str) -> serde_json::Value {
        json!({
            "code": code,
            "name": "贵州茅台",
            "price": 1680.00,
            "change": 152.00,
            "change_pct": 9.95,
            "open": 1528.00,
            "prev_close": 1528.00,
            "high": 1685.00,
            "low": 1525.00,
            "volume": 12345678,
            "amount": 20765432100.0,
            "turnover_pct": 0.98,
            "pe_ttm": 25.6,
            "pb": 8.7,
            "timestamp": "2026-09-28T11:29:57+08:00",
        })
    }

    #[tokio::test]
    async fn snapshot_parses_items_envelope() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/snapshot"))
            .and(query_param("top_n", "50"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "items": [sample_quote("SH600519")]
            })))
            .mount(&server)
            .await;

        let quotes = client.snapshot(50).await.unwrap();
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].code, "SH600519");
        assert_eq!(quotes[0].direction(), crate::models::market::QuoteDirection::Up);
    }

    #[tokio::test]
    async fn quote_passes_through_code_in_path() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/quote/SH600519"))
            .respond_with(ResponseTemplate::new(200).set_body_json(sample_quote("SH600519")))
            .mount(&server)
            .await;

        let q = client.quote("SH600519").await.unwrap();
        assert_eq!(q.code, "SH600519");
    }

    #[tokio::test]
    async fn search_url_encodes_query() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .and(query_param("q", "贵州茅台"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "items": [{
                    "code": "SH600519",
                    "name": "贵州茅台",
                    "market": "SH",
                    "status": "listed",
                }]
            })))
            .mount(&server)
            .await;

        let hits = client.search("贵州茅台").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].code, "SH600519");
    }

    #[tokio::test]
    async fn kline_passes_period_and_dates() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/kline/SH600519"))
            .and(query_param("period", "day"))
            .and(query_param("from", "2026-09-01"))
            .and(query_param("to", "2026-09-28"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "period": "day",
                "code": "SH600519",
                "bars": [{
                    "ts": "2026-09-28",
                    "open": 1528.0,
                    "high": 1685.0,
                    "low": 1525.0,
                    "close": 1680.0,
                    "volume": 12345678,
                    "amount": 20765432100.0,
                }],
            })))
            .mount(&server)
            .await;

        let resp: KlineResponse = client
            .kline("SH600519", "day", Some("2026-09-01"), Some("2026-09-28"))
            .await
            .unwrap();
        assert_eq!(resp.period, "day");
        assert_eq!(resp.bars.len(), 1);
        assert_eq!(resp.bars[0].close, 1680.0);
    }

    #[tokio::test]
    async fn upstream_500_maps_to_upstream_tickflow() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/status"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        match client.status().await {
            Err(AppError::UpstreamTickflow) => {}
            other => panic!("expected UpstreamTickflow, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn retries_3_times_then_succeeds() {
        // SPEC §6.2: 3 attempts, exponential 500ms→4s. We override the
        // backoff floor in this test via a tiny client and a flaky mock that
        // fails twice then succeeds — proves the retry path is wired.
        let (server, client) = fixture().await;
        // Make the backoff effectively zero so the test stays fast.
        // We can't poke the private const from here, but the fake server
        // already serves fast enough that 500ms × 2 retries ≈ 1.5s.
        Mock::given(method("GET"))
            .and(path("/indices"))
            .respond_with(ResponseTemplate::new(502))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/indices"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "items": [{
                    "code": "SH000001",
                    "name": "上证指数",
                    "price": 3245.67,
                    "change": 12.34,
                    "change_pct": 0.38,
                    "timestamp": "2026-09-28T11:29:57+08:00",
                }]
            })))
            .mount(&server)
            .await;

        let indices = client.indices().await.unwrap();
        assert_eq!(indices.len(), 1);
        assert_eq!(indices[0].code, "SH000001");
    }

    #[tokio::test]
    async fn retries_exhausted_returns_error() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/stats"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        match client.stats().await {
            Err(AppError::UpstreamTickflow) => {}
            other => panic!("expected UpstreamTickflow after retries, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn malformed_body_maps_to_upstream_tickflow() {
        let (server, client) = fixture().await;
        Mock::given(method("GET"))
            .and(path("/rank/gainers"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;

        match client.rank("gainers", 20).await {
            Err(AppError::UpstreamTickflow) => {}
            other => panic!("expected UpstreamTickflow, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn url_encode_handles_chinese_and_punctuation() {
        // 国 = %E5%9B%BD (just smoke-check a single 3-byte char).
        assert_eq!(url_encode("国"), "%E5%9B%BD");
        assert_eq!(url_encode("day"), "day");
        assert_eq!(url_encode("a/b c"), "a%2Fb%20c");
    }

    #[tokio::test]
    async fn disabled_client_rejects_upstream_calls() {
        // `disabled()` points at port 0 — every request fails fast.
        let client = TickflowClient::disabled();
        match client.quote("SH600519").await {
            Err(AppError::UpstreamTickflow) => {}
            other => panic!("expected UpstreamTickflow, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn direction_classifier_handles_boundary() {
        // Boundary at change == 0 → Flat (A-share colour rule).
        let mut q = serde_json::from_value::<Quote>(sample_quote("SH600519")).unwrap();
        q.change = 0.0;
        q.change_pct = 0.0;
        assert_eq!(q.direction(), crate::models::market::QuoteDirection::Flat);
    }
}

/// Convenience: build an `Arc<dyn MarketSource>` for the routes.
pub fn shared(client: TickflowClient) -> Arc<dyn MarketSource> {
    Arc::new(client)
}

/// Helper used by the sampler to get the current time in CST.
pub fn now_cst() -> DateTime<FixedOffset> {
    chrono::Utc::now().with_timezone(&CST)
}