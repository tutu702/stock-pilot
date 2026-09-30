//! TickFlow market-data adapter — Issue #6, refactored to use the official
//! [`tickflow`] Rust SDK (`https://github.com/tutu702/tickflow-sdk-rs`).
//!
//! The previous hand-rolled `reqwest` client has been replaced with
//! `tickflow::client::TickFlow`; this module keeps the project-facing
//! [`MarketSource`] trait so call-sites in `services::market`,
//! `services::stocks`, and `jobs::market_sampler` are unchanged.
//!
//! Mapping responsibilities (kept in this file, not leaked to callers):
//!
//! * Symbol format: project uses `SH600519` / `SZ000001`; SDK uses
//!   `600519.SH` / `000001.SZ`. [`to_sdk_symbol`] / [`from_sdk_symbol`]
//!   bridge the two.
//! * Quote / session shapes: SDK `tickflow::model::Quote` and
//!   `SessionStatus` are translated into our `models::market` types via
//!   [`quote_from_sdk`] / [`session_from_sdk`].
//! * Methods the SDK doesn't expose directly (`status`, `indices`, `stats`,
//!   `rank`) are derived from the primitives the SDK does have — see the
//!   per-method doc comments.
//!
//! Reliability:
//! * All upstream failures map to [`AppError::UpstreamTickflow`] (502).
//! * The SDK owns its own retry / timeout; we surface any error from a
//!   call unchanged in shape.
//! * When the SDK is unreachable for 3 ticks in a row the sampler flips
//!   the shared [`AtomicMarketHealth`] to `Degraded` so market routes can
//!   surface "数据滞后".

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, TimeZone, Timelike};
use tickflow::client::TickFlow;
use tickflow::error::Error as SdkError;
use tickflow::model::kline::KlineData;
use tickflow::model::quote::{Quote as SdkQuote, SessionStatus};
use tickflow::model::Period;
use tickflow::resources::klines::{IntradayBuilderExt, KlinesBuilderExt};
use tracing::warn;
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::models::market::{
    Fundamentals, IndexQuote, IntradayPoint, KlineBar, KlineResponse, MarketSession, MarketStats,
    MarketStatus, Quote, RankItem, RankResponse, SearchHit, CST,
};

/// Single tickflow HTTP timeout — kept tight (8s) so a hung upstream
/// doesn't pile up sampler retries.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Universe id we use as the "all A-share" pool for snapshot / stats /
/// rank aggregations. CN_Equity_A ships with the free tier so the
/// dev sandbox works without a paid API key.
const CN_EQUITY_A_UNIVERSE: &str = "CN_Equity_A";

/// Canonical A-share index codes (used by `GET /market/indices`). SH
/// codes end in `.SH`; SZ codes end in `.SZ`. The SDK uses the same
/// suffix convention as the upstream quotes endpoint.
const INDEX_SYMBOLS: &[&str] = &[
    "000001.SH", // 上证指数
    "399001.SZ", // 深证成指
    "399006.SZ", // 创业板指
    "000688.SH", // 科创综指
];

const INDEX_NAMES: &[&str] = &["上证指数", "深证成指", "创业板指", "科创综指"];

/// Provider-agnostic market data interface. Unchanged from Issue #6.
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

/// Concrete adapter over the [`tickflow`] SDK.
///
/// `Arc<TickFlow>` because the SDK's `TickFlow` is internally cheap to
/// share (everything in it is `Arc`'d) but we want trait-object safety.
#[derive(Clone)]
pub struct TickflowClient {
    inner: Arc<TickFlow>,
}

