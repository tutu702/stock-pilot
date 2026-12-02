//! 情绪评分 —— 维度 / 权重 / 区间的单一权威定义 + 可配置计算。
//!
//! 口径即配置：6 个维度各自由若干「指标 → 归一化区间 → 加权」子项合成，
//! 维度再按权重加权平均得到总分；档位阈值把分数映射为
//! 强势 / 偏暖 / 震荡 / 偏冷 / 冰点。
//!
//! 设计约束（与参考实现逐位一致，改动前先读测试）：
//!   - 出厂口径复现历史硬编码计算，逐位一致（所有子项权重和 = 1，维度等权）；
//!   - 子项权重在维度内**按权重和归一化**，用户改动权重不会因和不为 1 而畸变；
//!   - 用户配置与默认配置做逐字段合并，新增维度/子项时老配置自动补默认值；
//!   - 指标值缺失的维度取中性 50。
//!
//! 消费方：`services::market_overview`（看板总览 + 复盘情绪分）。

use serde::{Deserialize, Serialize};

use crate::models::recap::{EmotionRadarEntry, EmotionScore};

/// 档位：从高到低匹配。
pub const LABELS: [(&str, &str); 4] = [
    ("strong", "强势"),
    ("warm", "偏暖"),
    ("neutral", "震荡"),
    ("cold", "偏冷"),
];

/// 兜底档位（低于所有阈值）。
pub const FALLBACK_LABEL: &str = "冰点";
/// 中性分 —— 缺数维度一律取这个值。
pub const NEUTRAL: u8 = 50;

/// 一个指标子项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmotionTerm {
    /// 指标名，与 `EmotionMetrics` 的字段一一对应。
    pub key: String,
    pub label: String,
    pub weight: f64,
    /// 归一化下界。
    pub low: f64,
    /// 归一化上界。
    pub high: f64,
    #[serde(default)]
    pub unit: String,
}

/// 一个维度（6 个雷达顶点）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmotionDimension {
    pub key: String,
    pub label: String,
    pub weight: f64,
    /// 逆向维度：下跌越多分越低。
    #[serde(default)]
    pub invert: bool,
    pub terms: Vec<EmotionTerm>,
}

/// 完整口径配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmotionConfig {
    pub dimensions: Vec<EmotionDimension>,
    /// 档位阈值，键与 `LABELS` 对应。
    pub thresholds: std::collections::BTreeMap<String, f64>,
}

impl Default for EmotionConfig {
    fn default() -> Self {
        default_config()
    }
}

fn term(key: &str, label: &str, weight: f64, low: f64, high: f64, unit: &str) -> EmotionTerm {
    EmotionTerm {
        key: key.into(),
        label: label.into(),
        weight,
        low,
        high,
        unit: unit.into(),
    }
}

fn dim(
    key: &str,
    label: &str,
    weight: f64,
    invert: bool,
    terms: Vec<EmotionTerm>,
) -> EmotionDimension {
    EmotionDimension {
        key: key.into(),
        label: label.into(),
        weight,
        invert,
        terms,
    }
}

/// 出厂口径。
///
/// 维度顺序 = 雷达图顶点顺序 = 配置面板行序（三者共用，避免各处再排一遍）。
pub fn default_config() -> EmotionConfig {
    EmotionConfig {
        dimensions: vec![
            dim(
                "index",
                "指数",
                1.0,
                false,
                vec![term("avg_index_pct", "指数平均涨跌", 1.0, -2.5, 2.5, "%")],
            ),
            dim(
                "profit",
                "赚钱",
                1.0,
                false,
                vec![
                    term("up_pct", "上涨占比", 0.45, 20.0, 80.0, "%"),
                    term("avg_pct", "平均涨跌", 0.25, -2.0, 2.0, "%"),
                    term("median_pct", "中位涨跌", 0.20, -2.0, 2.0, "%"),
                    term("strong_diff_pct", "强涨强跌占比差", 0.10, -8.0, 8.0, "%"),
                ],
            ),
            dim(
                "money",
                "量能",
                1.0,
                false,
                vec![
                    term("avg_vol_ratio", "平均量比", 0.70, 0.6, 1.8, ""),
                    term("high_vol_pct", "放量股占比", 0.30, 2.0, 12.0, "%"),
                ],
            ),
            dim(
                "speculation",
                "投机",
                1.0,
                false,
                vec![
                    term("limit_up", "涨停家数", 0.25, 5.0, 90.0, "家"),
                    term("seal_rate", "封板率", 0.35, 30.0, 85.0, "%"),
                    term("max_boards", "最高连板", 0.25, 1.0, 8.0, "板"),
                    term("tier2_count", "2板及以上", 0.15, 0.0, 30.0, "家"),
                ],
            ),
            dim(
                "resilience",
                "抗跌",
                1.0,
                true,
                vec![
                    term("down_pct", "下跌占比", 0.55, 20.0, 80.0, "%"),
                    term("strong_down_pct", "强跌占比", 0.45, 1.0, 12.0, "%"),
                ],
            ),
            dim(
                "mainline",
                "主线",
                1.0,
                false,
                vec![
                    term("mainline_avg", "主线平均涨跌", 0.65, -0.5, 3.0, "%"),
                    term("mainline_cover_pct", "主线覆盖率", 0.35, 1.0, 12.0, "%"),
                ],
            ),
        ],
        thresholds: [
            ("strong".to_string(), 70.0),
            ("warm".to_string(), 55.0),
            ("neutral".to_string(), 45.0),
            ("cold".to_string(), 30.0),
        ]
        .into_iter()
        .collect(),
    }
}

