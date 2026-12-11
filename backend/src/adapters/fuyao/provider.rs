//! 扶摇(同花顺金融数据 API)数据源 Provider。
//!
//! 声明的数据集:`Realtime` / `Indices` / `Stats` / `Rank` / `Financials` / `DailyBars`。
//! 其中 `Stats` / `Rank`(市场统计与榜单)是**全市场快照的聚合** —— 快照里已有每个
//! 标的的涨跌幅/成交额/成交量, 不需要独立端点。
//! 其余数据集(前端 K 线周月线、分时、行业成分、标的维表)**不声明** ——
//! 路由层会自动把这些能力回退到默认源 TickFlow(能力路由语义, 不是错误)。
//!
//! 单位与口径(详见 `mapping.rs`):
//!
//! * `change_pct` 原样透传 —— 扶摇原生就是百分数, 项目内部也是百分数;
//! * `volume` 股 → 手(`floor(/100)`);
//! * 日K 一律 `adjust=none`(原始价), 复权不由本项目处理;
//! * 所有时间戳经北京零点还原。

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Timelike};
use tokio::sync::Mutex;

use crate::adapters::provider::{Dataset, KeyProbe, MarketSource};
use crate::adapters::tickflow::{INDEX_NAMES, INDEX_SYMBOLS};
use crate::error::{AppError, AppResult};
use crate::models::market::{
    AdjFactorBatch, AdjFactorDrop, AdjFactorRow, DailyBarRow, Financials, IndexQuote,
    InstrumentInfo, IntradayPoint, KlineResponse, MarketSession, MarketStats, MarketStatus, Quote,
    RankResponse, CST,
};

use super::client::{FuyaoClient, FuyaoError, StatementKind};
use super::mapping;

/// 全市场快照的进程内复用窗口 —— 全局轮询 15s, 取其一半(≈7.5s),
/// 让同一轮里的 snapshot / quote / quotes_batch / universe_quotes 共用一次拉取。
const SNAPSHOT_CACHE_TTL: Duration = Duration::from_millis(7500);

/// 批量日K每次的标的数(上游硬限制 10)。
const DAILY_BATCH: usize = super::client::HISTORICAL_BATCH_LIMIT;

/// 除权事件的查询起点 —— A 股 1990 年开市, 往前多留一年兜住边界。
const ADJ_EVENTS_SINCE: &str = "1990-01-01";

/// 单次上游请求允许的最大窗口(10 年)—— 超出由本层分片。
const HIST_CHUNK_DAYS: i64 = 3650;

/// 推导因子时向前找「除权日前收盘」的回看天数(容忍长期停牌)。
const PREV_CLOSE_LOOKBACK_DAYS: i64 = 40;

/// 扶摇数据源。
pub struct FuyaoProvider {
    client: FuyaoClient,
    /// 最近一次全市场快照(带取回时刻)。
    snapshot_cache: Mutex<Option<(Instant, Arc<Vec<Quote>>)>>,
    /// 取数锁 —— 全市场快照同一时刻只允许一个在飞。
    ///
    /// ★ 采样器(每 15 秒)与个股页(每 15 秒)都要全市场快照。没有这把锁,
    ///   两边会同时开拉 —— 上游配额与进程内存一起翻倍, 慢的时候请求就超时,
    ///   个股页直接失败。参考实现同样是「取数由 fetch 锁串行化」。
    fetch_lock: Mutex<()>,
}

impl FuyaoProvider {
    /// 用一个 API Key 建 Provider。Key 为空时所有请求都会失败(不静默)。
    pub fn new(api_key: impl Into<String>, base_url: Option<String>) -> Self {
        Self {
            client: FuyaoClient::new(api_key, base_url, Duration::from_secs(8)),
            snapshot_cache: Mutex::new(None),
            fetch_lock: Mutex::new(()),
        }
    }

    /// 拉取(或复用)全市场快照 —— 返回全部标的的报价。
    async fn full_snapshot(&self) -> AppResult<Arc<Vec<Quote>>> {
        {
            let cache = self.snapshot_cache.lock().await;
            if let Some((at, quotes)) = cache.as_ref() {
                if at.elapsed() < SNAPSHOT_CACHE_TTL {
                    return Ok(Arc::clone(quotes));
                }
            }
        }

        // 取数锁 —— 同一时刻只允许一个全市场快照在飞。
        let _guard = self.fetch_lock.lock().await;
        // 等锁的这段时间里别人可能已经刷新过了 —— 再看一眼缓存。
        {
            let cache = self.snapshot_cache.lock().await;
            if let Some((at, quotes)) = cache.as_ref() {
                if at.elapsed() < SNAPSHOT_CACHE_TTL {
                    return Ok(Arc::clone(quotes));
                }
            }
        }

        let (rows, server_ts) = self
            .client
            .snapshot_all()
            .await
            .map_err(|e| AppError::UpstreamDataSource(e.to_string()))?;

        let fetched_ms = if server_ts > 0 {
            server_ts
        } else {
            chrono::Utc::now().timestamp_millis()
        };

        let mut quotes: Vec<Quote> = Vec::with_capacity(rows.len());
        let mut dropped = 0usize;
        for row in &rows {
            match mapping::snapshot_row_to_quote(row, fetched_ms) {
                Some(q) => quotes.push(q),
                None => dropped += 1,
            }
        }

        if dropped > 0 && quotes.is_empty() {
            // 整页都识别不出代码 → 接口结构大概率变了。宁可告警, 不静默返回空。
            tracing::warn!(
                rows = rows.len(),
                "扶摇快照全部行缺少可识别的代码 —— 疑似接口结构变化"
            );
            return Err(AppError::UpstreamDataSource(
                "扶摇快照结构变化: 全部行缺少代码".into(),
            ));
        }
        if dropped > 0 {
            tracing::warn!(dropped, "扶摇快照丢弃了无法识别的行");
        }

        let quotes = Arc::new(quotes);
        *self.snapshot_cache.lock().await = Some((Instant::now(), Arc::clone(&quotes)));
        Ok(quotes)
    }

