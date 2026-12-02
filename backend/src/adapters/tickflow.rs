//! TickFlow 行情数据适配器,基于官方 [`tickflow`] Rust SDK
//! (`https://github.com/tutu702/tickflow-sdk-rs`)。
//!
//! 本模块保留 [`MarketSource`] trait,使得 `services::market`、
//! `services::stocks`、`jobs::market_sampler` 等调用方不需要改动。
//!
//! 映射职责(都封装在此文件,不外泄给调用方):
//!
//! * Symbol 格式:本项目用 `SH600519` / `SZ000001`,SDK 用
//!   `600519.SH` / `000001.SZ`,由 [`to_sdk_symbol`] / [`from_sdk_symbol`]
//!   双向桥接。
//! * 报价 / 会话结构:SDK `tickflow::model::Quote` 与 `SessionStatus`
//!   通过 [`quote_from_sdk`] / [`session_from_sdk`] 转为本项目
//!   `models::market` 类型。
//! * SDK 未直接暴露的方法(`status`、`indices`、`stats`、`rank`)
//!   由 SDK 已暴露的原语推导得到 — 详见各方法的 doc comment。
//!
//! 可靠性:
//! * 所有上游失败统一映射为 [`AppError::UpstreamTickflow`] (502)。
//! * SDK 自带重试与超时,调用方错误形态不变。
//! * 连续 3 次采样失败,sampler 把 [`AtomicMarketHealth`] 翻成
//! `Degraded`,市场路由可据此显示"数据滞后"。

use std::collections::HashMap;
use std::future::Future;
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
    Board, DailyBarRow, Financials, IndexQuote, InstrumentInfo, IntradayPoint, KlineBar,
    KlineResponse, MarketSession, MarketStats, MarketStatus, Quote, RankItem, RankResponse, CST,
};

/// Single tickflow HTTP timeout — kept tight (8s) so a hung upstream
/// doesn't pile up sampler retries.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

/// Backoff before the single retry of a transient upstream failure.
const RETRY_BACKOFF: Duration = Duration::from_millis(200);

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

/// Provider-agnostic market data interface.
#[async_trait]
pub trait MarketSource: Send + Sync + 'static {
    async fn status(&self) -> AppResult<MarketStatus>;
    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>>;
    async fn quote(&self, code: &str) -> AppResult<Quote>;

    /// Fetch quotes for an explicit set of symbols in one upstream call.
    ///
    /// The sampler only keeps the market's top movers in the in-memory
    /// cache, so a watchlist holding ordinary stocks would otherwise
    /// never see a price. This is the escape hatch: one batched request
    /// for exactly the symbols the caller needs.
    ///
    /// Symbols may be given in either format (`SZ300433` or
    /// `300433.SZ`); the returned quotes always carry the project format
    /// (`code` = `SZ300433`).
    async fn quotes_batch(&self, symbols: &[String]) -> AppResult<Vec<Quote>>;
    async fn kline(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<KlineResponse>;
    async fn intraday(&self, code: &str) -> AppResult<Vec<IntradayPoint>>;

    /// Minute bars of one past trading day — `date` is `YYYY-MM-DD` in CST.
    ///
    /// The live intraday endpoint only serves the current session, so the
    /// historical bars come from the minute K-line endpoint with a day
    /// range. Sources that cannot serve history return an empty list.
    async fn intraday_on(&self, _code: &str, _date: &str) -> AppResult<Vec<IntradayPoint>> {
        Ok(Vec::new())
    }
    /// The financial statements of an instrument.
    ///
    /// The upstream splits them into five statements; the ratios live in
    /// the metrics record, the revenue and profit in the income
    /// statement. The price is not part of the payload — the service
    /// folds it in.
    async fn financials(&self, code: &str) -> AppResult<Financials>;
    async fn indices(&self) -> AppResult<Vec<IndexQuote>>;
    async fn stats(&self) -> AppResult<MarketStats>;
    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse>;

    /// The board (板块) classification with the constituents of every
    /// board — the upstream publishes the 申万 industries as universes.
    async fn board_constituents(&self) -> AppResult<Vec<Board>> {
        Ok(Vec::new())
    }

    /// The change of every stock in the market — `symbol → (name, %)`.
    async fn market_changes(&self) -> AppResult<HashMap<String, (String, f64)>> {
        Ok(HashMap::new())
    }

    /// Free-float share count of an instrument.
    ///
    /// The key level analysis turns the daily volume into a turnover rate
    /// with it, which is what drives the chip distribution decay. Sources
    /// that don't publish it return `None` — the analysis then falls back
    /// to a plain volume profile.
    async fn float_shares(&self, _code: &str) -> Option<f64> {
        None
    }

    /// Every instrument of the market universe with its latest quote.
    ///
    /// The strategy engine needs the whole universe in one shot — the
    /// bounded snapshot is not enough.
    async fn universe_quotes(&self) -> AppResult<Vec<Quote>> {
        self.snapshot(u32::MAX).await
    }

    /// Daily bars of several instruments in one upstream call.
    ///
    /// `count` is the number of bars per instrument, most recent last.
    async fn daily_bars_batch(
        &self,
        _symbols: &[String],
        _count: u32,
    ) -> AppResult<Vec<DailyBarRow>> {
        Ok(Vec::new())
    }

    /// The static facts of several instruments in one upstream call.
    async fn instruments_batch(&self, _symbols: &[String]) -> AppResult<Vec<InstrumentInfo>> {
        Ok(Vec::new())
    }
}

/// How many universe ids one batch request carries.
const UNIVERSE_BATCH_SIZE: usize = 100;

/// The upstream's batch universe request.
#[derive(Debug, serde::Serialize)]
struct BatchUniversesRequest {
    ids: Vec<String>,
}

/// The upstream answers the batch request with a map keyed by the id.
#[derive(Debug, serde::Deserialize)]
struct BatchUniversesResponse {
    data: HashMap<String, RawUniverse>,
}

#[derive(Debug, serde::Deserialize)]
struct RawUniverse {
    id: String,
    name: String,
    #[serde(default)]
    symbols: Vec<String>,
}

