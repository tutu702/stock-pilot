//! 数据源 Provider 契约 —— 上游无关的行情接口与能力声明。
//!
//! 本模块是「数据源插件机制」的底座:
//!
//! * [`Dataset`] —— 能力路由的最小粒度。路由偏好、设置页能力矩阵、
//!   `data_source_route` 表主键三处共用同一套 snake_case id。
//! * [`MarketSource`] —— 上游无关的行情接口。原先定义在
//!   `adapters/tickflow.rs`, 现搬到本模块, 由 tickflow.rs 重导出,
//!   既有调用点无需改动。
//! * [`ProviderManifest`] —— 源的元数据(设置页卡片 + 能力声明)。
//! * [`KeyProbe`] —— 可选能力: 让设置页「先探后存」校验凭据。
//!
//! 实现方(TickFlow / 扶摇)必须在本 trait 边界完成:
//!
//! * 代码格式桥接(上游格式 → 项目格式, 项目用 `SH600519` / 裸码 `600519`)
//! * 单位换算(`volume` 手 / `change_pct` 百分数 / `amount` 元)
//! * 时间口径(全部 CST)
//!
//! 数据集的归属是唯一的: 每个 trait 方法只属于一个 Dataset,
//! 接线时按该归属查表解析生效源(见 `services::data_source`)。

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AppResult;
use crate::models::market::{
    AdjFactorBatch, AdjFactorRow, Board, DailyBarRow, Financials, IndexQuote, InstrumentInfo,
    IntradayPoint, KlineResponse, MarketStats, MarketStatus, Quote, RankResponse,
};

/// 数据集 —— 能力路由的最小粒度。
///
/// 声明是「数据集级」的,不是资产类型级: 声明 `Realtime` 即接管整个
/// 全市场实时轮询(含指数部分)。源不提供某数据集时, 该能力自动回退默认源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dataset {
    /// 实时快照(全市场 / 批量报价 / 涨跌幅分布)
    Realtime,
    /// 指数行情
    Indices,
    /// 前端 K 线接口(日线 / 周线 / 月线)
    Kline,
    /// 日K 批量同步 —— 写 daily_bars 表, 策略引擎/指标/复盘的数据底座
    ///
    /// ★ 与 Kline 分开: 前者要周/月线(单标的一次取全), 后者只要日线
    ///   (全市场批量落库)。两者对上游能力的要求不同, 必须独立路由。
    DailyBars,
    /// 分时(当日分钟)
    Intraday,
    /// 财务报表
    Financials,
    /// 除权因子(除权日的价格调整比值)
    AdjFactor,
    /// 市场统计(涨跌家数 / 成交额)
    Stats,
    /// 涨跌幅榜 / 成交额榜
    Rank,
    /// 行业成分(板块)
    Boards,
    /// 标的维表(名称 / 股本 / 上市日)
    Instruments,
}

impl Dataset {
    /// 全部数据集 —— 设置页能力矩阵与路由表的全集。
    pub const ALL: [Dataset; 11] = [
        Dataset::Realtime,
        Dataset::Indices,
        Dataset::Kline,
        Dataset::DailyBars,
        Dataset::Intraday,
        Dataset::Financials,
        Dataset::AdjFactor,
        Dataset::Stats,
        Dataset::Rank,
        Dataset::Boards,
        Dataset::Instruments,
    ];