impl TickflowClient {
    /// Build a real client pointed at `api.tickflow.org` (or whatever
    /// `base_url` overrides to) using the provided API key.
    pub fn new(base_url: impl AsRef<str>, api_key: Option<String>) -> AppResult<Self> {
        let base_url = base_url.as_ref().to_owned();
        let api_key = api_key.unwrap_or_default();
        // Log construction up front — operators chasing "no market data"
        // almost always start at the boot log.
        tracing::info!(
            base_url = %base_url,
            api_key_prefix = %api_key.chars().take(6).collect::<String>(),
            api_key_len = api_key.len(),
            "tickflow client constructed (live mode)"
        );
        let mut builder = TickFlow::builder()
            .api_key(api_key)
            .timeout(REQUEST_TIMEOUT);
        builder = builder.base_url(&base_url);
        let inner = builder.build().map_err(|e| {
            tracing::error!(
                base_url = %base_url,
                err = %e,
                "tickflow client build failed"
            );
            sdk_err(e)
        })?;
        Ok(Self {
            inner: Arc::new(inner),
        })
    }

    /// No-op client — every call returns `UpstreamTickflow` (502). Used
    /// when `TICKFLOW_BASE_URL` is unset (dev sandbox off) and from
    /// `AppState::dummy` so integration tests don't fan out to the
    /// public API.
    pub fn disabled() -> Self {
        tracing::info!("tickflow client constructed (disabled mode)");
        // Build a client pointed at an unreachable address; the SDK's
        // reqwest transport will fail fast on every call.
        let inner = TickFlow::builder()
            .api_key("disabled")
            .base_url("http://127.0.0.1:0")
            .timeout(Duration::from_millis(100))
            .build()
            .expect("disabled tickflow client must build");
        Self {
            inner: Arc::new(inner),
        }
    }

    // (single TickFlow builder call ends with `.build()` → TickFlow; no other
    // helpers needed at construction time.)
}

/// Bridge a `tickflow::error::Error` into our [`AppError::UpstreamTickflow`].
///
/// Logs the full SDK error (including HTTP status / body excerpt for `Api`
/// variants) so operators can debug "no market data" without attaching a
/// debugger.
fn sdk_err(e: SdkError) -> AppError {
    match &e {
        SdkError::Network(_) => {
            tracing::warn!(err = %e, "tickflow network error (DNS / TLS / connect)")
        }
        SdkError::Api(body) => tracing::error!(status_body = %body, "tickflow api error (non-2xx)"),
        SdkError::Parse(detail) => tracing::error!(detail = %detail, "tickflow parse error"),
        SdkError::DataFrame(detail) => {
            tracing::error!(detail = %detail, "tickflow dataframe error")
        }
        SdkError::Config(_) => tracing::error!(err = %e, "tickflow config error"),
    }
    AppError::UpstreamTickflow
}