impl From<RawUniverse> for Board {
    fn from(raw: RawUniverse) -> Self {
        // The constituents come in the upstream's format (`002891.SZ`) —
        // the project format (`SZ002891`) is what the quotes are keyed by.
        let symbols = raw.symbols.iter().map(|s| from_sdk_symbol(s)).collect();
        // The upstream names the boards `SW1基础化工` — the level prefix
        // is redundant once the level is a field of its own.
        let level = raw
            .id
            .strip_prefix("CN_Equity_")
            .and_then(|rest| rest.split('_').next())
            .unwrap_or("")
            .to_string();
        let name = raw
            .name
            .strip_prefix(&format!("{level}"))
            .unwrap_or(&raw.name)
            .to_string();
        Board {
            id: raw.id,
            name,
            level,
            symbols,
        }
    }
}

/// Mirrors of the upstream's financial records.
///
/// The SDK keeps the record fields private, so the payload is read back
/// through JSON. The field names match the upstream's.
#[derive(Debug, Clone, serde::Deserialize)]
struct RawMetrics {
    period_end: Option<String>,
    announce_date: Option<String>,
    eps_basic: Option<f64>,
    bps: Option<f64>,
    ocfps: Option<f64>,
    roe: Option<f64>,
    roa: Option<f64>,
    gross_margin: Option<f64>,
    net_margin: Option<f64>,
    revenue_yoy: Option<f64>,
    net_income_yoy: Option<f64>,
    debt_to_asset_ratio: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawIncome {
    period_end: Option<String>,
    announce_date: Option<String>,
    revenue: Option<f64>,
    net_income: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawBalance {
    total_assets: Option<f64>,
    total_liabilities: Option<f64>,
    total_equity: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawCash {
    net_operating_cash_flow: Option<f64>,
    capex: Option<f64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct RawShares {
    total_shares: Option<f64>,
    float_shares: Option<f64>,
}

/// The latest record of a financial statement, as JSON.
fn latest_json<T: serde::Serialize>(
    resp: Option<tickflow::resources::financials::FinancialResponse<T>>,
) -> Option<serde_json::Value> {
    let map = match resp? {
        tickflow::resources::financials::FinancialResponse::Raw(m) => m,
        tickflow::resources::financials::FinancialResponse::DataFrame(_) => return None,
    };
    let mut records: Vec<serde_json::Value> = map
        .into_values()
        .flatten()
        .filter_map(|r| serde_json::to_value(r).ok())
        .collect();
    records.sort_by_key(|v| {
        v.get("period_end")
            .and_then(|p| p.as_str())
            .unwrap_or_default()
            .to_string()
    });
    records.pop()
}

/// Concrete adapter over the [`tickflow`] SDK.
///
/// `Arc<TickFlow>` because the SDK's `TickFlow` is internally cheap to
/// share (everything in it is `Arc`'d) but we want trait-object safety.
#[derive(Clone)]
pub struct TickflowClient {
    inner: Arc<TickFlow>,
    /// A second client without the proxy — the fallback for when the
    /// proxy turns out to be broken (it accepts the connection but cannot
    /// reach the upstream).
    direct: Option<Arc<TickFlow>>,
    /// Set once the proxied client failed — later calls skip the proxy.
    proxy_broken: Arc<std::sync::atomic::AtomicBool>,
}

impl TickflowClient {
    /// Build a real client pointed at `api.tickflow.org` (or whatever
    /// `base_url` overrides to) using the provided API key.
    pub fn new(base_url: impl AsRef<str>, api_key: Option<String>) -> AppResult<Self> {
        Self::new_with_proxy(base_url, api_key, None)
    }

    /// Build a real client, optionally forcing an HTTP(S) proxy.
    ///
    /// The tickflow SDK builds its own `reqwest::Client` internally and
    /// exposes no proxy knob, so the only way to steer it is through the
    /// process environment: `reqwest` snapshots `HTTP_PROXY` /
    /// `HTTPS_PROXY` when the client is built (`ClientBuilder::build` pushes
    /// `ProxyMatcher::system()`). We therefore export the proxy *for the
    /// duration of the build* and restore the previous values afterwards —
    /// see [`build_with_proxy`].
    ///
    /// Why this matters: from a mainland-China network the direct route to
    /// `api.tickflow.org` (Cloudflare edge) intermittently stalls for tens
    /// of seconds — the request times out and surfaces as
    /// `network error ... sending request for url (...)`. Measured on the
    /// direct route: ~10% of requests blew through the 8s timeout, and
    /// successful ones ranged from 0.34s to 5.7s. The same requests through
    /// a local HTTP proxy completed in 0.23–1.2s with zero failures.
    ///
    /// Note: `no_proxy` still applies — if the upstream host is listed
    /// there, the proxy is bypassed regardless of this setting.
    pub fn new_with_proxy(
        base_url: impl AsRef<str>,
        api_key: Option<String>,
        proxy: Option<&str>,
    ) -> AppResult<Self> {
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
        let inner = build_with_proxy(proxy, || {
            let mut builder = TickFlow::builder()
                .api_key(&api_key)
                .timeout(REQUEST_TIMEOUT);
            builder = builder.base_url(&base_url);
            builder.build()
        })
        .map_err(|e| {
            tracing::error!(
                base_url = %base_url,
                err = %e,
                "tickflow client build failed"
            );
            sdk_err(e)
        })?;
        // The direct client — used when the proxy turns out to be broken.
        // It is built with the proxy environment cleared, so it really
        // talks to the upstream directly.
        let direct = match proxy {
            Some(p) if !p.trim().is_empty() => {
                let direct = build_without_proxy(|| {
                    let mut builder = TickFlow::builder()
                        .api_key(&api_key)
                        .timeout(REQUEST_TIMEOUT);
                    builder = builder.base_url(&base_url);
                    builder.build()
                })
                .ok()
                .map(Arc::new);
                if direct.is_none() {
                    tracing::warn!("tickflow: the direct fallback client could not be built");
                }
                direct
            }
            _ => None,
        };

        Ok(Self {
            inner: Arc::new(inner),
            direct,
            proxy_broken: Arc::new(std::sync::atomic::AtomicBool::new(false)),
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
            direct: None,
            proxy_broken: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    // (single TickFlow builder call ends with `.build()` → TickFlow; no other
    // helpers needed at construction time.)
    /// Run an upstream call — over the proxy, and over a direct
    /// connection when the proxy turns out to be broken.
    ///
    /// The proxy is a local helper process: it can accept the connection
    /// and still fail to reach the upstream (a dead upstream route shows
    /// up as `unexpected EOF`). Without the fallback every quote in the
    /// app would fail while a plain direct request would have worked.
    ///
    /// Once the proxy has failed, the direct client is used from then on —
    /// the broken proxy is not tried again.
    async fn call<F, Fut, T>(&self, op: &'static str, f: F) -> AppResult<T>
    where
        F: Fn(Arc<TickFlow>) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        self.call_sdk(op, f).await.map_err(sdk_err)
    }

    /// The same call path as [`Self::call`], but the SDK error survives so
    /// the caller can report *why* the upstream refused.
    async fn call_sdk<F, Fut, T>(&self, op: &'static str, f: F) -> Result<T, SdkError>
    where
        F: Fn(Arc<TickFlow>) -> Fut,
        Fut: Future<Output = Result<T, SdkError>>,
    {
        use std::sync::atomic::Ordering;

        let direct = self.direct.clone();
        let client = if self.proxy_broken.load(Ordering::Relaxed) {
            direct.clone().unwrap_or_else(|| self.inner.clone())
        } else {
            self.inner.clone()
        };

        match with_retry(op, || f(client.clone())).await {
            Ok(v) => Ok(v),
            Err(e) => {
                let Some(direct) = direct else { return Err(e) };
                if !is_transient(&e) {
                    return Err(e);
                }
                tracing::warn!(
                    op,
                    err = %e,
                    cause = %match &e {
                        SdkError::Network(re) => error_chain(re),
                        _ => String::new(),
                    },
                    "tickflow: the proxied upstream failed — retrying over a direct connection"
                );
                self.proxy_broken.store(true, Ordering::Relaxed);
                // A single attempt over the direct route — it is the last
                // resort, so it must not double the latency.
                f(direct).await
            }
        }
    }
}

fn build_with_proxy(
    proxy: Option<&str>,
    build: impl FnOnce() -> Result<TickFlow, SdkError>,
) -> Result<TickFlow, SdkError> {
    const KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    let Some(proxy) = proxy.map(str::trim).filter(|p| !p.is_empty()) else {
        // No proxy configured — build the client *without* the proxy
        // variables. The upstream client follows `TICKFLOW_PROXY` only; it
        // never inherits the shell's `HTTP_PROXY` / `HTTPS_PROXY`, which
        // may point at a local proxy that is down (or routed elsewhere).
        return build_without_proxy(build);
    };
    // A proxy that is not listening would fail *every* upstream call with
    // a connect error — the whole app would look like the market data is
    // broken. The direct route is slower but works, so fall back to it.
    if !proxy_reachable(proxy) {
        tracing::warn!(
            proxy = %proxy,
            "tickflow: the proxy is not reachable — using a direct connection instead"
        );
        return build();
    }
    let saved: Vec<(&str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    for key in KEYS {
        std::env::set_var(key, proxy);
    }
    tracing::info!(proxy = %proxy, "tickflow: using HTTP(S) proxy for the upstream");
    let out = build();
    for (key, value) in saved {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
    out
}

/// Build a client that never goes through a proxy.
///
/// The process environment usually carries `HTTP_PROXY` / `HTTPS_PROXY`
/// (the shell exports them), and reqwest picks them up when the client is
/// built — so the fallback client has to have them cleared, otherwise it
/// would take the very same broken route.
fn build_without_proxy(
    build: impl FnOnce() -> Result<TickFlow, SdkError>,
) -> Result<TickFlow, SdkError> {
    const KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    let saved: Vec<(&str, Option<String>)> =
        KEYS.iter().map(|k| (*k, std::env::var(k).ok())).collect();
    for key in KEYS {
        std::env::remove_var(key);
    }
    let out = build();
    for (key, value) in saved {
        match value {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
    out
}

/// Whether the proxy accepts connections.
///
/// The check is a plain TCP connect — the HTTP handshake is the upstream's
/// business, we only need to know that something is listening. A proxy
/// that listens but cannot reach the upstream is caught later by the
/// runtime failover in [`TickflowClient::call`].
fn proxy_reachable(proxy: &str) -> bool {
    use std::net::ToSocketAddrs;

    let rest = proxy
        .strip_prefix("http://")
        .or_else(|| proxy.strip_prefix("https://"))
        .unwrap_or(proxy);
    let rest = rest.split('/').next().unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().unwrap_or(8080)),
        None => (rest, 8080),
    };
    let Ok(mut addrs) = format!("{host}:{port}").to_socket_addrs() else {
        return false;
    };
    match addrs.next() {
        Some(addr) => {
            std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
        }
        None => false,
    }
}

/// Flatten an error's `source` chain into a single line.
///
/// `reqwest::Error`'s `Display` is famously terse — "error sending request
/// for url (...)" — and it hides whether the request timed out, failed DNS,
/// or was refused. The real cause only lives in the source chain, so we
/// walk it explicitly.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(s) = cur {
        parts.push(s.to_string());
        cur = s.source();
    }
    parts.join(" <- ")
}

/// True for failures that are worth a second attempt — transport-level
/// hiccups (timeout, connection reset) rather than a rejected request.
fn is_transient(e: &SdkError) -> bool {
    matches!(e, SdkError::Network(_))
}

/// Run an upstream call, retrying once on a transient transport failure.
///
/// The tickflow SDK advertises a `max_retries` knob in its config but never
/// wires it into the HTTP layer, so a single stalled connection surfaces to
/// the caller immediately. One retry with a short backoff absorbs the
/// "connected, then went silent" pattern the direct route shows.
async fn with_retry<F, Fut, T>(op: &'static str, mut call: F) -> Result<T, SdkError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, SdkError>>,
{
    match call().await {
        Ok(v) => Ok(v),
        Err(first) => {
            if !is_transient(&first) {
                return Err(first);
            }
            tracing::warn!(
                op,
                err = %first,
                cause = %match &first {
                    SdkError::Network(e) => error_chain(e),
                    _ => String::new(),
                },
                "tickflow: transient upstream failure, retrying once"
            );
            tokio::time::sleep(RETRY_BACKOFF).await;
            call().await
        }
    }
}

/// A short, human-readable reason for an SDK failure.
///
/// The operator sees one log line per failure — it has to say whether the
/// upstream timed out, refused the request or answered with garbage.
fn sdk_cause(e: &SdkError) -> String {
    match e {
        SdkError::Network(re) => {
            if re.is_timeout() {
                format!("请求超时（{}）", error_chain(re))
            } else if re.is_connect() {
                format!("连接失败（{}）", error_chain(re))
            } else {
                format!("网络错误（{}）", error_chain(re))
            }
        }
        SdkError::Api(body) => format!("上游返回错误：{body}"),
        SdkError::Parse(detail) => format!("响应解析失败：{detail}"),
        SdkError::DataFrame(detail) => format!("数据帧转换失败：{detail}"),
        SdkError::Config(detail) => format!("客户端配置错误：{detail}"),
    }
}

/// Bridge a `tickflow::error::Error` into our [`AppError::UpstreamTickflow`].
///
/// Logs the full SDK error (including HTTP status / body excerpt for `Api`
/// variants) so operators can debug "no market data" without attaching a
/// debugger.
fn sdk_err(e: SdkError) -> AppError {
    match &e {
        SdkError::Network(re) => {
            tracing::warn!(
                err = %e,
                cause = %error_chain(re),
                is_timeout = re.is_timeout(),
                is_connect = re.is_connect(),
                "tickflow network error (timeout / DNS / TLS / connect)"
            );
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
        let probe_ref = probe.as_str();
        let resp = match self
            .call_sdk("status.probe", |c| async move {
                c.quotes().symbol(probe_ref).send().await
            })
            .await
        {
            Ok(r) => r,
            Err(e) => {
                // Real upstream failure — bubble up so the sampler counts it.
                tracing::warn!(
                    err = %e,
                    cause = %sdk_cause(&e),
                    "tickflow status: probe failed"
                );
                return Err(sdk_err(e));
            }
        };
        let (session, last_update, probe_ok) = match resp {
            tickflow::model::QuoteResponse::Raw(map) => {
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
            tickflow::model::QuoteResponse::DataFrame(_) => {
                tracing::warn!("tickflow status: probe returned DataFrame (unexpected)");
                (None, now, false)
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
            .call("snapshot", |c| async move {
                c.quotes().universe(CN_EQUITY_A_UNIVERSE).send().await
            })
            .await?;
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
        let sym_ref = sym.as_str();
        let resp = self
            .call("quote", |c| async move {
                c.quotes().symbol(sym_ref).send().await
            })
            .await?;
        let mut map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        let q = map.remove(&sym).ok_or(AppError::NotFoundStock)?;
        Ok(quote_from_sdk(q))
    }

    async fn quotes_batch(&self, symbols: &[String]) -> AppResult<Vec<Quote>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let sdk_symbols: Vec<String> = symbols.iter().map(|s| to_sdk_symbol(s)).collect();
        let sdk_symbols_ref = &sdk_symbols;
        let resp = self
            .call("quotes_batch", |c| async move {
                c.quotes()
                    .batch_symbols(sdk_symbols_ref.iter().map(|s| s.as_str()))
                    .send()
                    .await
            })
            .await?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        Ok(map.into_values().map(quote_from_sdk).collect())
    }

    async fn kline(
        &self,
        code: &str,
        period: &str,
        _from: Option<&str>,
        _to: Option<&str>,
    ) -> AppResult<KlineResponse> {
        let sym = to_sdk_symbol(code);
        let sym_ref = sym.as_str();
        let period = period_from_str(period).ok_or(AppError::ValidationRequired)?;
        let resp = self
            .call("kline", |c| async move {
                c.klines()
                    .get(sym_ref)
                    .period(period)
                    .count(500)
                    .send()
                    .await
            })
            .await?;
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
        let sym_ref = sym.as_str();
        let resp = self
            .call("intraday", |c| async move {
                c.klines()
                    .intraday(sym_ref)
                    .period(Period::M1)
                    .count(240)
                    .send()
                    .await
            })
            .await?;
        let data = match resp {
            tickflow::model::kline::IntradayResponse::Raw(d) => d,
            tickflow::model::kline::IntradayResponse::DataFrame(_) => {
                return Err(AppError::UpstreamTickflow)
            }
        };
        Ok(kline_data_to_intraday(&data))
    }

    async fn financials(&self, code: &str) -> AppResult<Financials> {
        let sym = to_sdk_symbol(code);

        // The SDK's financial records keep their fields private, so they
        // are round-tripped through JSON into the mirrors below.
        let metrics = latest_json(
            self.inner
                .financials()
                .metrics([sym.clone()], None)
                .await
                .ok(),
        )
        .and_then(|v| serde_json::from_value::<RawMetrics>(v).ok());
        let income = latest_json(
            self.inner
                .financials()
                .income([sym.clone()], None)
                .await
                .ok(),
        )
        .and_then(|v| serde_json::from_value::<RawIncome>(v).ok());
        let balance = latest_json(
            self.inner
                .financials()
                .balance_sheet([sym.clone()], None)
                .await
                .ok(),
        )
        .and_then(|v| serde_json::from_value::<RawBalance>(v).ok());
        let cash = latest_json(
            self.inner
                .financials()
                .cash_flow([sym.clone()], None)
                .await
                .ok(),
        )
        .and_then(|v| serde_json::from_value::<RawCash>(v).ok());
        let shares = latest_json(
            self.inner
                .financials()
                .shares([sym.clone()], None)
                .await
                .ok(),
        )
        .and_then(|v| serde_json::from_value::<RawShares>(v).ok());

        // The listing date and the share counts live on the instrument.
        let inst = self.inner.instruments().get(&sym).send().await.ok();
        let (listing_date, inst_float_shares, inst_total_shares) =
            match inst.as_ref().map(|i| &i.ext) {
                Some(tickflow::model::instrument::InstrumentExt::Cn(c)) => {
                    (c.listing_date.clone(), c.float_shares, c.total_shares)
                }
                _ => (None, None, None),
            };

        Ok(Financials {
            period_end: metrics
                .as_ref()
                .and_then(|m| m.period_end.clone())
                .or_else(|| income.as_ref().and_then(|i| i.period_end.clone())),
            announce_date: metrics
                .as_ref()
                .and_then(|m| m.announce_date.clone())
                .or_else(|| income.as_ref().and_then(|i| i.announce_date.clone())),
            eps: metrics.as_ref().and_then(|m| m.eps_basic),
            bps: metrics.as_ref().and_then(|m| m.bps),
            ocfps: metrics.as_ref().and_then(|m| m.ocfps),
            roe: metrics.as_ref().and_then(|m| m.roe),
            roa: metrics.as_ref().and_then(|m| m.roa),
            gross_margin: metrics.as_ref().and_then(|m| m.gross_margin),
            net_margin: metrics.as_ref().and_then(|m| m.net_margin),
            revenue_yoy: metrics.as_ref().and_then(|m| m.revenue_yoy),
            net_income_yoy: metrics.as_ref().and_then(|m| m.net_income_yoy),
            debt_to_asset_ratio: metrics.as_ref().and_then(|m| m.debt_to_asset_ratio),
            revenue: income.as_ref().and_then(|i| i.revenue),
            net_income: income.as_ref().and_then(|i| i.net_income),
            total_assets: balance.as_ref().and_then(|b| b.total_assets),
            total_liabilities: balance.as_ref().and_then(|b| b.total_liabilities),
            total_equity: balance.as_ref().and_then(|b| b.total_equity),
            net_operating_cash_flow: cash.as_ref().and_then(|c| c.net_operating_cash_flow),
            capex: cash.as_ref().and_then(|c| c.capex),
            total_shares: shares
                .as_ref()
                .and_then(|s| s.total_shares)
                .or(inst_total_shares),
            float_shares: shares
                .as_ref()
                .and_then(|s| s.float_shares)
                .or(inst_float_shares),
            listing_date,
        })
    }

    async fn indices(&self) -> AppResult<Vec<IndexQuote>> {
        let symbols: Vec<String> = INDEX_SYMBOLS.iter().map(|s| s.to_string()).collect();
        let symbols_ref = &symbols;
        let resp = self
            .call("indices", |c| async move {
                c.quotes()
                    .batch_symbols(symbols_ref.iter().map(|s| s.as_str()))
                    .send()
                    .await
            })
            .await?;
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
            .call("stats", |c| async move {
                c.quotes().universe(CN_EQUITY_A_UNIVERSE).send().await
            })
            .await?;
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
        let mut total_amount = 0.0f64;
        for q in map.values() {
            let change = q.last_price - q.prev_close;
            let change_pct = if q.prev_close != 0.0 {
                (change / q.prev_close) * 100.0
            } else {
                0.0
            };
            // The price limit depends on the board: 10% on the main board,
            // 20% on 创业板 / 科创板, 30% on 北交所.
            let limit = crate::models::codes::limit_pct(&q.symbol);
            if change_pct >= limit - 0.3 {
                limit_up += 1;
            } else if change_pct <= -limit + 0.3 {
                limit_down += 1;
            }
            // The advance / decline / flat split covers the whole market —
            // a limit-up stock is counted as "up" as well, so the three
            // numbers add up to the size of the market.
            if change_pct > 0.05 {
                advance += 1;
            } else if change_pct < -0.05 {
                decline += 1;
            } else {
                flat += 1;
            }
            total_amount += q.amount;
        }
        let count = (advance + decline + flat) as f64;
        Ok(MarketStats {
            advance,
            decline,
            limit_up,
            limit_down,
            flat,
            total_amount,
            avg_amount: if count > 0.0 {
                total_amount / count
            } else {
                0.0
            },
            timestamp: now,
        })
    }

    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse> {
        let resp = self
            .call("rank", |c| async move {
                c.quotes().universe(CN_EQUITY_A_UNIVERSE).send().await
            })
            .await?;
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
            "turnover" => quotes.sort_by(|a, b| {
                b.turnover_pct
                    .partial_cmp(&a.turnover_pct)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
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
                turnover_pct: q.turnover_pct,
                sparkline: Vec::new(),
            })
            .collect();
        let rank_type = match rank_type {
            "gainers" | "losers" | "volume" | "turnover" => rank_type.to_string(),
            _ => "gainers".to_string(),
        };
        Ok(RankResponse {
            rank_type,
            items,
            as_of,
        })
    }

    async fn intraday_on(&self, code: &str, date: &str) -> AppResult<Vec<IntradayPoint>> {
        let sym = to_sdk_symbol(code);
        let sym_ref = sym.as_str();
        let Some((start, end)) = cst_day_range(date) else {
            return Err(AppError::ValidationRequired);
        };
        let resp = self
            .call("intraday_on", |c| async move {
                c.klines()
                    .get(sym_ref)
                    .period(Period::M1)
                    .start_time(start)
                    .end_time(end)
                    .count(240)
                    .send()
                    .await
            })
            .await?;
        let data = match resp {
            tickflow::model::kline::KlineResponse::Raw(d) => d,
            tickflow::model::kline::KlineResponse::DataFrame(_) => {
                return Err(AppError::UpstreamTickflow)
            }
        };
        Ok(minute_bars_to_intraday(&data))
    }

    async fn board_constituents(&self) -> AppResult<Vec<Board>> {
        // 1. The universe list — the ids of the 申万 boards.
        let list = self
            .call("universes", |c| async move { c.universes().list().await })
            .await?;
        let ids: Vec<String> = list
            .data
            .iter()
            .filter(|u| u.id.starts_with("CN_Equity_SW"))
            .map(|u| u.id.clone())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        // 2. The constituents. The SDK's batch parser expects a sequence
        //    while the upstream answers with a map keyed by the id, so the
        //    request goes through the SDK's HTTP client directly.
        let mut boards = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(UNIVERSE_BATCH_SIZE) {
            let req = BatchUniversesRequest {
                ids: chunk.to_vec(),
            };
            let req_ref = &req;
            let resp: BatchUniversesResponse = self
                .call("universes_batch", |c| async move {
                    c.http().post("/v1/universes/batch", req_ref).await
                })
                .await?;
            boards.extend(resp.data.into_values().map(Board::from));
        }
        Ok(boards)
    }

    async fn market_changes(&self) -> AppResult<HashMap<String, (String, f64)>> {
        let resp = self
            .call("market_changes", |c| async move {
                c.quotes().universe(CN_EQUITY_A_UNIVERSE).send().await
            })
            .await?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        Ok(map
            .into_values()
            .map(|q| {
                let quote = quote_from_sdk(q);
                (quote.code, (quote.name, quote.change_pct))
            })
            .collect())
    }

    async fn float_shares(&self, code: &str) -> Option<f64> {
        let sym = to_sdk_symbol(code);
        let inst = self.inner.instruments().get(&sym).send().await.ok()?;
        match inst.ext {
            tickflow::model::instrument::InstrumentExt::Cn(c) => c.float_shares,
            _ => None,
        }
    }

    async fn universe_quotes(&self) -> AppResult<Vec<Quote>> {
        let resp = self
            .call("universe_quotes", |c| async move {
                c.quotes().universe(CN_EQUITY_A_UNIVERSE).send().await
            })
            .await?;
        let map = match resp {
            tickflow::model::QuoteResponse::Raw(m) => m,
            tickflow::model::QuoteResponse::DataFrame(_) => return Err(AppError::UpstreamTickflow),
        };
        Ok(map.into_values().map(quote_from_sdk).collect())
    }

    async fn daily_bars_batch(
        &self,
        symbols: &[String],
        count: u32,
    ) -> AppResult<Vec<DailyBarRow>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let sdk_symbols: Vec<String> = symbols.iter().map(|s| to_sdk_symbol(s)).collect();
        let sdk_refs = &sdk_symbols;
        let resp = self
            .call("daily_bars_batch", |c| async move {
                c.klines()
                    .batch(sdk_refs.iter().map(|s| s.as_str()))
                    .period(Period::D1)
                    .count(count)
                    .send()
                    .await
            })
            .await?;
        let map = match resp {
            tickflow::model::kline::BatchKlineResponse::Raw(m) => m,
            tickflow::model::kline::BatchKlineResponse::DataFrame(_) => {
                return Err(AppError::UpstreamTickflow)
            }
        };

        let mut out = Vec::new();
        for (symbol, data) in map {
            let code = bare_ticker(&symbol);
            for bar in kline_data_to_bars(&data) {
                out.push(DailyBarRow {
                    code: code.clone(),
                    trade_date: bar.ts,
                    open: bar.open,
                    high: bar.high,
                    low: bar.low,
                    close: bar.close,
                    volume: bar.volume,
                    amount: bar.amount,
                });
            }
        }
        Ok(out)
    }

    async fn instruments_batch(&self, symbols: &[String]) -> AppResult<Vec<InstrumentInfo>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let sdk_symbols: Vec<String> = symbols.iter().map(|s| to_sdk_symbol(s)).collect();
        let sdk_refs = &sdk_symbols;
        let resp = self
            .call("instruments_batch", |c| async move {
                c.instruments()
                    .batch(sdk_refs.iter().map(|s| s.as_str()))
                    .send()
                    .await
            })
            .await?;
        let list = resp;

        Ok(list
            .into_iter()
            .map(|inst| {
                let (total_shares, float_shares, listing_date) = match &inst.ext {
                    tickflow::model::instrument::InstrumentExt::Cn(c) => {
                        (c.total_shares, c.float_shares, c.listing_date.clone())
                    }
                    tickflow::model::instrument::InstrumentExt::Us(c) => {
                        (c.total_shares, c.float_shares, None)
                    }
                    tickflow::model::instrument::InstrumentExt::Hk(c) => {
                        (c.total_shares, c.float_shares, None)
                    }
                };
                InstrumentInfo {
                    code: bare_ticker(&inst.symbol),
                    name: inst.name.unwrap_or_default(),
                    asset_type: inst.r#type.unwrap_or_else(|| "stock".to_string()),
                    total_shares,
                    float_shares,
                    listing_date,
                }
            })
            .collect())
    }
}

/// The bare ticker of any symbol spelling — `600519.SH` and `SH600519`
/// both become `600519`.
fn bare_ticker(symbol: &str) -> String {
    // The SDK answers with the dotted spelling (`600519.SH`); the
    // project uses the bare ticker (`600519`).
    let without_suffix = symbol.split('.').next().unwrap_or(symbol);
    match crate::models::codes::normalize(without_suffix) {
        Some(code) => code.bare,
        None => without_suffix.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Symbol + DTO mapping helpers — kept here so the SDK is fully quarantined.
// ---------------------------------------------------------------------------

/// Convert project format `SH600519` → SDK format `600519.SH`.
///
/// Accepts either form for resilience against call-site drift, and also
/// accepts a bare 6-digit ticker (`300433`) — the exchange is then
/// inferred from the ticker prefix (see [`exchange_of`]).
pub fn to_sdk_symbol(code: &str) -> String {
    if code.contains('.') {
        return code.to_string();
    }
    if code.len() == 8 {
        let market = &code[..2];
        let ticker = &code[2..];
        return format!("{ticker}.{market}");
    }
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        return format!("{code}.{}", exchange_of(code));
    }
    code.to_string()
}

/// Infer the exchange suffix of a bare 6-digit A-share ticker.
///
/// The mapping lives in [`crate::models::codes`] so the API layer and the
/// SDK layer agree on which exchange a ticker belongs to.
///
/// Index codes are ambiguous (`000001` is both 上证指数 and 平安银行) —
/// callers that know the asset type must pass the prefixed form
/// (`SH000001`) instead of a bare ticker.
pub use crate::models::codes::exchange_of;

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

/// Normalise any symbol spelling into the project format (`SZ300433`).
///
/// - `300433.SZ` → `SZ300433`
/// - `SZ300433`  → `SZ300433`
/// - `300433`    → `SZ300433` (exchange inferred, see [`exchange_of`])
pub fn to_project_symbol(code: &str) -> String {
    if code.contains('.') {
        return from_sdk_symbol(code);
    }
    match crate::models::codes::normalize(code) {
        Some(c) => c.symbol,
        None => code.to_string(),
    }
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
    // The upstream reports the turnover rate as a fraction (0.0574 = 5.74%);
    // the project exposes it as a percentage number, like `change_pct`.
    let turnover_pct = match q.ext.as_ref() {
        Some(e) => match e {
            tickflow::model::quote::QuoteExtension::Cn(c)
            | tickflow::model::quote::QuoteExtension::Us(c)
            | tickflow::model::quote::QuoteExtension::Hk(c) => c.turnover_rate.map(|r| r * 100.0),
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
    let k = k.trim();
    // The SDK spellings are case-sensitive (`1m` = one minute, `1M` = one
    // month), so they are matched verbatim first.
    if let Some(p) = Period::parse(k) {
        return Some(p);
    }
    // Callers in this codebase speak in human period names (`day`,
    // `week`); `Period::parse("day")` returns `None`, which used to turn
    // every daily-bar request into a `validation.required` error.
    match k.to_ascii_lowercase().as_str() {
        "day" | "d" | "daily" => Some(Period::D1),
        "week" | "w" | "weekly" => Some(Period::W1),
        "month" | "mo" | "monthly" => Some(Period::Mo1),
        "1min" | "1minute" | "min1" | "minute" => Some(Period::M1),
        "5min" | "5minute" | "min5" => Some(Period::M5),
        "10min" | "10minute" | "min10" => Some(Period::M10),
        "15min" | "15minute" | "min15" => Some(Period::M15),
        "30min" | "30minute" | "min30" => Some(Period::M30),
        "60min" | "60minute" | "min60" | "hour" | "1h" => Some(Period::M60),
        _ => None,
    }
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

/// The CST epoch-ms bounds of one calendar day, `None` for a malformed
/// date.
fn cst_day_range(date: &str) -> Option<(i64, i64)> {
    let day = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
    let cst = chrono::FixedOffset::east_opt(8 * 3600)?;
    let start = cst
        .from_local_datetime(&day.and_hms_opt(0, 0, 0)?)
        .single()?;
    let end = cst
        .from_local_datetime(&day.and_hms_opt(23, 59, 59)?)
        .single()?;
    Some((start.timestamp_millis(), end.timestamp_millis()))
}

/// Minute bars → intraday points.
///
/// The average price is the running VWAP (cumulative amount / cumulative
/// volume) — the same line the trading terminals draw. The upstream
/// reports the volume in 手 (lots of 100 shares) while the amount is in
/// yuan, so the volume has to be scaled by 100 to get a price.
fn minute_bars_to_intraday(data: &KlineData) -> Vec<IntradayPoint> {
    const SHARES_PER_LOT: f64 = 100.0;
    let n = data.close.len();
    let mut out = Vec::with_capacity(n);
    let mut cum_amount = 0.0f64;
    let mut cum_volume = 0.0f64;
    for i in 0..n {
        cum_amount += data.amount[i];
        cum_volume += data.volume[i] as f64;
        let avg_price = if cum_volume > 0.0 {
            cum_amount / (cum_volume * SHARES_PER_LOT)
        } else {
            data.close[i]
        };
        out.push(IntradayPoint {
            ts: timestamp_to_cst(data.timestamp[i]).to_rfc3339(),
            price: data.close[i],
            volume: data.volume[i],
            avg_price,
        });
    }
    out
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
    fn an_api_error_carries_the_upstream_body() {
        let cause = sdk_cause(&SdkError::Api("429 rate limited".into()));
        assert!(cause.contains("429"), "cause was {cause}");
    }

    #[test]
    fn a_parse_error_is_reported_as_such() {
        let cause = sdk_cause(&SdkError::Parse("bad json".into()));
        assert!(cause.contains("bad json"), "cause was {cause}");
    }

    /// The tests below manipulate the process environment (the proxy
    /// variables) — they must not run concurrently.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn symbol_round_trip() {
        assert_eq!(to_sdk_symbol("SH600519"), "600519.SH");
        assert_eq!(to_sdk_symbol("SZ000001"), "000001.SZ");
        assert_eq!(from_sdk_symbol("600519.SH"), "SH600519");
        assert_eq!(from_sdk_symbol("000001.SZ"), "SZ000001");
        assert_eq!(to_sdk_symbol("600519.SH"), "600519.SH"); // idempotent
        assert_eq!(from_sdk_symbol("SH600519"), "SH600519"); // idempotent
    }

    /// A bare 6-digit ticker must not reach the upstream unchanged — the
    /// SDK rejects it with "股票代码不存在".
    #[test]
    fn bare_ticker_gets_the_exchange_inferred() {
        assert_eq!(to_sdk_symbol("300433"), "300433.SZ");
        assert_eq!(to_sdk_symbol("600519"), "600519.SH");
        assert_eq!(to_sdk_symbol("688981"), "688981.SH");
        assert_eq!(to_sdk_symbol("510300"), "510300.SH");
        assert_eq!(to_sdk_symbol("159915"), "159915.SZ");
        assert_eq!(to_sdk_symbol("830799"), "830799.BJ");
        // Not a ticker — left alone.
        assert_eq!(to_sdk_symbol("ABC"), "ABC");
    }

    #[test]
    fn project_symbol_normalises_every_spelling() {
        assert_eq!(to_project_symbol("300433.SZ"), "SZ300433");
        assert_eq!(to_project_symbol("SZ300433"), "SZ300433");
        assert_eq!(to_project_symbol("300433"), "SZ300433");
        assert_eq!(to_project_symbol("600519"), "SH600519");
    }

    /// The daily-bar path used to pass `day`, which the SDK does not know
    /// — every request failed with `validation.required`.
    #[test]
    fn human_period_names_map_onto_the_sdk_enum() {
        // `Period` has no `PartialEq`, so compare the canonical spelling.
        let s = |k: &str| period_from_str(k).map(|p| p.as_str().to_string());
        assert_eq!(s("day").as_deref(), Some("1d"));
        assert_eq!(s("daily").as_deref(), Some("1d"));
        assert_eq!(s("week").as_deref(), Some("1w"));
        assert_eq!(s("month").as_deref(), Some("1M"));
        assert_eq!(s("60min").as_deref(), Some("60m"));
        assert_eq!(s("1m").as_deref(), Some("1m"));
        assert_eq!(s("1M").as_deref(), Some("1M"));
        assert!(period_from_str("bogus").is_none());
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

    /// Build a transport-level failure without depending on anything being
    /// reachable: a connect to a closed local port is refused instantly.
    ///
    /// The error has to come from the SDK itself — it links its own
    /// `reqwest` (0.13) while this crate pins 0.12, so the two
    /// `reqwest::Error` types are distinct.
    async fn transport_error() -> SdkError {
        let client = TickFlow::builder()
            .api_key("test")
            .base_url("http://127.0.0.1:1")
            .timeout(Duration::from_millis(500))
            .build()
            .expect("client builds");
        match client.quotes().symbol("600519.SH").send().await {
            Ok(_) => unreachable!("127.0.0.1:1 must not accept connections"),
            Err(e) => e,
        }
    }

    /// A stalled connection used to kill the whole sampler tick, because
    /// the SDK never retries (`max_retries` in its config is dead code).
    #[tokio::test]
    async fn with_retry_retries_a_transient_failure_exactly_once() {
        let mut attempts = 0;
        let r = with_retry("test", || {
            attempts += 1;
            async { Err::<(), _>(transport_error().await) }
        })
        .await;
        assert!(r.is_err());
        assert_eq!(attempts, 2, "a transient failure must be retried once");
    }

    /// A rejected request (401/404/…) will fail again the same way — don't
    /// burn a round trip on it.
    #[tokio::test]
    async fn with_retry_does_not_retry_a_rejected_request() {
        let mut attempts = 0;
        let r = with_retry("test", || {
            attempts += 1;
            async { Err::<(), _>(SdkError::Api("status: 401 Unauthorized".into())) }
        })
        .await;
        assert!(r.is_err());
        assert_eq!(attempts, 1, "an API error must not be retried");
    }

    /// The SDK builds its own HTTP client with no proxy knob, so the
    /// adapter has to steer it through the process environment. Pin the
    /// contract: the variables are set while the client is built and
    /// restored right after, so the proxy never leaks into the unrelated
    /// HTTP clients this process also owns (the LLM adapter).
    #[test]
    fn build_with_proxy_applies_the_proxy_and_restores_the_env() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // A listening socket — the proxy has to be reachable for it to be used.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let proxy = format!("http://127.0.0.1:{port}");
        for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            std::env::remove_var(key);
        }
        let built = build_with_proxy(Some(&proxy), || {
            assert_eq!(
                std::env::var("HTTPS_PROXY").ok().as_deref(),
                Some(proxy.as_str()),
                "the proxy must be visible while the SDK client is built"
            );
            TickFlow::builder().build()
        });
        assert!(built.is_ok());
        for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            assert!(
                std::env::var(key).is_err(),
                "{key} must be restored after the client is built"
            );
        }
    }

    #[test]
    fn an_unreachable_proxy_falls_back_to_a_direct_connection() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Nothing listens on this port — using the proxy would fail every
        // upstream call, so the client is built without it.
        const PROXY: &str = "http://127.0.0.1:59998";
        for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            std::env::remove_var(key);
        }
        let built = build_with_proxy(Some(PROXY), || {
            assert!(
                std::env::var("HTTPS_PROXY").is_err(),
                "an unreachable proxy must not be applied"
            );
            TickFlow::builder().build()
        });
        assert!(built.is_ok());
    }

    #[test]
    fn without_a_configured_proxy_the_environment_is_cleared() {
        // The shell usually exports HTTP_PROXY — the upstream client must
        // not inherit it, otherwise it would take whatever route the
        // shell is configured for.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            std::env::set_var(key, "http://127.0.0.1:57777");
        }
        let built = build_with_proxy(None, || {
            for key in ["HTTP_PROXY", "https_proxy"] {
                assert!(
                    std::env::var(key).is_err(),
                    "{key} must be cleared when no proxy is configured"
                );
            }
            TickFlow::builder().build()
        });
        assert!(built.is_ok());
        // The environment is restored afterwards.
        assert_eq!(
            std::env::var("HTTP_PROXY").ok().as_deref(),
            Some("http://127.0.0.1:57777")
        );
        for key in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn the_fallback_client_is_built_without_the_proxy_environment() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // The shell usually exports HTTP_PROXY — the fallback client must
        // not inherit it, otherwise it would take the same broken route.
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            std::env::set_var(key, "http://127.0.0.1:57777");
        }
        let built = build_without_proxy(|| {
            for key in ["HTTP_PROXY", "https_proxy", "ALL_PROXY"] {
                assert!(
                    std::env::var(key).is_err(),
                    "{key} must be cleared while the fallback client is built"
                );
            }
            TickFlow::builder().build()
        });
        assert!(built.is_ok());
        // The environment is restored afterwards.
        assert_eq!(
            std::env::var("HTTP_PROXY").ok().as_deref(),
            Some("http://127.0.0.1:57777")
        );
        for key in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            std::env::remove_var(key);
        }
    }

    #[test]
    fn proxy_reachability_follows_the_listening_socket() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        assert!(proxy_reachable(&format!("http://127.0.0.1:{port}")));
        assert!(!proxy_reachable("http://127.0.0.1:59997"));
    }
}