/// The metrics the score is computed from. `None` = 「本轮不可用」
/// —— 该子项会被跳过（而不是当作 0），整维度都缺数时取中性 50。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EmotionMetrics {
    pub avg_index_pct: Option<f64>,
    pub up_pct: Option<f64>,
    pub avg_pct: Option<f64>,
    pub median_pct: Option<f64>,
    pub strong_diff_pct: Option<f64>,
    pub avg_vol_ratio: Option<f64>,
    pub high_vol_pct: Option<f64>,
    pub limit_up: Option<f64>,
    pub seal_rate: Option<f64>,
    pub max_boards: Option<f64>,
    pub tier2_count: Option<f64>,
    pub down_pct: Option<f64>,
    pub strong_down_pct: Option<f64>,
    pub mainline_avg: Option<f64>,
    pub mainline_cover_pct: Option<f64>,
}

impl EmotionMetrics {
    /// 取某个子项的指标值。
    pub fn get(&self, key: &str) -> Option<f64> {
        let v = match key {
            "avg_index_pct" => self.avg_index_pct,
            "up_pct" => self.up_pct,
            "avg_pct" => self.avg_pct,
            "median_pct" => self.median_pct,
            "strong_diff_pct" => self.strong_diff_pct,
            "avg_vol_ratio" => self.avg_vol_ratio,
            "high_vol_pct" => self.high_vol_pct,
            "limit_up" => self.limit_up,
            "seal_rate" => self.seal_rate,
            "max_boards" => self.max_boards,
            "tier2_count" => self.tier2_count,
            "down_pct" => self.down_pct,
            "strong_down_pct" => self.strong_down_pct,
            "mainline_avg" => self.mainline_avg,
            "mainline_cover_pct" => self.mainline_cover_pct,
            _ => None,
        };
        v.filter(|x| x.is_finite())
    }
}

/// 指标 → 0..=100 归一化分。
pub fn score_of(value: Option<f64>, low: f64, high: f64) -> u8 {
    if high <= low {
        return NEUTRAL;
    }
    let Some(v) = value.filter(|x| x.is_finite()) else {
        return NEUTRAL;
    };
    let raw = ((v - low) / (high - low) * 100.0).round();
    raw.clamp(0.0, 100.0) as u8
}

/// 用户配置 → 完整配置（逐字段合并，缺项补默认）。
///
/// 合并粒度到 term：用户改过的权重/区间生效，未提及的字段沿用出厂值。
/// 维度/子项数量与 key 以出厂定义为准（不支持增删指标 —— 指标值由计算方
/// 提供，凭空新增的 key 取不到数）。
pub fn merge_config(raw: Option<&EmotionConfig>) -> EmotionConfig {
    let mut merged = default_config();
    let Some(raw) = raw else { return merged };

    for dim in merged.dimensions.iter_mut() {
        let Some(user_dim) = raw.dimensions.iter().find(|d| d.key == dim.key) else {
            continue;
        };
        if user_dim.weight.is_finite() && user_dim.weight >= 0.0 {
            dim.weight = user_dim.weight;
        }
        for term in dim.terms.iter_mut() {
            let Some(user_term) = user_dim.terms.iter().find(|t| t.key == term.key) else {
                continue;
            };
            for (dst, src) in [
                (&mut term.weight, user_term.weight),
                (&mut term.low, user_term.low),
                (&mut term.high, user_term.high),
            ] {
                if src.is_finite() {
                    *dst = src;
                }
            }
        }
    }

    for (key, value) in &raw.thresholds {
        if let Some(slot) = merged.thresholds.get_mut(key) {
            if value.is_finite() {
                *slot = *value;
            }
        }
    }
    normalize_thresholds(&mut merged.thresholds);
    merged
}