    /// 从快照里挑出指定代码的报价。
    fn pick(quotes: &[Quote], code: &str) -> Option<Quote> {
        quotes.iter().find(|q| q.code == code).cloned()
    }

    /// 按代码取单只报价(`thscodes` 查询)—— **不拉全市场**。
    ///
    /// 个股详情页每 15 秒轮询一次报价。全市场快照是 6000 行(约 5MB JSON),
    /// 每 15 秒下载并解析一次 = 上游配额与进程内存的双重压力, 慢的时候
    /// 请求直接超时 —— 个股页就变成一片 500。
    async fn quote_by_code(&self, code: &str) -> AppResult<Quote> {
        let thscode = self.to_thscode(code);
        let (rows, server_ts) = self
            .client
            .price_snapshot(&[thscode])
            .await
            .map_err(map_err)?;
        let fetched_ms = if server_ts > 0 {
            server_ts
        } else {
            chrono::Utc::now().timestamp_millis()
        };
        rows.iter()
            .filter_map(|row| mapping::snapshot_row_to_quote(row, fetched_ms))
            .find(|q| q.code == code)
            .ok_or_else(|| AppError::UpstreamDataSource(format!("扶摇快照不含该标的: {code}")))
    }
}

/// 扶摇错误 → 应用错误。
/// 未覆盖标的(UnknownSymbol)由调用方单独处理, 不落到这里。
fn map_err(e: FuyaoError) -> AppError {
    AppError::UpstreamDataSource(e.to_string())
}

/// 从全市场快照聚合出市场统计。**纯函数** —— 可单测。
///
/// 口径与 TickFlow 的 `stats()` 完全一致(同样的 ±0.3 容差、同样的涨跌停
/// 比例、同样的 ±0.05 平盘线), 所以换源不改变数字的含义。
fn stats_from_quotes(quotes: &[Quote]) -> MarketStats {
    let mut advance = 0u32;
    let mut decline = 0u32;
    let mut limit_up = 0u32;
    let mut limit_down = 0u32;
    let mut flat = 0u32;
    let mut total_amount = 0.0f64;
    for q in quotes.iter() {
        // 涨跌停比例按板块定 —— 主板 10%、创业板/科创板 20%、北交所 30%。
        let limit = crate::models::codes::limit_pct(&q.code);
        if q.change_pct >= limit - 0.3 {
            limit_up += 1;
        } else if q.change_pct <= -limit + 0.3 {
            limit_down += 1;
        }
        if q.change_pct > 0.05 {
            advance += 1;
        } else if q.change_pct < -0.05 {
            decline += 1;
        } else {
            flat += 1;
        }
        total_amount += q.amount;
    }
    let count = (advance + decline + flat) as f64;
    MarketStats {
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
        timestamp: chrono::Utc::now().with_timezone(&CST),
    }
}

/// 从全市场快照排出榜单。**纯函数** —— 可单测。
///
/// 排序口径只有一套 —— 见 `models::market::rank_quotes`(TickFlow 适配器同款)。
fn rank_from_quotes(quotes: &[Quote], rank_type: &str, limit: u32) -> RankResponse {
    if !crate::models::market::RANK_TYPES.contains(&rank_type) {
        tracing::warn!(rank_type = %rank_type, "fuyao rank: unknown type, defaulting to gainers");
    }
    let items = crate::models::market::rank_quotes(quotes, rank_type, limit);
    let rank_type = match rank_type {
        "gainers" | "losers" | "amount" | "volume" | "turnover" => rank_type.to_string(),
        _ => "gainers".to_string(),
    };
    RankResponse {
        rank_type,
        items,
        as_of: chrono::Utc::now().with_timezone(&CST),
        nd_window: crate::models::market::ND_WINDOW,
    }
}