    /// 路由键 —— snake_case 名, 与 serde 序列化结果一致。
    ///
    /// 这是整条链路的**唯一路由键**: 路由表主键、`PUT /routes` body 键、
    /// 能力矩阵 `id`、`resolve()` 入参四处同名同值。
    pub fn id(self) -> &'static str {
        match self {
            Dataset::Realtime => "realtime",
            Dataset::Indices => "indices",
            Dataset::Kline => "kline",
            Dataset::DailyBars => "daily_bars",
            Dataset::Intraday => "intraday",
            Dataset::Financials => "financials",
            Dataset::AdjFactor => "adj_factor",
            Dataset::Stats => "stats",
            Dataset::Rank => "rank",
            Dataset::Boards => "boards",
            Dataset::Instruments => "instruments",
        }
    }

    /// 设置页展示名。
    pub fn label(self) -> &'static str {
        match self {
            Dataset::Realtime => "实时行情",
            Dataset::Indices => "指数行情",
            Dataset::Kline => "日K",
            Dataset::DailyBars => "日K同步",
            Dataset::Intraday => "分时",
            Dataset::Financials => "财务数据",
            Dataset::AdjFactor => "除权因子",
            Dataset::Stats => "市场统计",
            Dataset::Rank => "涨跌幅榜",
            Dataset::Boards => "行业成分",
            Dataset::Instruments => "标的维表",
        }
    }

    /// 设置页展示的一句话说明。
    pub fn desc(self) -> &'static str {
        match self {
            Dataset::Realtime => "全市场实时快照",
            Dataset::Indices => "指数实时行情",
            Dataset::Kline => "个股 K 线(日/周/月)",
            Dataset::DailyBars => "全市场日K落库(策略引擎底座)",
            Dataset::Intraday => "当日分时",
            Dataset::Financials => "财务指标与三大报表",
            Dataset::AdjFactor => "前复权计算基准",
            Dataset::Stats => "涨跌家数与成交额",
            Dataset::Rank => "涨跌幅/成交额排行",
            Dataset::Boards => "行业成分与板块排名",
            Dataset::Instruments => "名称/股本/上市日",
        }
    }

    /// 由路由键反查数据集。未知 id 返回 `None`。
    pub fn from_id(raw: &str) -> Option<Dataset> {
        let raw = raw.trim();
        Dataset::ALL.into_iter().find(|d| d.id() == raw)
    }
}

/// Provider 能力接口 —— 上游无关的行情数据契约。
///
/// 实现方必须在 trait 边界完成代码格式桥接、单位换算与时间口径归一,
/// 让下游(services / 存储 / 前端)只面对一种数据形状。
#[async_trait]
pub trait MarketSource: Send + Sync + 'static {
    /// 源的稳定标识 —— 也是路由偏好里引用的名字(如 "tickflow" / "fuyao")。
    fn name(&self) -> &'static str;

    /// 该源提供哪些数据集。路由层据此判断「生效源能否真正提供该能力」。
    ///
    /// 未声明的数据集 → 该能力自动回退默认源(不是错误, 是能力路由语义)。
    fn supports(&self, dataset: Dataset) -> bool;

    /// 用候选凭据实探一次上游 —— 设置页「先探后存」。
    ///
    /// 默认 `None` —— 不支持界面配置 Key 的源不实现。
    /// 实现了 `KeyProbe` 的源覆写此方法即可(见 `KeyProbe` 的说明)。
    async fn probe_api_key(&self, _api_key: &str) -> Option<(bool, String)> {
        None
    }

    /// 上游自述的交易时段状态。
    async fn status(&self) -> AppResult<MarketStatus>;

    /// 全市场快照(按涨跌幅降序取前 N)。
    async fn snapshot(&self, top_n: u32) -> AppResult<Vec<Quote>>;

    /// 单标的报价。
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

    /// K 线(period: 1m/5m/15m/30m/1h/day/week/month)。
    async fn kline(
        &self,
        code: &str,
        period: &str,
        from: Option<&str>,
        to: Option<&str>,
    ) -> AppResult<KlineResponse>;

    /// 当日分时。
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

    /// 指数行情。
    async fn indices(&self) -> AppResult<Vec<IndexQuote>>;

    /// 市场统计(涨跌家数 / 成交额)。
    async fn stats(&self) -> AppResult<MarketStats>;

    /// 涨跌幅榜 / 成交额榜。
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

    /// The ex-rights factors of several instruments.
    ///
    /// One row per ex-date: `ex_factor` is the ratio between the close
    /// before the event and the exchange reference price (> 1.0 for a
    /// cash dividend). Sources without the concept return an empty list —
    /// the capability matrix tells the UI which sources can serve it.
    ///
    /// ★ The batch carries the events the source **dropped** as well: a
    ///   dropped event is a missing link in the cumulative chain, so the
    ///   sync layer has to record it (`adj_factor_sync_log`) instead of
    ///   letting the adjusted prices quietly come out wrong.
    async fn adj_factors(&self, _symbols: &[String]) -> AppResult<AdjFactorBatch> {
        Ok(AdjFactorBatch::default())
    }
}