/// 阈值夹到 0..=100 并保证降序（强 >= 暖 >= 震荡 >= 冷）。
///
/// 用户可能把「强势」填得比「偏暖」还低，那样档位区间为空、标签永远错。
/// 按数值重排回填，既保留用户意图的相对关系，也保证映射单调。
fn normalize_thresholds(th: &mut std::collections::BTreeMap<String, f64>) {
    for value in th.values_mut() {
        if !value.is_finite() {
            *value = NEUTRAL as f64;
        } else {
            *value = value.clamp(0.0, 100.0);
        }
    }
    let mut values: Vec<f64> = th.values().copied().collect();
    values.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
    for ((key, _), value) in LABELS.iter().zip(values) {
        th.insert((*key).to_string(), value);
    }
}

/// 总分 → 档位标签。
pub fn label_of(score: u8, thresholds: &std::collections::BTreeMap<String, f64>) -> String {
    for (key, name) in LABELS {
        let threshold = thresholds.get(key).copied().unwrap_or(0.0);
        if score as f64 >= threshold {
            return name.to_string();
        }
    }
    FALLBACK_LABEL.to_string()
}

/// 单个维度 → 0..=100。
fn dimension_value(dim: &EmotionDimension, metrics: &EmotionMetrics) -> u8 {
    let mut total_weight = 0.0_f64;
    let mut acc = 0.0_f64;
    for term in &dim.terms {
        let Some(value) = metrics.get(&term.key) else {
            continue; // 该指标本次不可用 → 跳过，不当作 0
        };
        let weight = term.weight.max(0.0);
        if weight <= 0.0 {
            continue;
        }
        acc += score_of(Some(value), term.low, term.high) as f64 * weight;
        total_weight += weight;
    }
    if total_weight <= 0.0 {
        return NEUTRAL;
    }
    // 权重和已是 1 时不做除法：出厂口径的 0.45+0.25+0.20+0.10 在浮点下是
    // 0.9999999999999999，除一趟会把恰好落在 .5 的值推过舍入边界，使默认
    // 结果与历史实现差 1 分。改过权重时才归一化（此时结果本就该变）。
    let weighted = if (total_weight - 1.0).abs() < 1e-9 {
        acc
    } else {
        acc / total_weight
    };
    if dim.invert {
        // 先取整再取反（而非 round(100 - x)）：两者在 x 的小数部分恰为 .5 时
        // 结果可差 1，出厂口径必须与历史实现逐位一致。
        100 - weighted.round() as u8
    } else {
        weighted.round() as u8
    }
}