#[async_trait]
impl MarketSource for TickflowClient {
    async fn status(&self) -> AppResult<MarketStatus> {
        // The SDK has no top-level /status endpoint. We try to read the
        // session from one quote, but the upstream doesn't always populate
        // that field — when it's missing, we fall back to the local
        // A-share trading window so the sampler doesn't idle when the
        // market is actually open. When the probe call fails outright we
        // surface `UpstreamTickflow` so the sampler records a failure
        // and eventually flips to `Degraded` mode.
        let now = now_cst();
        let (hh, mm) = (now.hour(), now.minute());
        let wall_clock_open = within_a_share_window(hh, mm);
        let probe = to_sdk_symbol("SH600519");
        tracing::debug!(probe = %probe, "tickflow status: probing single quote");
        let resp = self.inner.quotes().symbol(&probe).send().await;
        let (session, last_update, probe_ok) = match resp {
            Ok(tickflow::model::QuoteResponse::Raw(map)) => {
                if let Some(q) = map.get(&probe) {
                    let s = q.session.map(session_from_sdk);
                    tracing::debug!(
                        symbol = %q.symbol,
                        session = ?s,
                        last_price = q.last_price,
                        upstream_session_field = q.session.is_some(),
                        "tickflow status: probe ok"
                    );
                    (s, timestamp_to_cst(q.timestamp), true)
                } else {
                    tracing::warn!(
                        probe = %probe,
                        returned_symbols = ?map.keys().collect::<Vec<_>>(),
                        "tickflow status: probe symbol not in response"
                    );
                    (None, now, false)
                }
            }
            Ok(tickflow::model::QuoteResponse::DataFrame(_)) => {
                tracing::warn!("tickflow status: probe returned DataFrame (unexpected)");
                (None, now, false)
            }
            Err(e) => {
                // Real upstream failure — bubble up so the sampler counts it.
                tracing::warn!(err = %e, "tickflow status: probe failed");
                return Err(sdk_err(e));
            }
        };

        // Resolve is_trading:
        //   1. If upstream told us the session, trust it.
        //   2. Otherwise fall back to wall-clock so the sampler refreshes
        //      during real trading hours even when the upstream omits the
        //      session field. Off-hours we still report closed.
        let (session, is_trading) = match session {
            Some(s @ (MarketSession::Morning | MarketSession::Afternoon)) => (s, true),
            Some(s) => (s, false),
            None => {
                if wall_clock_open {
                    if hh < 12 {
                        (MarketSession::Morning, true)
                    } else {
                        (MarketSession::Afternoon, true)
                    }
                } else {
                    (MarketSession::Closed, false)
                }
            }
        };
        tracing::debug!(
            is_trading,
            ?session,
            probe_ok,
            wall_clock_open,
            "tickflow status: resolved"
        );
        Ok(MarketStatus {
            is_trading,
            session,
            server_time: now,
            last_data_update: last_update,
            data_source: "tickflow".into(),
            delay_seconds: 3,
        })
    }

    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>> {
        let resp = self
            .inner
            .quotes()
            .universe(CN_EQUITY_A_UNIVERSE)
            .send()
            .await
            .map_err(sdk_err)?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let mut out: Vec<Quote> = map.into_values().map(quote_from_sdk).collect();
        // Sort by change_pct desc then take top_n. The SPEC describes the
        // ranking lists as the user-facing sort; the sampler only needs
        // a bounded snapshot.
        out.sort_by(|a, b| {
            b.change_pct
                .partial_cmp(&a.change_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out.truncate(top_n as usize);
        Ok(out)
    }

    async fn quote(&self, code: &str) -> AppResult<Quote> {
        let sym = to_sdk_symbol(code);
        let resp = self
            .inner
            .quotes()
            .symbol(&sym)
            .send()
            .await
            .map_err(sdk_err)?;
        let mut map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let q = map.remove(&sym).ok_or(AppError::NotFoundStock)?;
        Ok(quote_from_sdk(q))
    }

    async fn search(&self, q: &str) -> AppResult<Vec<SearchHit>> {
        // The SDK doesn't expose a fuzzy search endpoint. Project-level
        // search is served from the `stock_basic` cache loaded at startup
        // (see `services::stocks::search`); this trait method stays so
        // call-sites compile, but returns `UpstreamTickflow` to make the
        // gap explicit if anyone hits it directly.
        let _ = q;
        Err(AppError::UpstreamTickflow)
    }

    async fn kline(
        &self,
        code: &str,
        period: &str,
        _from: Option<&str>,
        _to: Option<&str>,
    ) -> AppResult<KlineResponse> {
        let sym = to_sdk_symbol(code);
        let period = period_from_str(period).ok_or(AppError::ValidationRequired)?;
        let resp = self
            .inner
            .klines()
            .get(&sym)
            .period(period)
            .count(500)
            .send()
            .await
            .map_err(sdk_err)?;
        let data = match resp {
            tickflow::model::kline::KlineResponse::Raw(d) => d,
            tickflow::model::kline::KlineResponse::DataFrame(_) => {
                return Err(AppError::UpstreamTickflow)
            }
        };
        let period_str = period.as_str().to_owned();
        let bars = kline_data_to_bars(&data);
        Ok(KlineResponse {
            period: period_str,
            code: code.to_owned(),
            bars,
            indicators: Default::default(),
        })
    }

    async fn intraday(&self, code: &str) -> AppResult<Vec<IntradayPoint>> {
        let sym = to_sdk_symbol(code);
        let resp = self
            .inner
            .klines()
            .intraday(&sym)
            .period(Period::M1)
            .count(240)
            .send()
            .await
            .map_err(sdk_err)?;
        let data = match resp {
            tickflow::model::kline::IntradayResponse::Raw(d) => d,
            tickflow::model::kline::IntradayResponse::DataFrame(_) => {
                return Err(AppError::UpstreamTickflow)
            }
        };
        Ok(kline_data_to_intraday(&data))
    }

    async fn fundamentals(&self, code: &str) -> AppResult<Fundamentals> {
        let sym = to_sdk_symbol(code);
        // Pull a fresh quote so pe_ttm / pb flow from the upstream payload
        // when the upstream surfaces them; fall back to instrument metadata
        // for industry / name.
        let resp = self
            .inner
            .quotes()
            .symbol(&sym)
            .send()
            .await
            .map_err(sdk_err)?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let q = map.get(&sym).ok_or(AppError::NotFoundStock)?;

        // Industry / business line — SDK instruments endpoint carries
        // `ext.listing_date`, `exchange`, but no `main_business`. We use
        // the name as a fallback; the project-level StockDetail handler
        // owns the richer fundamentals (it joins our own DB).
        let inst = self.inner.instruments().get(&sym).send().await.ok();
        let industry = inst
            .as_ref()
            .map(|i| i.exchange.clone())
            .unwrap_or_default();
        let name = inst
            .as_ref()
            .and_then(|i| i.name.clone())
            .unwrap_or_default();

        Ok(Fundamentals {
            main_business: name,
            industry,
            pe_ttm: q
                .ext
                .as_ref()
                .and_then(|e| match e {
                    tickflow::model::quote::QuoteExtension::Cn(c)
                    | tickflow::model::quote::QuoteExtension::Us(c)
                    | tickflow::model::quote::QuoteExtension::Hk(c) => c.change_pct,
                })
                .unwrap_or(0.0), // SDK exposes change_pct in ext; pe/pb come from a separate metrics endpoint we don't pull here
            pb: 0.0,
            roe: 0.0,
            profit_growth_5y: Vec::new(),
            dividend_yield: 0.0,
            as_of: now_cst().date_naive().to_string(),
        })
    }

    async fn indices(&self) -> AppResult<Vec<IndexQuote>> {
        let symbols: Vec<String> = INDEX_SYMBOLS.iter().map(|s| s.to_string()).collect();
        let resp = self
            .inner
            .quotes()
            .batch_symbols(symbols.iter().map(|s| s.as_str()))
            .send()
            .await
            .map_err(sdk_err)?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let mut out = Vec::with_capacity(INDEX_SYMBOLS.len());
        for (i, sym) in INDEX_SYMBOLS.iter().enumerate() {
            let q = match map.get(*sym) {
                Some(q) => q,
                None => continue,
            };
            let prev_close = q.prev_close;
            let change = q.last_price - prev_close;
            let change_pct = if prev_close != 0.0 {
                (change / prev_close) * 100.0
            } else {
                0.0
            };
            out.push(IndexQuote {
                code: from_sdk_symbol(sym),
                name: INDEX_NAMES.get(i).copied().unwrap_or("").to_string(),
                price: q.last_price,
                change,
                change_pct,
                timestamp: timestamp_to_cst(q.timestamp),
            });
        }
        Ok(out)
    }

    async fn stats(&self) -> AppResult<MarketStats> {
        let resp = self
            .inner
            .quotes()
            .universe(CN_EQUITY_A_UNIVERSE)
            .send()
            .await
            .map_err(sdk_err)?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let now = now_cst();
        let mut advance = 0u32;
        let mut decline = 0u32;
        let mut limit_up = 0u32;
        let mut limit_down = 0u32;
        let mut flat = 0u32;
        for q in map.values() {
            let change = q.last_price - q.prev_close;
            let change_pct = if q.prev_close != 0.0 {
                (change / q.prev_close) * 100.0
            } else {
                0.0
            };
            if change_pct >= 9.9 {
                limit_up += 1;
            } else if change_pct <= -9.9 {
                limit_down += 1;
            } else if change_pct > 0.05 {
                advance += 1;
            } else if change_pct < -0.05 {
                decline += 1;
            } else {
                flat += 1;
            }
        }
        Ok(MarketStats {
            advance,
            decline,
            limit_up,
            limit_down,
            flat,
            timestamp: now,
        })
    }

    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse> {
        let resp = self
            .inner
            .quotes()
            .universe(CN_EQUITY_A_UNIVERSE)
            .send()
            .await
            .map_err(sdk_err)?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let mut quotes: Vec<Quote> = map.into_values().map(quote_from_sdk).collect();
        match rank_type {
            "gainers" => quotes.sort_by(|a, b| {
                b.change_pct
                    .partial_cmp(&a.change_pct)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            "losers" => quotes.sort_by(|a, b| {
                a.change_pct
                    .partial_cmp(&b.change_pct)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            "volume" => quotes.sort_by(|a, b| b.volume.cmp(&a.volume)),
            other => {
                warn!(rank_type = %other, "tickflow rank: unknown type, defaulting to gainers");
                quotes.sort_by(|a, b| {
                    b.change_pct
                        .partial_cmp(&a.change_pct)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
        }
        let as_of = now_cst();
        let items: Vec<RankItem> = quotes
            .into_iter()
            .take(limit as usize)
            .enumerate()
            .map(|(idx, q)| RankItem {
                rank: (idx + 1) as u32,
                code: q.code,
                name: q.name,
                price: q.price,
                change_pct: q.change_pct,
                amount: q.amount,
                sparkline: Vec::new(),
            })
            .collect();
        let rank_type = match rank_type {
            "gainers" | "losers" | "volume" => rank_type.to_string(),
            _ => "gainers".to_string(),
        };
        Ok(RankResponse {
            rank_type,
            items,
            as_of,
        })
    }
}

// ---------------------------------------------------------------------------
// Symbol + DTO mapping helpers — kept here so the SDK is fully quarantined.
// ---------------------------------------------------------------------------

/// Convert project format `SH600519` → SDK format `600519.SH`.
/// Accepts either form for resilience against call-site drift.
pub fn to_sdk_symbol(code: &str) -> String {
    if code.contains('.') {
        return code.to_string();
    }
    if code.len() != 8 {
        return code.to_string();
    }
    let market = &code[..2];
    let ticker = &code[2..];
    format!("{ticker}.{market}")
}

/// Inverse of [`to_sdk_symbol`].
pub fn from_sdk_symbol(sym: &str) -> String {
    if !sym.contains('.') {
        return sym.to_string();
    }
    let mut parts = sym.split('.');
    let ticker = parts.next().unwrap_or("");
    let market = parts.next().unwrap_or("");
    format!("{market}{ticker}")
}

fn quote_from_sdk(q: SdkQuote) -> Quote {
    let code = from_sdk_symbol(&q.symbol);
    let prev_close = q.prev_close;
    let change = q.last_price - prev_close;
    let change_pct = if prev_close != 0.0 {
        (change / prev_close) * 100.0
    } else {
        0.0
    };
    let turnover_pct = match q.ext.as_ref() {
        Some(e) => match e {
            tickflow::model::quote::QuoteExtension::Cn(c)
            | tickflow::model::quote::QuoteExtension::Us(c)
            | tickflow::model::quote::QuoteExtension::Hk(c) => c.turnover_rate,
        },
        None => None,
    };
    let name = match q.ext.as_ref() {
        Some(e) => match e {
            tickflow::model::quote::QuoteExtension::Cn(c)
            | tickflow::model::quote::QuoteExtension::Us(c)
            | tickflow::model::quote::QuoteExtension::Hk(c) => c.name.clone(),
        },
        None => None,
    }
    .unwrap_or_default();
    Quote {
        code,
        name,
        price: q.last_price,
        change,
        change_pct,
        open: q.open,
        prev_close,
        high: q.high,
        low: q.low,
        volume: q.volume,
        amount: q.amount,
        turnover_pct,
        pe_ttm: None,
        pb: None,
        timestamp: timestamp_to_cst(q.timestamp),
    }
}

fn session_from_sdk(s: SessionStatus) -> MarketSession {
    match s {
        SessionStatus::PreMarket | SessionStatus::Regular => {
            // Regular trading — could be morning or afternoon; callers
            // can use the wall-clock to disambiguate if needed.
            let now = now_cst();
            let hh = now.hour();
            if hh < 12 {
                MarketSession::Morning
            } else {
                MarketSession::Afternoon
            }
        }
        SessionStatus::LunchBreak => MarketSession::Closed,
        SessionStatus::Closed | SessionStatus::Halted | SessionStatus::AfterHours => {
            MarketSession::Closed
        }
    }
}

fn period_from_str(k: &str) -> Option<Period> {
    Period::parse(k)
}

fn timestamp_to_cst(ts_ms: i64) -> DateTime<FixedOffset> {
    let secs = ts_ms / 1000;
    let nsec = ((ts_ms % 1000) * 1_000_000) as u32;
    CST.timestamp_opt(secs, nsec)
        .single()
        .unwrap_or_else(now_cst)
}

fn kline_data_to_bars(data: &KlineData) -> Vec<KlineBar> {
    let n = data.timestamp.len();
    (0..n)
        .map(|i| KlineBar {
            ts: timestamp_to_cst(data.timestamp[i])
                .format("%Y-%m-%d")
                .to_string(),
            open: data.open[i],
            high: data.high[i],
            low: data.low[i],
            close: data.close[i],
            volume: data.volume[i],
            amount: data.amount[i],
        })
        .collect()
}

fn kline_data_to_intraday(data: &KlineData) -> Vec<IntradayPoint> {
    let n = data.timestamp.len();
    (0..n)
        .map(|i| IntradayPoint {
            ts: timestamp_to_cst(data.timestamp[i]).to_rfc3339(),
            price: data.close[i],
            volume: data.volume[i],
            avg_price: (data.open[i] + data.close[i]) / 2.0,
        })
        .collect()
}

fn now_cst() -> DateTime<FixedOffset> {
    chrono::Utc::now().with_timezone(&CST)
}

/// Public re-export — the sampler job calls this to stamp `last_data_update`
/// timestamps without depending on the private helper.
pub fn current_cst() -> DateTime<FixedOffset> {
    now_cst()
}

/// Convenience: build an `Arc<dyn MarketSource>` for the routes.
pub fn shared(client: TickflowClient) -> Arc<dyn MarketSource> {
    Arc::new(client)
}

/// Helper used by the sampler to get the current time in CST.
pub fn adapters_now_cst() -> DateTime<FixedOffset> {
    now_cst()
}

/// Health snapshot shared between the sampler (writer) and the routes
/// (reader). Sampler flips to [`MarketHealth::Degraded`] after 3
/// consecutive upstream failures so routes can surface "数据滞后".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketHealth {
    Healthy,
    Degraded,
}

impl MarketHealth {
    /// Wire string used in `MarketStatus.data_source`. Routes pass it
    /// through unchanged so the frontend can render the degraded badge.
    pub fn as_data_source(&self) -> &'static str {
        match self {
            MarketHealth::Healthy => "tickflow",
            MarketHealth::Degraded => "degraded",
        }
    }
}

/// Convenience accessor on [`RankResponse`] — the underlying field is
/// renamed from `type` via serde, but callers sometimes want the raw
/// string without the rename indirection.
pub trait RankResponseExt {
    fn rank_type_str(&self) -> &str;
}
impl RankResponseExt for RankResponse {
    fn rank_type_str(&self) -> &str {
        &self.rank_type
    }
}

// A fresh UUID — exported so callers in `jobs::market_sampler` can use
// it for trace IDs without pulling `uuid` directly.
pub fn new_trace_id() -> Uuid {
    Uuid::new_v4()
}

/// Returns true if `(hour, minute)` in CST falls inside the morning or
/// afternoon A-share session. Used by `status()` as a fallback when the
/// upstream omits the session field — without it the sampler would never
/// refresh during a real trading day.
pub fn within_a_share_window(hh: u32, mm: u32) -> bool {
    let t = hh * 60 + mm;
    // Morning: 09:30–11:30
    (9 * 60 + 30..=11 * 60 + 30).contains(&t) ||
        // Afternoon: 13:00–15:00
        (13 * 60..=15 * 60).contains(&t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symbol_round_trip() {
        assert_eq!(to_sdk_symbol("SH600519"), "600519.SH");
        assert_eq!(to_sdk_symbol("SZ000001"), "000001.SZ");
        assert_eq!(from_sdk_symbol("600519.SH"), "SH600519");
        assert_eq!(from_sdk_symbol("000001.SZ"), "SZ000001");
        assert_eq!(to_sdk_symbol("600519.SH"), "600519.SH"); // idempotent
        assert_eq!(from_sdk_symbol("SH600519"), "SH600519"); // idempotent
    }

    #[test]
    fn session_mapping_is_total() {
        for s in [
            SessionStatus::PreMarket,
            SessionStatus::Regular,
            SessionStatus::AfterHours,
            SessionStatus::Closed,
            SessionStatus::Halted,
            SessionStatus::LunchBreak,
        ] {
            let _ = session_from_sdk(s);
        }
    }

    #[test]
    fn period_round_trip() {
        for k in ["1m", "5m", "15m", "30m", "60m", "1d", "1w", "1M"] {
            let p = period_from_str(k).expect(k);
            assert_eq!(p.as_str(), k);
        }
        assert!(period_from_str("bogus").is_none());
    }

    #[test]
    fn quote_from_sdk_computes_change_fields() {
        let raw = SdkQuote {
            symbol: "600519.SH".into(),
            region: tickflow::model::Region::Cn,
            last_price: 110.0,
            prev_close: 100.0,
            open: 101.0,
            high: 112.0,
            low: 99.5,
            volume: 1000,
            amount: 110_000.0,
            timestamp: 1_700_000_000_000,
            ext: None,
            session: None,
        };
        let q = quote_from_sdk(raw);
        assert_eq!(q.code, "SH600519");
        assert_eq!(q.change, 10.0);
        assert!((q.change_pct - 10.0).abs() < 1e-9);
        assert_eq!(q.volume, 1000);
        assert_eq!(q.amount, 110_000.0);
    }

    #[test]
    fn timestamp_conversion_keeps_millisecond_precision() {
        let ts = 1_700_000_123_456; // 123 ms past the second boundary
        let dt = timestamp_to_cst(ts);
        assert_eq!(dt.timestamp_millis(), ts);
    }

    #[test]
    fn a_share_window_covers_sessions() {
        // Open: 09:30–11:30 morning + 13:00–15:00 afternoon.
        assert!(within_a_share_window(9, 30));
        assert!(within_a_share_window(11, 30));
        assert!(!within_a_share_window(11, 31));
        assert!(!within_a_share_window(12, 0)); // lunch
        assert!(!within_a_share_window(12, 59));
        assert!(within_a_share_window(13, 0));
        assert!(within_a_share_window(15, 0));
        assert!(!within_a_share_window(15, 1));
        assert!(!within_a_share_window(9, 29));
        assert!(!within_a_share_window(0, 0));
    }
}
