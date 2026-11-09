//! Key price level types.
//!
//! `GET /api/v1/stocks/:code/levels` returns the price levels grouped by
//! category (成交密集区 / 枢轴点 / 前高前低 / 布林带 / Keltner 三档 /
//! ATR 通道 / 缺口 / 斐波那契 / 整数关口) plus the band curves the chart
//! draws on top of the candles.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A single price level.
///
/// `level_type` is the group key the frontend toggles; `side` tells the
/// panel whether the level sits above (`resistance`), below (`support`)
/// or on top of (`neutral`) the current price. `rank` only exists for the
/// pivot group — 0 = P, 1 = R1/S1, 2 = R2/S2, 3 = R3/S3 — and drives the
/// "档位" filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceLevel {
    pub value: f64,
    pub label: String,
    #[serde(rename = "type")]
    pub level_type: String,
    pub side: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rank: Option<u8>,
}

/// A band sampled per day — the upper / lower rails of a moving channel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BandSeries {
    pub upper: Vec<Option<f64>>,
    pub lower: Vec<Option<f64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mid: Option<Vec<Option<f64>>>,
}

/// The ATR channel around the close.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AtrSeries {
    pub stop_loss: Vec<Option<f64>>,
    pub take_profit: Vec<Option<f64>>,
}

/// The band curves drawn over the candles.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LevelSeries {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boll: Option<BandSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keltner_s: Option<BandSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keltner_m: Option<BandSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keltner_l: Option<BandSeries>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atr: Option<AtrSeries>,
}

/// Full payload of `GET /api/v1/stocks/:code/levels`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelsResponse {
    pub code: String,
    pub close: Option<f64>,
    /// Trading dates of the analysed window — 1:1 with the series vectors.
    pub dates: Vec<String>,
    pub levels: BTreeMap<String, Vec<PriceLevel>>,
    pub series: LevelSeries,
}
