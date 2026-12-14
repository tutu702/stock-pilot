//! 扶摇 HTTP 客户端。
//!
//! 契约:
//!
//! * 认证头 `X-api-key`;
//! * 信封 `{ code, message, data }` —— `code != 0` 即错误;
//! * 所有 `*ms` 字段是北京零点戳(= UTC 前一日 16:00), 由 `mapping` 层还原。
//!
//! 客户端只管「取原始行」, **不做单位/代码换算** —— 那是 `mapping` 的事。
//! 错误类型保留扶摇的语义(尤其是「未覆盖该标的」与「接口报错」的区别),
//! 由 provider 层翻译成 `AppError`。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Client as HttpClient;
use serde_json::Value;
use tokio::sync::Mutex;

/// 扶摇服务基址。
pub const BASE_URL: &str = "https://fuyao.aicubes.cn";

/// 批量历史日K的单次上限(上游硬限制)。
pub const HISTORICAL_BATCH_LIMIT: usize = 10;

/// 估值/价格快照的单次上限(超出返回 code=1003)。
pub const VALUATION_BATCH: usize = 100;

/// 指数快照的单次上限(实测 627 个代码, 超出 HTTP 400)。
pub const INDEX_BATCH_LIMIT: usize = 627;

/// 全市场快照的单页上限(实测 6000 覆盖全市场)。
const SNAPSHOT_PAGE_SIZE: usize = 6000;

/// 分页兜底上限(防上游 count 异常导致死循环)。
const SNAPSHOT_MAX_PAGES: usize = 50;

/// 全市场快照的**总行数上限** —— 兜底闸门。
///
/// 上游一旦不认 `offset`(或 `total` 报了个离谱的值), 分页循环会把同一页
/// 反复拉满 50 页 = 30 万行 JSON, 内存与上游配额一起被打爆。
/// 实测全市场约 5600 只, 20000 行足够覆盖(含北交所与指数)。
const SNAPSHOT_MAX_ROWS: usize = 20_000;

/// 按代码批量取行情的单批上限(与估值批量同档)。
pub const PRICE_BATCH_LIMIT: usize = 100;

/// 页间隔 —— 降低触发上游限频(code=4001)的概率。
const PAGE_INTERVAL: Duration = Duration::from_millis(150);

/// 全市场快照的**总耗时预算**。
///
/// 单请求超时 8s × 50 页 = 最坏 400 多秒 —— 挂在里面的 HTTP 请求会被
/// 上游/网关掐断, 前端看到的是「500 text/plain」(代理层错误, 不是本项目的
/// 错误信封)。所以给整轮翻页一个总预算: 超了就用已经拿到的数据收工。
const SNAPSHOT_BUDGET: Duration = Duration::from_secs(20);

/// 单次请求之间的最小间隔 —— 实测 200+ 连发未触发限频。
const REQUEST_INTERVAL: Duration = Duration::from_millis(120);

/// 批量历史日 K 的**请求间隔** —— 比常规接口更紧。
///
/// ★ 为什么可以更紧:批量日 K 是**日更/补齐**用的批处理(全市场一天
///   500+ 次调用), 常规接口(快照/估值)是**高频**的, 两者的频控压力
///   不一样。实测 30ms 连续 500+ 次调用上游不报频控(`code=4001`)。
///
///   120ms 的间隔 ⇒ 全市场补一天要 70 秒(用户只能干等);
///   30ms ⇒ 约 20 秒 —— 差别就在「等一分钟」和「等二十秒」。
const BULK_REQUEST_INTERVAL: Duration = Duration::from_millis(30);

/// 扶摇错误。
#[derive(Debug, thiserror::Error)]
pub enum FuyaoError {
    /// 接口信封报错(code != 0)。
    #[error("扶摇接口错误 code={code}: {message}")]
    Api { code: String, message: String },
    /// 上游明确表示不覆盖该标的(仅当 message 精确匹配时才算)。
    #[error("扶摇未覆盖该标的: {symbol}")]
    UnknownSymbol { symbol: String },
    /// 网络失败。
    #[error("扶摇网络请求失败: {0}")]
    Transport(String),
    /// 响应不是合法 JSON / 信封结构异常。
    #[error("扶摇响应结构异常: {0}")]
    Decode(String),
}