/// 一个数据源的元数据 —— 设置页卡片、能力矩阵用。
#[derive(Debug, Clone)]
pub struct ProviderManifest {
    /// 源的稳定标识(与 `MarketSource::name()` 一致)。
    pub name: &'static str,
    /// 设置页显示名。
    pub display_name: &'static str,
    /// 该源提供的数据集(与 `supports()` 一致, 冗余存一份便于 UI 序列化)。
    pub datasets: &'static [Dataset],
    /// 凭据的环境变量名 —— 声明后设置页给 Key 输入框。
    pub api_key_env: Option<&'static str>,
    /// 官网 / 申请地址。
    pub homepage: Option<&'static str>,
    /// 一句话介绍。
    pub description: &'static str,
    /// 缺依赖时的安装提示。
    pub install_hint: &'static str,
    /// 计费标识(如 "points")。
    pub billing: Option<&'static str>,
    /// 源类别 —— "builtin"(内置) / "plugin"(第三方)。
    pub kind: &'static str,
    /// 源当前是否可用(依赖/凭据就绪)。不可用的源不进能力矩阵的 candidates。
    /// 源当前是否可用(依赖/凭据就绪)。不可用的源不进能力矩阵的 candidates,
    /// 也不会被路由解析到 —— 它在注册表里只有元数据。
    pub available: bool,
    /// 不可用的原因(供 UI 展示)。
    pub status: String,
    /// 行情轮询节奏覆盖 —— 全局默认 15s(4 次/分钟)。
    /// `None` = 跟随全局; 只允许放慢(配额紧张时), 不提供比全局更快的通道。
    pub refresh_interval: Option<Duration>,
}

/// 可探测凭据的源实现这个 trait —— 设置页「先探后存」用。
///
/// 实现它之后, 再把同样的逻辑覆写到 `MarketSource::probe_api_key` 上
/// (注册表只认 `MarketSource`, 避免对 trait 对象做向下转型)。
#[async_trait]
pub trait KeyProbe: Send + Sync {
    /// 用候选 Key 实探一次上游。返回 (是否有效, 原因)。
    ///
    /// ★ 不得把 Key 写进 reason —— 错误信息会回显给前端。
    async fn probe_api_key(&self, api_key: &str) -> (bool, String);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dataset_ids_are_unique_and_round_trip() {
        let mut ids = std::collections::HashSet::new();
        for d in Dataset::ALL {
            assert!(ids.insert(d.id()), "duplicate dataset id {}", d.id());
            // serde 的 snake_case 必须与 id() 一致 —— 路由键贯通前后端的前提。
            let json = serde_json::to_string(&d).unwrap();
            assert_eq!(json, format!("\"{}\"", d.id()));
            assert_eq!(Dataset::from_id(d.id()), Some(d));
        }
        assert_eq!(ids.len(), Dataset::ALL.len());
    }

    #[test]
    fn dataset_from_id_rejects_unknown() {
        assert_eq!(Dataset::from_id("nope"), None);
        assert_eq!(Dataset::from_id(""), None);
        // 大小写与空白不宽容 —— 路由键是精确匹配。
        assert_eq!(Dataset::from_id("Realtime"), None);
        assert_eq!(Dataset::from_id(" realtime "), Some(Dataset::Realtime));
    }

    #[test]
    fn every_dataset_has_a_label_and_desc() {
        for d in Dataset::ALL {
            assert!(!d.label().is_empty(), "{} missing label", d.id());
            assert!(!d.desc().is_empty(), "{} missing desc", d.id());
        }
    }
}