/// 指标 + 配置 → 情绪分。
pub fn compute(metrics: &EmotionMetrics, config: Option<&EmotionConfig>) -> EmotionScore {
    let cfg = merge_config(config);

    let mut radar = Vec::with_capacity(cfg.dimensions.len());
    let mut dims: Vec<(&EmotionDimension, u8)> = Vec::with_capacity(cfg.dimensions.len());
    for dim in &cfg.dimensions {
        let value = dimension_value(dim, metrics);
        radar.push(EmotionRadarEntry {
            key: dim.key.clone(),
            label: dim.label.clone(),
            value,
        });
        dims.push((dim, value));
    }

    // 等权时直接取整数均值：权重在均值里本就约掉，而对整数走补偿求和是
    // 精确累加 —— 走 `int * 1.0` 会引入浮点误差，让恰好落在 .5 的总分
    // 被舍到另一侧。改过权重时才走加权分支。
    let weights: Vec<f64> = dims.iter().map(|(d, _)| d.weight).collect();
    let equal = !weights.is_empty() && weights.iter().all(|w| (w - weights[0]).abs() < 1e-12);
    let score: u8 = if equal {
        let sum: u32 = dims.iter().map(|(_, v)| *v as u32).sum();
        (sum as f64 / dims.len() as f64).round() as u8
    } else {
        let total_weight: f64 = weights.iter().sum();
        if total_weight > 0.0 {
            let acc: f64 = dims
                .iter()
                .zip(weights.iter())
                .map(|((_, v), w)| *v as f64 * w)
                .sum();
            (acc / total_weight).round() as u8
        } else if !dims.is_empty() {
            let sum: u32 = dims.iter().map(|(_, v)| *v as u32).sum();
            (sum as f64 / dims.len() as f64).round() as u8
        } else {
            NEUTRAL
        }
    };

    EmotionScore {
        score,
        label: label_of(score, &cfg.thresholds),
        radar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_metrics() -> EmotionMetrics {
        EmotionMetrics {
            avg_index_pct: Some(0.5),
            up_pct: Some(55.0),
            avg_pct: Some(0.3),
            median_pct: Some(0.2),
            strong_diff_pct: Some(1.5),
            avg_vol_ratio: Some(1.1),
            high_vol_pct: Some(5.0),
            limit_up: Some(40.0),
            seal_rate: Some(70.0),
            max_boards: Some(4.0),
            tier2_count: Some(10.0),
            down_pct: Some(40.0),
            strong_down_pct: Some(4.0),
            mainline_avg: Some(1.2),
            mainline_cover_pct: Some(8.0),
        }
    }

    #[test]
    fn score_of_clamps_and_neutralises() {
        assert_eq!(score_of(Some(0.0), 0.0, 10.0), 0);
        assert_eq!(score_of(Some(10.0), 0.0, 10.0), 100);
        assert_eq!(score_of(Some(-5.0), 0.0, 10.0), 0);
        assert_eq!(score_of(Some(50.0), 0.0, 10.0), 100);
        assert_eq!(score_of(None, 0.0, 10.0), NEUTRAL);
        // Degenerate range → neutral, never a division by zero.
        assert_eq!(score_of(Some(5.0), 5.0, 5.0), NEUTRAL);
    }

    #[test]
    fn missing_metrics_make_the_dimension_neutral() {
        let metrics = EmotionMetrics::default();
        let score = compute(&metrics, None);
        // Every dimension has no data → every dimension is 50 → total 50.
        assert_eq!(score.score, NEUTRAL);
        assert_eq!(score.radar.len(), 6);
        assert!(score.radar.iter().all(|r| r.value == NEUTRAL));
    }

    #[test]
    fn equal_weights_average_the_dimensions() {
        let score = compute(&full_metrics(), None);
        let expected: u32 = score.radar.iter().map(|r| r.value as u32).sum();
        let mean = (expected as f64 / score.radar.len() as f64).round() as u8;
        assert_eq!(score.score, mean);
    }

    #[test]
    fn resilience_dimension_is_inverted() {
        let cfg = default_config();
        let resilience = cfg
            .dimensions
            .iter()
            .find(|d| d.key == "resilience")
            .expect("resilience dimension");
        assert!(resilience.invert);

        // A market where everything is down should score LOW on 抗跌.
        let mut metrics = full_metrics();
        metrics.down_pct = Some(90.0);
        metrics.strong_down_pct = Some(30.0);
        let down = compute(&metrics, None);
        let resilience_value = down
            .radar
            .iter()
            .find(|r| r.key == "resilience")
            .map(|r| r.value)
            .expect("radar entry");
        assert!(resilience_value < 20, "got {resilience_value}");
    }

    #[test]
    fn config_override_changes_the_score_but_keeps_shape() {
        let mut cfg = default_config();
        cfg.dimensions
            .iter_mut()
            .find(|d| d.key == "profit")
            .expect("profit dimension")
            .weight = 3.0;
        let base = compute(&full_metrics(), None);
        let weighted = compute(&full_metrics(), Some(&cfg));
        assert_eq!(base.radar.len(), weighted.radar.len());
        // The profit dimension itself is unchanged — only the total moves.
        let base_profit = base.radar.iter().find(|r| r.key == "profit").unwrap().value;
        let weighted_profit = weighted
            .radar
            .iter()
            .find(|r| r.key == "profit")
            .unwrap()
            .value;
        assert_eq!(base_profit, weighted_profit);
    }

    #[test]
    fn thresholds_are_normalised_to_a_monotonic_order() {
        let mut cfg = default_config();
        cfg.thresholds.insert("strong".into(), 10.0);
        cfg.thresholds.insert("warm".into(), 90.0);
        let merged = merge_config(Some(&cfg));
        let strong = merged.thresholds["strong"];
        let warm = merged.thresholds["warm"];
        let neutral = merged.thresholds["neutral"];
        let cold = merged.thresholds["cold"];
        assert!(strong >= warm && warm >= neutral && neutral >= cold);
    }

    #[test]
    fn label_thresholds_map_scores_to_bands() {
        let mut th = std::collections::BTreeMap::new();
        th.insert("strong".into(), 70.0);
        th.insert("warm".into(), 55.0);
        th.insert("neutral".into(), 45.0);
        th.insert("cold".into(), 30.0);
        assert_eq!(label_of(90, &th), "强势");
        assert_eq!(label_of(60, &th), "偏暖");
        assert_eq!(label_of(50, &th), "震荡");
        assert_eq!(label_of(35, &th), "偏冷");
        assert_eq!(label_of(10, &th), "冰点");
    }
}