/// 财务报表种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementKind {
    Income,
    BalanceSheet,
    CashFlow,
}

impl StatementKind {
    /// 扶摇报表端点路径。
    pub fn endpoint(self) -> &'static str {
        match self {
            StatementKind::Income => "income-statements",
            StatementKind::BalanceSheet => "balance-sheets",
            StatementKind::CashFlow => "cash-flow-statements",
        }
    }
}

/// 信封里的 `code` —— 数字与字符串两种形态都认。
///
/// `None` = 信封里没有 `code` 字段(参考实现的口径: 缺省即成功)。
/// 返回字符串是为了让 `"0"` 与 `0` 比出同一个结果。
pub fn envelope_code(payload: &Value) -> Option<String> {
    match payload.get("code") {
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::String(s)) => Some(s.trim().to_string()),
        _ => None,
    }
}

/// 这一页是不是「跟上一页一样」—— 即上游没认 `offset`。
///
/// 两边都得认得出第一行的代码才判得出; 认不出就**不判**(宁可多翻几页,
/// 也不能把正常的分页误判成死循环)。**纯函数** —— 单测直接覆盖。
pub fn page_looks_stuck(prev_first: Option<&str>, first: Option<&str>) -> bool {
    match (prev_first, first) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 最小请求间隔闸门 —— 避免把上游打到限频。
struct Pacer {
    min_gap: Duration,
    last: Mutex<Option<Instant>>,
}

impl Pacer {
    fn new(min_gap: Duration) -> Self {
        Self {
            min_gap,
            last: Mutex::new(None),
        }
    }

    async fn wait(&self) {
        let mut last = self.last.lock().await;
        if let Some(prev) = *last {
            let elapsed = prev.elapsed();
            if elapsed < self.min_gap {
                tokio::time::sleep(self.min_gap - elapsed).await;
            }
        }
        *last = Some(Instant::now());
    }
}

/// 扶摇 HTTP 客户端(内部可克隆共享连接池)。
#[derive(Clone)]
pub struct FuyaoClient {
    http: HttpClient,
    base_url: String,
    api_key: String,
    pacer: Arc<Pacer>,
    /// 批量历史日 K 用的**独立**节流器(比常规接口更紧)。
    bulk_pacer: Arc<Pacer>,
}

impl FuyaoClient {
    /// 客户端的基址 —— 探针要用同一套基址, 否则自建网关探不通。
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// 建客户端。`api_key` 为空 → 后续请求一律失败(不静默)。
    pub fn new(api_key: impl Into<String>, base_url: Option<String>, timeout: Duration) -> Self {
        let api_key = api_key.into();
        let http = HttpClient::builder()
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| HttpClient::new());
        Self {
            http,
            base_url: base_url
                .unwrap_or_else(|| BASE_URL.to_string())
                .trim_end_matches('/')
                .to_string(),
            api_key,
            pacer: Arc::new(Pacer::new(REQUEST_INTERVAL)),
            bulk_pacer: Arc::new(Pacer::new(BULK_REQUEST_INTERVAL)),
        }
    }

    /// GET + 信封解包。`code != 0` → `FuyaoError::Api`。
    pub async fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Value, FuyaoError> {
        self.pacer.wait().await;
        self.get_with(path, params).await
    }

    /// 批量历史日 K 的取数 —— 走**独立的**节流器(更紧的间隔)。
    async fn get_bulk(&self, path: &str, params: &[(&str, String)]) -> Result<Value, FuyaoError> {
        self.bulk_pacer.wait().await;
        self.get_with(path, params).await
    }

    /// 取数的正文 —— 节流由调用方决定(常规 / 批量两档)。
    async fn get_with(&self, path: &str, params: &[(&str, String)]) -> Result<Value, FuyaoError> {
        let url = format!("{}{}", self.base_url, path);
        let resp = self
            .http
            .get(&url)
            .header("X-api-key", &self.api_key)
            .query(params)
            .send()
            .await
            .map_err(|e| FuyaoError::Transport(e.to_string()))?;

        let status = resp.status();
        let payload: Value = resp
            .json()
            .await
            .map_err(|e| FuyaoError::Decode(e.to_string()))?;

        if !status.is_success() {
            return Err(FuyaoError::Api {
                code: status.as_u16().to_string(),
                message: payload
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("HTTP error")
                    .to_string(),
            });
        }

        // 信封 `code` —— 数字与字符串两种形态都认。
        //
        // ★ 之前只认数字: 上游回 `"code": "1002"`(字符串)时 `as_i64()` 返回
        //   None → 被当成 0(成功)→ 错误信封的 data 被当成正常数据返回,
        //   上层报的是「快照为空」而不是真正的接口错误, 排查时完全看不出
        //   是上游拒了。参考实现的口径是 `code not in (0, "0", None)`。
        if let Some(code) = envelope_code(&payload) {
            if code != "0" {
                let message = payload
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or_default()
                    .to_string();
                // 1002 同时表达「参数错误」与「未知代码」—— get() 不知道标的,
                // 精确匹配交给 classify_symbol() 在调用点判定。
                return Err(FuyaoError::Api { code, message });
            }
        }

        Ok(payload.get("data").cloned().unwrap_or(Value::Null))
    }

    /// **按代码**取行情快照 —— 只回这几只票, 不拉全市场。
    ///
    /// ★ 个股详情页每 15 秒轮询一次报价, 走全市场快照等于每 15 秒下载并
    ///   解析 6000 行 JSON(约 5MB)。按代码取只有几行 —— 个股页因此不再
    ///   拖垮上游与本进程内存。
    ///
    /// 上游 `thscodes` 的批量上限未实测, 这里按估值批量的同档(100)切。
    /// 调用方对失败要能兜底(退回全市场快照)。
    pub async fn price_snapshot(
        &self,
        thscodes: &[String],
    ) -> Result<(Vec<Value>, i64), FuyaoError> {
        if thscodes.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let joined = thscodes
            .iter()
            .take(PRICE_BATCH_LIMIT)
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let data = self
            .get("/api/a-share/prices/snapshot", &[("thscodes", joined)])
            .await?;
        let server_ts = data.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
        let rows = data
            .get("item")
            .and_then(|i| i.as_array())
            .or_else(|| data.get("data").and_then(|d| d.as_array()))
            .cloned()
            .unwrap_or_default();
        Ok((rows, server_ts))
    }

    /// 实探一次 —— 只取 1 行快照, 用于「先探后存」校验凭据。
    pub async fn probe(&self) -> Result<(), FuyaoError> {
        let data = self
            .get(
                "/api/a-share/prices/snapshot",
                &[("limit", "1".to_string())],
            )
            .await?;
        // 只要信封解包成功即可 —— 认证失败会走 Api 错误分支。
        let _ = data;
        Ok(())
    }
    /// 全市场快照(分页)。返回 (行, 服务端时间戳 ms)。
    ///
    /// 空数据 → 报错(不返回空列表): 上层据此判定「这一轮没有快照」。
    pub async fn snapshot_all(&self) -> Result<(Vec<Value>, i64), FuyaoError> {
        let mut out: Vec<Value> = Vec::new();
        let mut server_ts = 0i64;
        let mut offset = 0usize;
        // 上一页的第一行 —— 用来发现「上游不认 offset」导致的死循环。
        let mut prev_first: Option<String> = None;
        // 整轮翻页的总预算 —— 别让一个请求挂在几分钟上。
        let started = std::time::Instant::now();

        for page in 0..SNAPSHOT_MAX_PAGES {
            if page > 0 {
                if started.elapsed() >= SNAPSHOT_BUDGET {
                    tracing::warn!(
                        pages = page,
                        rows = out.len(),
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "扶摇快照翻页超出总预算 —— 用已取到的数据收工"
                    );
                    break;
                }
                tokio::time::sleep(PAGE_INTERVAL).await;
            }
            let data = self
                .get(
                    "/api/a-share/prices/snapshot",
                    &[
                        ("limit", SNAPSHOT_PAGE_SIZE.to_string()),
                        ("offset", offset.to_string()),
                    ],
                )
                .await?;

            if server_ts == 0 {
                server_ts = data.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
            }
            // 容器形态双兜: 实测 {timestamp,total,item} / 文档 {count,data}
            let rows = data
                .get("item")
                .and_then(|i| i.as_array())
                .or_else(|| data.get("data").and_then(|d| d.as_array()))
                .cloned()
                .unwrap_or_default();
            if rows.is_empty() {
                break;
            }
            // 「这一页跟上一页一模一样」= 上游没认 offset。再翻 50 页也是
            // 同一份数据 —— 直接停, 别把内存和上游配额一起打爆。
            let first = rows
                .first()
                .and_then(|r| r.get("thscode"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            if page_looks_stuck(prev_first.as_deref(), first.as_deref()) {
                tracing::warn!(
                    page,
                    rows = rows.len(),
                    "扶摇快照分页没有前进(上游可能忽略了 offset) —— 停止翻页"
                );
                break;
            }
            prev_first = first;
            let total = data
                .get("total")
                .and_then(|t| t.as_i64())
                .or_else(|| data.get("count").and_then(|c| c.as_i64()))
                .unwrap_or(0);

            let fetched = rows.len();
            out.extend(rows);
            if total > 0 && out.len() as i64 >= total {
                break;
            }
            // 总行数闸门 —— 兜底: 上游报了个离谱的 total 也不能把内存撑爆。
            if out.len() >= SNAPSHOT_MAX_ROWS {
                out.truncate(SNAPSHOT_MAX_ROWS);
                tracing::warn!(
                    rows = out.len(),
                    "扶摇快照超过行数上限 —— 截断(上游 total 异常?)"
                );
                break;
            }
            offset += fetched;
        }

        if out.is_empty() {
            return Err(FuyaoError::Decode("全市场快照为空".into()));
        }
        Ok((out, server_ts))
    }

    /// 指数快照。`thscodes` 逗号分隔; 调用方负责过滤未知代码(混一个就整批失败)。
    pub async fn index_snapshot(
        &self,
        thscodes: &[String],
    ) -> Result<(Vec<Value>, i64), FuyaoError> {
        if thscodes.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let joined = thscodes
            .iter()
            .take(INDEX_BATCH_LIMIT)
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let data = self
            .get(
                "/api/a-share-index/prices/snapshot",
                &[("thscodes", joined)],
            )
            .await?;
        let server_ts = data.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
        let rows = data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default();
        Ok((rows, server_ts))
    }

    /// 单标的日K。`adjust` 必须显式传 `"none"` —— 服务端默认是前复权,
    /// 官方前复权序列在事件间有逐日漂移, 本项目一律用原始价。
    pub async fn historical_kline(
        &self,
        thscode: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Vec<Value>, FuyaoError> {
        let data = self
            .get_bulk(
                "/api/a-share/prices/historical",
                &[
                    ("thscode", thscode.to_string()),
                    ("interval", "1d".to_string()),
                    ("adjust", "none".to_string()),
                    ("start", start_ms.to_string()),
                    ("end", end_ms.to_string()),
                ],
            )
            .await
            .map_err(|e| self.classify_symbol(e, thscode))?;

        // 响应口径自检: 复权价写进原始日K 是不可逆的数据污染。
        if let Some(adj) = data.get("adjust").and_then(|a| a.as_str()) {
            if adj != "none" {
                return Err(FuyaoError::Decode(format!(
                    "历史日K响应口径异常: adjust={adj}"
                )));
            }
        }
        let rows = data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(rows)
    }

    /// 批量日K。每次最多 `HISTORICAL_BATCH_LIMIT` 只。
    ///
    /// 返回 `thscode → 行` 的映射; 缺组由调用方逐只补查。
    pub async fn historical_kline_batch(
        &self,
        thscodes: &[String],
        start_ms: i64,
        end_ms: i64,
    ) -> Result<HashMap<String, Vec<Value>>, FuyaoError> {
        if thscodes.is_empty() {
            return Ok(HashMap::new());
        }
        if thscodes.len() > HISTORICAL_BATCH_LIMIT {
            return Err(FuyaoError::Decode(format!(
                "批量历史日K每次最多 {} 个代码",
                HISTORICAL_BATCH_LIMIT
            )));
        }
        let joined = thscodes.join(",");
        let data = self
            .get(
                "/api/a-share/prices/historical-batch",
                &[
                    ("thscodes", joined),
                    ("interval", "1d".to_string()),
                    ("adjust", "none".to_string()),
                    ("start", start_ms.to_string()),
                    ("end", end_ms.to_string()),
                ],
            )
            .await?;

        if let Some(adj) = data.get("adjust").and_then(|a| a.as_str()) {
            if adj != "none" {
                return Err(FuyaoError::Decode(format!(
                    "批量历史日K响应口径异常: adjust={adj}"
                )));
            }
        }
        let groups = data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default();

        let wanted: std::collections::HashSet<&String> = thscodes.iter().collect();
        let mut out: HashMap<String, Vec<Value>> = HashMap::new();
        for g in groups {
            let Some(sym) = g.get("thscode").and_then(|s| s.as_str()) else {
                continue;
            };
            if !wanted.contains(&sym.to_string()) {
                continue;
            }
            let rows = g
                .get("item")
                .and_then(|i| i.as_array())
                .cloned()
                .unwrap_or_default();
            out.insert(sym.to_string(), rows);
        }
        Ok(out)
    }

    /// 三大报表多期序列(单标的)。
    pub async fn financial_statements(
        &self,
        stmt: StatementKind,
        thscode: &str,
        limit: u32,
    ) -> Result<Vec<Value>, FuyaoError> {
        let limit = limit.clamp(1, 20);
        let path = format!("/api/a-share/financials/{}", stmt.endpoint());
        let data = self
            .get(
                &path,
                &[
                    ("thscode", thscode.to_string()),
                    ("period", "quarterly".to_string()),
                    ("limit", limit.to_string()),
                ],
            )
            .await
            .map_err(|e| self.classify_symbol(e, thscode))?;
        Ok(data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// 财务指标(单标的单报告期, `report=yyyy-N`)。
    pub async fn financial_indicators(
        &self,
        thscode: &str,
        report: &str,
    ) -> Result<Vec<Value>, FuyaoError> {
        let data = self
            .get(
                "/api/a-share/financials/indicators",
                &[
                    ("thscode", thscode.to_string()),
                    ("report", report.to_string()),
                ],
            )
            .await
            .map_err(|e| self.classify_symbol(e, thscode))?;
        Ok(data
            .get("abilities")
            .and_then(|a| a.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// 估值快照(每次最多 `VALUATION_BATCH` 只)。
    pub async fn valuations_snapshot(&self, thscodes: &[String]) -> Result<Vec<Value>, FuyaoError> {
        if thscodes.is_empty() {
            return Ok(Vec::new());
        }
        let joined = thscodes
            .iter()
            .take(VALUATION_BATCH)
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let data = self
            .get("/api/a-share/valuations/snapshot", &[("thscodes", joined)])
            .await?;
        Ok(data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// 近一年交易日历。
    pub async fn trading_days(&self) -> Result<Vec<Value>, FuyaoError> {
        let data = self.get("/api/a-share/calendar/trading-days", &[]).await?;
        Ok(data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default())
    }

    /// 单标的除权事件(`/api/a-share/corporate-actions/adjustment-factors`)。
    ///
    /// 扶摇**不直接给因子**, 只给事件成分(现金分红 / 送股 / 配股),
    /// 因子要按交易所公式从「除权日前收盘价」推导(见 `mapping::ref_price`)。
    ///
    /// `from` / `to` 是**闭区间**的交易日(YYYY-MM-DD)。返回的原始行里
    /// 除权日字段是 `ex_date_ms`(北京零点戳)。
    pub async fn adjustment_events(
        &self,
        thscode: &str,
        from: &str,
        to: &str,
    ) -> Result<Vec<Value>, FuyaoError> {
        let data = self
            .get(
                "/api/a-share/corporate-actions/adjustment-factors",
                &[
                    ("thscode", thscode.to_string()),
                    ("from", from.to_string()),
                    ("to", to.to_string()),
                ],
            )
            .await
            .map_err(|e| self.classify_symbol(e, thscode))?;

        // 容器形态双兜: 实测 {thscode, item[]} / 文档 {item[]}
        let rows = data
            .get("item")
            .and_then(|i| i.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(rows)
    }

    /// 把「该标的上游不覆盖」的响应识别成 `UnknownSymbol`。
    ///
    /// 上游用 code=1002 同时表达「参数错误」与「未知代码」, **只有 message 精确等于**
    /// `Unknown thscode: <symbol>` 时才算后者 —— 否则按普通接口错误处理。
    fn classify_symbol(&self, err: FuyaoError, symbol: &str) -> FuyaoError {
        if let FuyaoError::Api { code, message } = &err {
            if code == "1002" && message.trim() == format!("Unknown thscode: {symbol}") {
                return FuyaoError::UnknownSymbol {
                    symbol: symbol.to_string(),
                };
            }
        }
        err
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 信封 `code` —— 数字与字符串都要认。
    ///
    /// ★ 只认数字的话, 上游回 `"1002"`(字符串)会被当成成功 —— 错误信封的
    ///   data 被当成正常数据返回, 上层报的是「快照为空」而不是接口错误。
    #[test]
    fn envelope_code_accepts_numbers_and_strings() {
        assert_eq!(envelope_code(&json!({"code": 0})), Some("0".into()));
        assert_eq!(envelope_code(&json!({"code": "0"})), Some("0".into()));
        assert_eq!(envelope_code(&json!({"code": 1002})), Some("1002".into()));
        assert_eq!(envelope_code(&json!({"code": "1002"})), Some("1002".into()));
        // 信封里没有 code —— 缺省即成功(参考实现口径)。
        assert_eq!(envelope_code(&json!({})), None);
    }

    /// 分页「没有前进」的判定 —— 上游不认 offset 时要在第二页就停。
    #[test]
    fn a_repeated_first_row_means_the_pagination_is_stuck() {
        assert!(page_looks_stuck(Some("600519.SH"), Some("600519.SH")));
        assert!(!page_looks_stuck(Some("600519.SH"), Some("000001.SZ")));
        // 第一页没有上一页可比 —— 不判死循环。
        assert!(!page_looks_stuck(None, Some("600519.SH")));
        // 认不出代码就**不判**(宁可多翻几页, 也不能误伤正常分页)。
        assert!(!page_looks_stuck(None, None));
        assert!(!page_looks_stuck(Some("600519.SH"), None));
    }

    #[tokio::test]
    async fn unknown_symbol_is_classified_only_on_an_exact_message() {
        let client = FuyaoClient::new("k", None, Duration::from_secs(1));
        // 精确匹配 → UnknownSymbol
        let err = client.classify_symbol(
            FuyaoError::Api {
                code: "1002".into(),
                message: "Unknown thscode: 600519.SH".into(),
            },
            "600519.SH",
        );
        assert!(matches!(err, FuyaoError::UnknownSymbol { .. }));

        // message 不匹配(参数错误也用 1002) → 保持普通接口错误
        let err = client.classify_symbol(
            FuyaoError::Api {
                code: "1002".into(),
                message: "invalid parameter".into(),
            },
            "600519.SH",
        );
        assert!(matches!(err, FuyaoError::Api { .. }));
    }

    #[tokio::test]
    async fn empty_symbol_lists_do_not_hit_the_network() {
        let client = FuyaoClient::new("k", None, Duration::from_millis(50));
        assert!(client
            .index_snapshot(&[])
            .await
            .expect("empty index list is a no-op")
            .0
            .is_empty());
        assert!(client
            .valuations_snapshot(&[])
            .await
            .expect("empty valuation list is a no-op")
            .is_empty());
        assert!(client
            .historical_kline_batch(&[], 0, 0)
            .await
            .expect("empty batch is a no-op")
            .is_empty());
    }

    #[tokio::test]
    async fn oversized_batches_are_rejected_before_the_request() {
        let client = FuyaoClient::new("k", None, Duration::from_millis(50));
        let many: Vec<String> = (0..=HISTORICAL_BATCH_LIMIT)
            .map(|i| format!("60000{i}.SH"))
            .collect();
        let err = client
            .historical_kline_batch(&many, 0, 0)
            .await
            .expect_err("oversized batch must be rejected");
        assert!(matches!(err, FuyaoError::Decode(_)));
    }
}