#[async_trait]
impl MarketSource for FuyaoProvider {
    fn name(&self) -> &'static str {
        "fuyao"
    }

    fn supports(&self, dataset: Dataset) -> bool {
        matches!(
            dataset,
            Dataset::Realtime
                | Dataset::Indices
                // 市场统计与榜单是**全市场快照的聚合** —— 快照里有每个标的的
                // 涨跌幅/成交额/成交量, 聚合出来即可, 不需要独立端点。
                | Dataset::Stats
                | Dataset::Rank
                | Dataset::Financials
                | Dataset::DailyBars
                | Dataset::AdjFactor
        )
    }

    /// 委托给 KeyProbe 实现(注册表只认 MarketSource, 避免向下转型)。
    async fn probe_api_key(&self, api_key: &str) -> Option<(bool, String)> {
        Some(KeyProbe::probe_api_key(self, api_key).await)
    }

    /// 交易时段状态。
    ///
    /// 扶摇没有独立的 status 端点, 这里按本地墙钟判定(与 tickflow 适配器的兜底同口径)。
    async fn status(&self) -> AppResult<MarketStatus> {
        let now = chrono::Utc::now().with_timezone(&CST);
        let (hh, mm) = (now.hour(), now.minute());
        let t = hh * 60 + mm;
        let is_trading =
            (9 * 60 + 30..=11 * 60 + 30).contains(&t) || (13 * 60..=15 * 60).contains(&t);
        let session = if !is_trading {
            MarketSession::Closed
        } else if t <= 11 * 60 + 30 {
            MarketSession::Morning
        } else {
            MarketSession::Afternoon
        };
        Ok(MarketStatus {
            is_trading,
            session,
            server_time: now,
            last_data_update: now,
            data_source: "fuyao".into(),
            delay_seconds: 15,
        })
    }

    /// 全市场快照(按涨跌幅降序取前 N)。
    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>> {
        let quotes = self.full_snapshot().await?;
        let mut out = (*quotes).clone();
        out.sort_by(|a, b| {
            b.change_pct
                .partial_cmp(&a.change_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if top_n != u32::MAX {
            out.truncate(top_n as usize);
        }
        Ok(out)
    }

    /// 单标的报价。
    async fn quote(&self, code: &str) -> AppResult<Quote> {
        // ★ 按代码取, 不拉全市场 —— 个股详情页每 15 秒轮询一次报价,
        //   全市场快照是 6000 行(约 5MB JSON), 每 15 秒下载并解析一次
        //   = 上游配额与进程内存的双重压力, 慢的时候请求直接超时。
        match self.quote_by_code(code).await {
            Ok(q) => Ok(q),
            Err(e) => {
                // 按代码取失败(上游不认这个参数 / 标的未覆盖)—— 退回全市场。
                tracing::warn!(err = %e, code, "扶摇按代码取报价失败 —— 退回全市场快照");
                let quotes = self.full_snapshot().await?;
                Self::pick(&quotes, code).ok_or(AppError::UpstreamDataSource(format!(
                    "扶摇快照不含该标的: {code}"
                )))
            }
        }
    }

    /// 批量报价 —— 按代码分批取(≤100 只/批), 失败退回全市场快照。
    async fn quotes_batch(&self, symbols: &[String]) -> AppResult<Vec<Quote>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: Vec<Quote> = Vec::with_capacity(symbols.len());
        for chunk in symbols.chunks(super::client::PRICE_BATCH_LIMIT) {
            let thscodes: Vec<String> = chunk.iter().map(|s| self.to_thscode(s)).collect();
            match self.client.price_snapshot(&thscodes).await {
                Ok((rows, server_ts)) => {
                    let fetched_ms = if server_ts > 0 {
                        server_ts
                    } else {
                        chrono::Utc::now().timestamp_millis()
                    };
                    out.extend(
                        rows.iter()
                            .filter_map(|row| mapping::snapshot_row_to_quote(row, fetched_ms)),
                    );
                }
                Err(e) => {
                    // 按代码取失败 —— 退回全市场快照(老路径)。
                    tracing::warn!(err = %e, "扶摇按代码批量取报价失败 —— 退回全市场快照");
                    let quotes = self.full_snapshot().await?;
                    return Ok(symbols
                        .iter()
                        .filter_map(|s| Self::pick(&quotes, s))
                        .collect());
                }
            }
        }
        Ok(out)
    }

    /// 全部标的的报价。
    async fn universe_quotes(&self) -> AppResult<Vec<Quote>> {
        Ok((*self.full_snapshot().await?).clone())
    }

    /// 全市场涨跌幅(从快照聚合)。
    async fn market_changes(&self) -> AppResult<std::collections::HashMap<String, (String, f64)>> {
        let quotes = self.full_snapshot().await?;
        Ok(quotes
            .iter()
            .map(|q| (q.code.clone(), (q.name.clone(), q.change_pct)))
            .collect())
    }

    /// K 线。扶摇只有日线 —— 周/月线返回空(路由本就不会选扶摇做前端 K 线)。
    async fn kline(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<KlineResponse> {
        if period != "day" {
            tracing::warn!(period, "扶摇只提供日线, 该周期返回空");
            return Ok(KlineResponse {
                period: period.to_string(),
                code: code.to_string(),
                bars: Vec::new(),
                indicators: Default::default(),
            });
        }
        let bars = self.daily_bars_for(code, from, to).await?;
        Ok(KlineResponse {
            period: period.to_string(),
            code: code.to_string(),
            bars,
            indicators: Default::default(),
        })
    }

    /// 分时 —— 扶摇无分钟线。
    async fn intraday(&self, _code: &str) -> AppResult<Vec<IntradayPoint>> {
        Ok(Vec::new())
    }

    /// 历史分时 —— 扶摇无分钟线。
    async fn intraday_on(&self, _code: &str, _date: &str) -> AppResult<Vec<IntradayPoint>> {
        Ok(Vec::new())
    }

    /// 财务数据。
    ///
    /// 取数顺序: 利润表(取最新报告期) → 资产负债表 → 现金流量表 → 指标接口。
    /// 扶摇无股本接口, `total_shares` / `float_shares` 恒空;
    /// `ocfps` 无对应上游字段, 置 `None`(不启发式补全)。
    async fn financials(&self, code: &str) -> AppResult<Financials> {
        let thscode = self.to_thscode(code);
        let income = self
            .client
            .financial_statements(StatementKind::Income, &thscode, 1)
            .await
            .map_err(map_err)?;
        let Some(first) = income.first() else {
            return Ok(Financials {
                period_end: None,
                announce_date: None,
                eps: None,
                bps: None,
                ocfps: None,
                roe: None,
                roa: None,
                gross_margin: None,
                net_margin: None,
                revenue_yoy: None,
                net_income_yoy: None,
                debt_to_asset_ratio: None,
                revenue: None,
                net_income: None,
                total_assets: None,
                total_liabilities: None,
                total_equity: None,
                net_operating_cash_flow: None,
                capex: None,
                total_shares: None,
                float_shares: None,
                listing_date: None,
            });
        };

        let period_end = self.date_field(first, "period_end_ms");
        let announce_date = self.date_field(first, "report_date_ms");
        let eps = field_f64(first, "basic_eps");
        let revenue = field_f64(first, "operating_income");
        let net_income = field_f64(first, "net_profit");

        let balance = self
            .client
            .financial_statements(StatementKind::BalanceSheet, &thscode, 1)
            .await
            .map_err(map_err)?;
        let cash = self
            .client
            .financial_statements(StatementKind::CashFlow, &thscode, 1)
            .await
            .map_err(map_err)?;

        let mut out = Financials {
            period_end: period_end.clone(),
            announce_date,
            eps,
            bps: None,
            ocfps: None,
            roe: None,
            roa: None,
            gross_margin: None,
            net_margin: None,
            revenue_yoy: None,
            net_income_yoy: None,
            debt_to_asset_ratio: None,
            revenue,
            net_income,
            total_assets: balance.first().and_then(|b| field_f64(b, "assets_total")),
            total_liabilities: balance.first().and_then(|b| field_f64(b, "total_debt")),
            total_equity: balance
                .first()
                .and_then(|b| field_f64(b, "holder_equity_total")),
            net_operating_cash_flow: cash.first().and_then(|c| field_f64(c, "act_cash_flow_net")),
            capex: cash
                .first()
                .and_then(|c| field_f64(c, "pay_fixed_assets_etc_cash")),
            total_shares: None,
            float_shares: None,
            listing_date: None,
        };

        // 指标接口: report=yyyy-N, N 由 fiscal_period(Q1..Q4/FY) 推出。
        if let Some(report) = report_key(first) {
            match self.client.financial_indicators(&thscode, &report).await {
                Ok(abilities) => {
                    for ability in abilities {
                        let Some(indicators) = ability.get("indicators").and_then(|i| i.as_array())
                        else {
                            continue;
                        };
                        for ind in indicators {
                            let Some(index_id) = ind.get("index_id").and_then(|i| i.as_str())
                            else {
                                continue;
                            };
                            let Some(value) = ind.get("value").and_then(|v| v.as_f64()) else {
                                continue;
                            };
                            match index_id {
                                "index_weighted_avg_roe" => out.roe = Some(value),
                                "total_assets_net_ratio" => out.roa = Some(value),
                                "sale_gross_margin" => out.gross_margin = Some(value),
                                "sale_net_interest_ratio" => out.net_margin = Some(value),
                                "assets_debt_ratio" => out.debt_to_asset_ratio = Some(value),
                                "calculate_operating_income_yoy_growth_ratio" => {
                                    out.revenue_yoy = Some(value)
                                }
                                "calculate_parent_holder_net_profit_yoy_growth_ratio" => {
                                    out.net_income_yoy = Some(value)
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Err(e) => {
                    // 指标缺失不影响报表 —— 记警告继续。
                    tracing::warn!(symbol = %thscode, err = %e, "扶摇财务指标拉取失败");
                }
            }
        }

        // bps: 扶摇不直接给, 用「最新价 / pb_mrq」反推(同源同刻)。
        out.bps = self.derive_bps(code).await;
        Ok(out)
    }

    /// 除权因子 —— 扶摇**不直接给因子**, 只给除权事件(分红/送股/配股)。
    ///
    /// 推导链(与参考实现同口径):
    ///
    /// ```text
    /// 单标的除权事件 → 同日拆行合并 → 取除权日前收盘价 P
    ///   → 参考价 ref = (P − D + AR·AP) / (1 + S + AR)   (half-up 2 位)
    ///   → ex_factor = P / ref                          (单事件比值, 非累积)
    ///   → 涨跌停自检: 复权后除权日涨跌幅超出板限(±2% 容差) → 剔除
    /// ```
    ///
    /// 单事件比值与 TickFlow 的 `/v1/klines/ex-factors` 同口径 —— 累积链由消费方
    /// 按事件顺序相乘得到。
    async fn adj_factors(&self, symbols: &[String]) -> AppResult<AdjFactorBatch> {
        if symbols.is_empty() {
            return Ok(AdjFactorBatch::default());
        }
        let today = chrono::Utc::now().with_timezone(&CST).date_naive();
        let mut out: Vec<AdjFactorRow> = Vec::new();
        // 推不出比值的事件(缺前收盘 / 缺参考价 / 涨跌停自检不过)——
        // 报回去,由同步层记账;静默丢掉会让累积链少乘一段。
        let mut dropped: Vec<AdjFactorDrop> = Vec::new();

        for sym in symbols {
            let thscode = self.to_thscode(sym);
            let rows = match self
                .client
                .adjustment_events(
                    &thscode,
                    ADJ_EVENTS_SINCE,
                    &today.format("%Y-%m-%d").to_string(),
                )
                .await
            {
                Ok(rows) => rows,
                // 该源不覆盖此标的 → 跳过, 不影响其它标的。
                Err(FuyaoError::UnknownSymbol { .. }) => continue,
                Err(e) => return Err(map_err(e)),
            };

            let events: Vec<mapping::AdjEvent> = rows
                .iter()
                .filter_map(mapping::adj_event)
                // 未来已公告的事件没有前收盘价 —— 留给后续滚动窗口补。
                .filter(|e| e.ex_date <= today)
                .collect();
            let events = mapping::merge_adj_events(events);
            if events.is_empty() {
                continue;
            }

            // 前收盘价: 取事件窗口前后的原始日K(不复权)。
            let first = events.first().map(|e| e.ex_date).unwrap_or(today);
            let last = events.last().map(|e| e.ex_date).unwrap_or(today);
            let start = first - chrono::Duration::days(PREV_CLOSE_LOOKBACK_DAYS);
            let closes = match self.closes_in_window(&thscode, start, last).await {
                Ok(c) => c,
                Err(FuyaoError::UnknownSymbol { .. }) => continue,
                Err(e) => return Err(map_err(e)),
            };
            if closes.is_empty() {
                tracing::warn!(symbol = %thscode, "扶摇除权因子: 原始日K为空, 跳过");
                continue;
            }

            let bare = mapping::bare_code(&thscode).unwrap_or_else(|| sym.clone());
            let limit = crate::models::codes::limit_pct(&bare) / 100.0;
            let (rows, skips) = mapping::derive_adj_factors(&bare, &events, &closes, limit);
            out.extend(rows);
            dropped.extend(skips);
        }

        out.sort_by(|a, b| a.code.cmp(&b.code).then(a.trade_date.cmp(&b.trade_date)));
        Ok(AdjFactorBatch { rows: out, dropped })
    }

    /// 指数行情。
    ///
    /// 指数列表复用 tickflow 适配器的固定 4 只(上证/深证/创业板/科创综指)。
    /// 扶摇无北交所指数 —— 混进去会让整批失败, 这里直接过滤。
    async fn indices(&self) -> AppResult<Vec<IndexQuote>> {
        let wanted: Vec<String> = INDEX_SYMBOLS
            .iter()
            .filter(|s| !s.ends_with(".BJ"))
            .map(|s| s.to_string())
            .collect();
        let (rows, server_ts) = self.client.index_snapshot(&wanted).await.map_err(map_err)?;

        let fetched_ms = if server_ts > 0 {
            server_ts
        } else {
            chrono::Utc::now().timestamp_millis()
        };
        let ts: DateTime<chrono::FixedOffset> =
            DateTime::from_timestamp(fetched_ms.div_euclid(1000), 0)
                .unwrap_or_else(chrono::Utc::now)
                .with_timezone(&CST);

        let mut out = Vec::new();
        for row in &rows {
            let Some(sym) = row.get("thscode").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(code) = mapping::project_symbol(sym) else {
                continue;
            };
            let price = row
                .get("last_price")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let prev_close = row
                .get("prev_price")
                .or_else(|| row.get("prev_close_price"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let change = row
                .get("price_change")
                .and_then(|v| v.as_f64())
                .unwrap_or(price - prev_close);
            let change_pct = row
                .get("price_change_ratio_pct")
                .and_then(|v| v.as_f64())
                .unwrap_or_else(|| {
                    if prev_close != 0.0 {
                        change / prev_close * 100.0
                    } else {
                        0.0
                    }
                });
            let name = INDEX_NAMES
                .get(
                    INDEX_SYMBOLS
                        .iter()
                        .position(|s| *s == sym)
                        .unwrap_or(usize::MAX),
                )
                .copied()
                .unwrap_or("")
                .to_string();
            out.push(IndexQuote {
                code,
                name,
                price,
                change,
                change_pct,
                timestamp: ts,
            });
        }
        Ok(out)
    }

    /// 市场统计(涨跌家数 / 涨停跌停 / 成交额)—— 从全市场快照派生。
    ///
    /// 扶摇没有独立的「市场统计」端点, 但这些数字本来就是**全市场快照的聚合**
    /// —— 每个标的的涨跌幅与成交额都在快照里。口径与 TickFlow 的实现完全一致
    /// (同样的 ±0.3 容差、同样的涨跌停比例), 所以换源不改变数字的含义。
    async fn stats(&self) -> AppResult<MarketStats> {
        let quotes = self.full_snapshot().await?;
        Ok(stats_from_quotes(&quotes))
    }

    /// 涨跌幅榜 / 跌幅榜 / 成交量榜 / 换手率榜 —— 从全市场快照排序。
    ///
    /// 与 TickFlow 的实现同口径: 排序键一样, 名次从 1 开始, 取前 `limit` 条。
    async fn rank(&self, rank_type: &str, limit: u32) -> AppResult<RankResponse> {
        let snapshot = self.full_snapshot().await?;
        Ok(rank_from_quotes(&snapshot, rank_type, limit))
    }

    /// 行业成分 —— 扶摇无该端点。
    async fn board_constituents(&self) -> AppResult<Vec<crate::models::market::Board>> {
        Ok(Vec::new())
    }

    /// 自由流通股本 —— 扶摇无股本接口。
    async fn float_shares(&self, _code: &str) -> Option<f64> {
        None
    }

    /// 日K 批量同步 —— 扶摇的批量日K 接口(每次 ≤10 只)。
    ///
    /// 「上游不覆盖某标的」只跳过该标的; 其它错误整体失败(保留上一轮数据)。
    async fn daily_bars_batch(
        &self,
        symbols: &[String],
        count: u32,
    ) -> AppResult<Vec<DailyBarRow>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        // 多取 60% 的自然日, 覆盖停牌与节假日。
        let days = ((count as f64) * 1.6).ceil() as i64 + 10;
        let end = chrono::Utc::now().with_timezone(&CST).date_naive();
        let start = end - chrono::Duration::days(days);
        let start_ms = mapping::ms_of_date(start);
        let end_ms = mapping::ms_of_date(end);

        let mut out: Vec<DailyBarRow> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();

        for chunk in symbols.chunks(DAILY_BATCH) {
            let ths: Vec<String> = chunk.iter().map(|s| self.to_thscode(s)).collect();
            let grouped = match self
                .client
                .historical_kline_batch(&ths, start_ms, end_ms)
                .await
            {
                Ok(g) => g,
                Err(e) => {
                    tracing::warn!(err = %e, "扶摇批量日K不可用, 回退单只接口");
                    std::collections::HashMap::new()
                }
            };
            for sym in chunk {
                let thscode = self.to_thscode(sym);
                let rows = match grouped.get(&thscode) {
                    Some(rows) => rows.clone(),
                    None => {
                        // 批量缺组 → 逐只补查。
                        match self
                            .client
                            .historical_kline(&thscode, start_ms, end_ms)
                            .await
                        {
                            Ok(rows) => rows,
                            Err(FuyaoError::UnknownSymbol { .. }) => {
                                // 该源不覆盖此标的 → 跳过, 保留本地历史。
                                skipped.push(sym.clone());
                                continue;
                            }
                            Err(e) => return Err(map_err(e)),
                        }
                    }
                };
                let bare = mapping::bare_code(&thscode).unwrap_or_else(|| sym.clone());
                for row in &rows {
                    if let Some(d) = mapping::kline_row_to_daily(&bare, row) {
                        out.push(d);
                    }
                }
            }
        }

        if !skipped.is_empty() {
            tracing::info!(count = skipped.len(), "扶摇未覆盖的标的已跳过");
        }
        Ok(out)
    }

    /// 标的维表 —— 扶摇无该端点。
    /// 标的资料 —— 走**估值快照**(按代码查, ≤100 只/批)。
    ///
    /// ★ 扶摇没有「标的维表」端点, 但估值快照是按代码查的 —— 它至少能给出
    ///   **名称**。新上市的标的在静态维表里还没有(同步时上游还没它),
    ///   只有这类实时接口知道 —— 没有它, 榜单上就是一行没有名字的股票。
    ///
    /// 上游没给的字段一律留空(不编)。
    async fn instruments_batch(&self, symbols: &[String]) -> AppResult<Vec<InstrumentInfo>> {
        if symbols.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: Vec<InstrumentInfo> = Vec::with_capacity(symbols.len());
        for chunk in symbols.chunks(super::client::PRICE_BATCH_LIMIT) {
            let thscodes: Vec<String> = chunk.iter().map(|s| self.to_thscode(s)).collect();
            let rows = self
                .client
                .valuations_snapshot(&thscodes)
                .await
                .map_err(map_err)?;
            out.extend(rows.iter().filter_map(mapping::valuation_row_to_instrument));
        }
        Ok(out)
    }
}

#[async_trait]
impl KeyProbe for FuyaoProvider {
    /// 用候选 Key 实探一次(设置页「先探后存」)。
    ///
    /// ★ reason 里绝不回显 Key。
    async fn probe_api_key(&self, api_key: &str) -> (bool, String) {
        // 用同一个基址探 —— 部署可能指向自建网关。
        let client = FuyaoClient::new(
            api_key,
            Some(self.client.base_url().to_string()),
            Duration::from_secs(10),
        );
        match client.probe().await {
            Ok(()) => (true, "ok".to_string()),
            Err(e) => (false, format!("Key 无效或网络失败: {e}")),
        }
    }
}

impl FuyaoProvider {
    /// 项目符号(SH600519) → 扶摇代码(600519.SH)。
    fn to_thscode(&self, code: &str) -> String {
        let t = code.trim().to_uppercase();
        if let Some((bare, suffix)) = t.split_once('.') {
            return format!("{bare}.{suffix}");
        }
        if t.len() == 8 {
            return format!("{}.{}", &t[2..], &t[..2]);
        }
        if t.len() == 6 {
            return format!("{}.{}", t, crate::models::codes::exchange_of(&t));
        }
        t
    }

    /// 报表行里的 `*ms` → YYYY-MM-DD。
    fn date_field(&self, row: &serde_json::Value, key: &str) -> Option<String> {
        let ms = row.get(key).and_then(|v| v.as_i64())?;
        mapping::date_of_ms(ms).map(|d: NaiveDate| d.format("%Y-%m-%d").to_string())
    }

    /// 单标的日K(供 kline 的 day 分支用)。
    async fn daily_bars_for(
        &self,
        code: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<Vec<crate::models::market::KlineBar>> {
        let thscode = self.to_thscode(code);
        let parse = |raw: Option<&str>, fallback: NaiveDate| -> NaiveDate {
            raw.and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
                .unwrap_or(fallback)
        };
        let today = chrono::Utc::now().with_timezone(&CST).date_naive();
        let end = parse(to, today);
        let start = parse(from, end - chrono::Duration::days(365));

        let rows = self
            .client
            .historical_kline(
                &thscode,
                mapping::ms_of_date(start),
                mapping::ms_of_date(end),
            )
            .await
            .map_err(map_err)?;

        let bare = mapping::bare_code(&thscode).unwrap_or_else(|| code.to_string());
        let mut bars = Vec::with_capacity(rows.len());
        for row in &rows {
            let Some(d) = mapping::kline_row_to_daily(&bare, row) else {
                continue;
            };
            bars.push(crate::models::market::KlineBar {
                ts: d.trade_date,
                open: d.open,
                high: d.high,
                low: d.low,
                close: d.close,
                volume: d.volume,
                amount: d.amount,
            });
        }
        Ok(bars)
    }

    /// bps = 最新价 / pb_mrq(估值快照, 每次 ≤100 只)。
    async fn derive_bps(&self, code: &str) -> Option<f64> {
        let thscode = self.to_thscode(code);
        let rows = self
            .client
            .valuations_snapshot(std::slice::from_ref(&thscode))
            .await
            .ok()?;
        let pb = rows
            .iter()
            .find_map(|r| r.get("pb_mrq").and_then(|v| v.as_f64()))
            .filter(|v| *v != 0.0)?;

        // 用快照里的最新价(复用全市场快照缓存)。
        let quotes = self.full_snapshot().await.ok()?;
        let last = Self::pick(&quotes, code)?.price;
        if last <= 0.0 {
            return None;
        }
        Some(last / pb)
    }

    /// 原始日K的收盘价(不复权) —— 日期 → 收盘价。
    ///
    /// 上游单次窗口上限 10 年, 超出由本层分片(节流在 client 里统一做)。
    /// 这是**原始价** —— 用复权价推导因子会变成循环论证。
    async fn closes_in_window(
        &self,
        thscode: &str,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<BTreeMap<NaiveDate, f64>, FuyaoError> {
        let mut out: BTreeMap<NaiveDate, f64> = BTreeMap::new();
        let mut cursor = start;
        while cursor <= end {
            let chunk_end =
                std::cmp::min(end, cursor + chrono::Duration::days(HIST_CHUNK_DAYS - 1));
            let rows = self
                .client
                .historical_kline(
                    thscode,
                    mapping::ms_of_date(cursor),
                    mapping::ms_of_date(chunk_end),
                )
                .await?;
            for row in &rows {
                let Some(ms) = row.get("date_ms").and_then(|v| v.as_i64()) else {
                    continue;
                };
                let Some(date) = mapping::date_of_ms(ms) else {
                    continue;
                };
                let Some(close) = row.get("close_price").and_then(|v| v.as_f64()) else {
                    continue;
                };
                out.insert(date, close);
            }
            cursor = chunk_end + chrono::Duration::days(1);
        }
        Ok(out)
    }
}

/// 报表行的数值字段。
fn field_f64(row: &serde_json::Value, key: &str) -> Option<f64> {
    row.get(key).and_then(|v| v.as_f64())
}

/// 指标接口的 report 参数(`yyyy-N`)。
///
/// `fiscal_period` 形如 `Q1`..`Q4`/`FY`;
/// `FY` 映射成 4(年报期)。
fn report_key(row: &serde_json::Value) -> Option<String> {
    let year = row.get("fiscal_year").and_then(|v| v.as_i64())?;
    let period = row.get("fiscal_period").and_then(|v| v.as_str())?;
    let quarter = match period.trim().to_uppercase().as_str() {
        "FY" => 4,
        other => other.trim_start_matches('Q').parse::<i64>().ok()?,
    };
    if !(1..=4).contains(&quarter) {
        return None;
    }
    Some(format!("{year}-{quarter}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thscode_conversion_round_trips_project_forms() {
        let p = FuyaoProvider::new("k", None);
        assert_eq!(p.to_thscode("SH600519"), "600519.SH");
        assert_eq!(p.to_thscode("SZ000001"), "000001.SZ");
        assert_eq!(p.to_thscode("600519.SH"), "600519.SH");
        // 裸码 → 交易所由代码前缀推断。
        assert_eq!(p.to_thscode("600519"), "600519.SH");
        assert_eq!(p.to_thscode("000001"), "000001.SZ");
    }

    #[test]
    fn supports_exactly_the_declared_datasets() {
        let p = FuyaoProvider::new("k", None);
        for d in [
            Dataset::Realtime,
            Dataset::Indices,
            // 市场统计与榜单是全市场快照的聚合 —— 不需要独立端点。
            Dataset::Stats,
            Dataset::Rank,
            Dataset::Financials,
            Dataset::DailyBars,
            // 除权因子: 扶摇给事件, 因子按交易所公式推导。
            Dataset::AdjFactor,
        ] {
            assert!(p.supports(d), "{} should be supported", d.id());
        }
        for d in [
            Dataset::Kline,
            Dataset::Intraday,
            Dataset::Boards,
            Dataset::Instruments,
        ] {
            assert!(!p.supports(d), "{} should NOT be supported", d.id());
        }
    }

    /// 造一条报价 —— 只填聚合用得到的字段。
    fn q(code: &str, change_pct: f64, amount: f64, volume: i64) -> Quote {
        Quote {
            code: code.to_string(),
            name: format!("标的{code}"),
            price: 10.0,
            change: 0.0,
            change_pct,
            open: 10.0,
            prev_close: 10.0,
            high: 10.0,
            low: 10.0,
            volume,
            amount,
            turnover_pct: Some(1.0),
            pe_ttm: None,
            pb: None,
            timestamp: chrono::Utc::now().with_timezone(&CST),
        }
    }

    #[test]
    fn market_stats_aggregate_the_snapshot() {
        let quotes = vec![
            q("SH600519", 10.0, 1_000.0, 100),  // 主板涨停
            q("SZ000001", -10.0, 2_000.0, 200), // 主板跌停
            q("SZ300433", 1.0, 3_000.0, 300),   // 创业板 +1%
            q("SH600000", 0.0, 4_000.0, 400),   // 平盘
        ];
        let stats = stats_from_quotes(&quotes);
        assert_eq!(stats.advance, 2, "涨停与 +1% 都算上涨");
        assert_eq!(stats.decline, 1);
        assert_eq!(stats.flat, 1);
        assert_eq!(stats.limit_up, 1, "主板 10% 涨停");
        assert_eq!(stats.limit_down, 1);
        assert_eq!(stats.total_amount, 10_000.0);
        assert_eq!(stats.avg_amount, 2_500.0);
    }

    #[test]
    fn market_stats_use_the_board_specific_price_limit() {
        // 创业板 20% —— +15% 不是涨停, 但 +20% 是。
        let quotes = vec![q("SZ300433", 15.0, 1.0, 1)];
        assert_eq!(stats_from_quotes(&quotes).limit_up, 0);
        let quotes = vec![q("SZ300433", 20.0, 1.0, 1)];
        assert_eq!(stats_from_quotes(&quotes).limit_up, 1);
    }

    #[test]
    fn rank_sorts_by_the_requested_key() {
        let quotes = vec![
            q("SH600519", 1.0, 100.0, 10),
            q("SZ000001", 5.0, 900.0, 90),
            q("SZ300433", 3.0, 500.0, 50),
        ];

        let gainers = rank_from_quotes(&quotes, "gainers", 10);
        assert_eq!(gainers.rank_type, "gainers");
        assert_eq!(gainers.items[0].code, "SZ000001");
        assert_eq!(gainers.items[0].rank, 1);

        let losers = rank_from_quotes(&quotes, "losers", 10);
        assert_eq!(losers.items[0].code, "SH600519");

        // 成交额榜按**成交额**排, 不是成交量。
        let amount = rank_from_quotes(&quotes, "amount", 10);
        assert_eq!(amount.rank_type, "amount");
        assert_eq!(amount.items[0].code, "SZ000001");

        let volume = rank_from_quotes(&quotes, "volume", 10);
        assert_eq!(volume.items[0].code, "SZ000001");

        // 未知类型回落涨幅榜。
        let unknown = rank_from_quotes(&quotes, "nope", 10);
        assert_eq!(unknown.rank_type, "gainers");
        assert_eq!(unknown.items[0].code, "SZ000001");

        // limit 生效 —— 只取前 N 条。
        let top2 = rank_from_quotes(&quotes, "gainers", 2);
        assert_eq!(top2.items.len(), 2);
        assert_eq!(top2.items[1].rank, 2);
    }

    #[test]
    fn report_key_maps_fiscal_period_to_year_quarter() {
        let row = serde_json::json!({"fiscal_year": 2026, "fiscal_period": "Q3"});
        assert_eq!(report_key(&row).as_deref(), Some("2026-3"));
        // FY = 年报期 → 4
        let row = serde_json::json!({"fiscal_year": 2025, "fiscal_period": "FY"});
        assert_eq!(report_key(&row).as_deref(), Some("2025-4"));
        // 缺字段 / 非法值 → None
        assert_eq!(report_key(&serde_json::json!({})), None);
        assert_eq!(
            report_key(&serde_json::json!({"fiscal_year": 2026, "fiscal_period": "Q9"})),
            None
        );
    }
}
