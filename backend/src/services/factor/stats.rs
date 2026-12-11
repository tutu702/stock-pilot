//! 因子检验的**统计内核**（方案 §6.6）—— 纯函数，零 async、零 IO。
//!
//! 这一层只做「数字」：
//!
//! | 函数 | 口径 | 对齐 |
//! | :--- | :--- | :--- |
//! | [`newey_west_t`] | Newey-West HAC t（Bartlett 核，`lag = 1` 写死） | TSP `stats_v2.py:27-58` |
//! | [`naive_t`] | 朴素 t（样本标准差 `ddof=1`） | TSP `stats_v2.py:61-70` |
//! | [`normal_two_sided_p`] | 标准正态双侧 p = `erfc(|t|/√2)` | TSP `stats_v2.py:73-76` |
//! | [`bh_fdr_qvalues`] | 批内 Benjamini-Hochberg 步进 q 值 | TSP `stats_v2.py:79-101` |
//!
//! ★ **口径分歧必须写进报告的 `limitations`**（方案 §6.6 末段）：
//!   TSP 的 docstring 主张滞后 `L = h`（h = 前向收益天数），代码却恒传
//!   `lag = 1`。horizon = 3/5 时 IC 序列有 h-1 阶移动平均自相关，`lag = 1`
//!   **低估标准误 → 高估 t** → 在 `|t_nw| ≥ 2` 的门槛下会放行假阳性。
//!   本模块把 `lag` 做成参数（默认 1），但**报告一律写 `nw_lag: 1`**。
//!
//! ★ 这里的数值必须与 TSP **逐位一致**（黄金向量锁在 `#[cfg(test)]` 里）：
//!   两个实现的浮点顺序不同就会差最后一位，而显著性判读恰好卡在
//!   `|t| = 2` / `q = 0.1` 这种边界上。

/// 正态分布双侧 p 值：`erfc(|t| / √2)`。
///
/// `f64::erfc` 在 stable Rust 上仍是 unstable（`float_erf` feature），
/// 所以走 `libm`（已经在依赖树里，见 `Cargo.toml` 的说明）。
pub fn normal_two_sided_p(t: f64) -> f64 {
    libm::erfc(t.abs() / std::f64::consts::SQRT_2)
}

/// Newey-West HAC 稳健 t 统计量（Bartlett 核）。
///
/// 返回 `(t 值, 均值, NW 标准误)`；样本不足（`n <= lag + 2`）、
/// `n < 3` 或长方差为 0 时返回 `None`（**不返回 0** —— 0 会被
/// 上层当成「显著但不显著」，那是假的）。
///
/// 口径与 TSP `stats_v2.newey_west_t` 逐字对齐：
/// `γ_l = (1/n) · Σ_{t=l+1..n} u_t · u_{t-l}`，
/// `S = γ_0 + 2·Σ_{l=1..lag} (1 - l/(lag+1))·γ_l`，`se = √(S/n)`。
pub fn newey_west_t(values: &[f64], lag: usize) -> Option<(f64, f64, f64)> {
    let clean = clean_values(values);
    let n = clean.len();
    if n <= lag + 2 || n < 3 {
        return None;
    }
    let mean = clean.iter().sum::<f64>() / n as f64;
    let centered: Vec<f64> = clean.iter().map(|v| v - mean).collect();

    // γ_l = (1/n)·Σ centered[t]·centered[t+l]
    let mut gamma = vec![0.0f64; lag + 1];
    for (l, slot) in gamma.iter_mut().enumerate() {
        let mut acc = 0.0f64;
        for (t, c) in centered.iter().take(n - l).enumerate() {
            acc += c * centered[t + l];
        }
        *slot = acc / n as f64;
    }

    // Bartlett 权重：w_l = 1 - l/(lag+1)
    let mut long_variance = gamma[0];
    for (l, g) in gamma.iter().enumerate().skip(1) {
        let weight = 1.0 - l as f64 / (lag as f64 + 1.0);
        long_variance += 2.0 * weight * g;
    }
    long_variance = long_variance.max(0.0);

    let nw_se = (long_variance / n as f64).sqrt();
    if nw_se == 0.0 {
        return None;
    }
    Some((mean / nw_se, mean, nw_se))
}

/// 朴素 t 统计量（样本标准差，`ddof = 1`）。
///
/// 与 TSP `stats_v2.naive_t` 对齐：样本不足 3 个或标准差为 0 时返回 `None`。
pub fn naive_t(values: &[f64]) -> Option<f64> {
    let clean = clean_values(values);
    let n = clean.len();
    if n < 3 {
        return None;
    }
    let mean = clean.iter().sum::<f64>() / n as f64;
    let variance = clean.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n as f64 - 1.0);
    let std = variance.sqrt();
    if std == 0.0 {
        return None;
    }
    Some(mean / (std / (n as f64).sqrt()))
}

/// Benjamini-Hochberg 步进法 q 值（与输入等长，`None` 透传）。
///
/// `m` 取**可检验假设数**（`None` / 非有限值不计入）；
/// `q_i = min over j≥rank_i { p_j · m / rank_j }`，从大到小单调回填。
pub fn bh_fdr_qvalues(pvalues: &[Option<f64>]) -> Vec<Option<f64>> {
    let mut indexed: Vec<(usize, f64)> = pvalues
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.filter(|v| v.is_finite()).map(|v| (i, v)))
        .collect();
    let mut out: Vec<Option<f64>> = vec![None; pvalues.len()];
    if indexed.is_empty() {
        return out;
    }
    let m = indexed.len();
    indexed.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut running_min = f64::INFINITY;
    for (reverse_rank, (index, p)) in indexed.iter().rev().enumerate() {
        let rank = (indexed.len() - reverse_rank) as f64;
        let candidate = p * m as f64 / rank;
        running_min = running_min.min(candidate);
        out[*index] = Some(running_min.min(1.0));
    }
    out
}

/// 去掉 `None` / `NaN` / `∞` 后的样本（TSP 的 `_clean_values`）。
fn clean_values(values: &[f64]) -> Vec<f64> {
    values.iter().copied().filter(|v| v.is_finite()).collect()
}

/// 均值（空样本 → `None`）。
pub fn mean(values: &[f64]) -> Option<f64> {
    let clean = clean_values(values);
    if clean.is_empty() {
        return None;
    }
    Some(clean.iter().sum::<f64>() / clean.len() as f64)
}

/// 总体标准差（`ddof = 0`，空样本或零方差 → `None`）。
///
/// IC 的 IR 口径固定用 `ddof = 0`（方案 §6.6），与样本标准差分开。
pub fn std_ddof0(values: &[f64]) -> Option<f64> {
    let clean = clean_values(values);
    if clean.is_empty() {
        return None;
    }
    let mean = clean.iter().sum::<f64>() / clean.len() as f64;
    let var = clean.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / clean.len() as f64;
    Some(var.sqrt())
}

/// 胜率：`mean(v > 0)`（空样本 → `None`）。
pub fn win_rate(values: &[f64]) -> Option<f64> {
    let clean = clean_values(values);
    if clean.is_empty() {
        return None;
    }
    Some(clean.iter().filter(|v| **v > 0.0).count() as f64 / clean.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// IC 序列黄金向量 —— 由 TSP `stats_v2.py` 在同一组输入上产出。
    const IC: [f64; 20] = [
        0.041, -0.018, 0.077, 0.012, -0.055, 0.031, 0.0, 0.024, -0.009, 0.063, 0.018, -0.027,
        0.045, 0.011, 0.0, -0.036, 0.052, 0.007, -0.014, 0.029,
    ];

    #[test]
    fn newey_west_matches_the_reference_golden_vector() {
        // TSP: stats_v2.newey_west_t(IC, 1) → (2.2044788026351774, 0.01255, 0.00569295562515641)
        let (t, mean, se) = newey_west_t(&IC, 1).expect("n = 20 is enough");
        assert!((t - 2.2044788026351774).abs() < 1e-12, "t = {t}");
        assert!((mean - 0.01255).abs() < 1e-15, "mean = {mean}");
        assert!((se - 0.00569295562515641).abs() < 1e-15, "se = {se}");
    }

    #[test]
    fn newey_west_with_a_different_lag_matches_the_reference() {
        // TSP: stats_v2.newey_west_t(IC, 2) → (2.9528505829058482, 0.01255, 0.004250130390156676)
        let (t, mean, se) = newey_west_t(&IC, 2).expect("n = 20 is enough");
        assert!((t - 2.9528505829058482).abs() < 1e-12, "t = {t}");
        assert!((mean - 0.01255).abs() < 1e-15, "mean = {mean}");
        assert!((se - 0.004250130390156676).abs() < 1e-15, "se = {se}");
    }

    #[test]
    fn naive_t_matches_the_reference_golden_vector() {
        // TSP: stats_v2.naive_t(IC) → 1.655994520466896
        let t = naive_t(&IC).expect("n = 20 is enough");
        assert!((t - 1.655994520466896).abs() < 1e-12, "t = {t}");
    }

    #[test]
    fn normal_two_sided_p_matches_the_reference_golden_vector() {
        // TSP: stats_v2.normal_two_sided_p(t)
        let cases: [(f64, f64); 7] = [
            (0.0, 1.0),
            (1.0, 0.31731050786291415),
            (1.959963984540054, 0.05000000000000004),
            (2.0, 0.04550026389635844),
            (2.5758293035489004, 0.01000000000000002),
            (3.5, 0.0004652581580710501),
            (10.0, 1.5239706048321186e-23),
        ];
        for (t, expected) in cases {
            let p = normal_two_sided_p(t);
            assert!(
                (p - expected).abs() <= expected.abs() * 1e-12 + 1e-300,
                "p({t}) = {p}, expected {expected}"
            );
        }
    }

    #[test]
    fn bh_fdr_matches_the_reference_golden_vector() {
        // TSP: stats_v2.bh_fdr_qvalues([...]) —— m = 11（None 不计入）
        let ps: Vec<Option<f64>> = vec![
            Some(0.001),
            Some(0.008),
            Some(0.039),
            Some(0.041),
            Some(0.042),
            Some(0.06),
            Some(0.074),
            Some(0.205),
            Some(0.212),
            Some(0.216),
            None,
            Some(0.9),
        ];
        let expected: Vec<Option<f64>> = vec![
            Some(0.011),
            Some(0.044),
            Some(0.09240000000000001),
            Some(0.09240000000000001),
            Some(0.09240000000000001),
            Some(0.10999999999999999),
            Some(0.11628571428571428),
            Some(0.23759999999999998),
            Some(0.23759999999999998),
            Some(0.23759999999999998),
            None,
            Some(0.9),
        ];
        let q = bh_fdr_qvalues(&ps);
        assert_eq!(q.len(), expected.len());
        for (i, (got, want)) in q.iter().zip(expected.iter()).enumerate() {
            match (got, want) {
                (None, None) => {}
                (Some(g), Some(w)) => {
                    assert!((g - w).abs() < 1e-12, "q[{i}] = {g}, expected {w}");
                }
                _ => panic!("q[{i}] = {got:?}, expected {want:?}"),
            }
        }
    }

    #[test]
    fn newey_west_refuses_to_invent_a_number() {
        // 样本不足 → None（不是 0）。0 会被上层当成「显著但不显著」。
        assert!(newey_west_t(&[0.1, 0.2], 1).is_none());
        assert!(newey_west_t(&[0.0, 0.0, 0.0, 0.0], 1).is_none());
        assert!(naive_t(&[1.0, 2.0]).is_none());
        assert!(naive_t(&[1.0, 1.0, 1.0]).is_none());
    }

    #[test]
    fn nan_and_infinity_are_dropped_before_computing() {
        let mut values = IC.to_vec();
        values.push(f64::NAN);
        values.push(f64::INFINITY);
        let (t, _, _) = newey_west_t(&values, 1).expect("still enough samples");
        assert!((t - 2.2044788026351774).abs() < 1e-12, "t = {t}");
    }

    #[test]
    fn bh_fdr_with_a_single_hypothesis_is_the_p_value_itself() {
        let q = bh_fdr_qvalues(&[Some(0.03)]);
        assert!((q[0].expect("q") - 0.03).abs() < 1e-15);
    }

    #[test]
    fn bh_fdr_with_no_testable_hypothesis_is_all_none() {
        let q = bh_fdr_qvalues(&[None, None]);
        assert_eq!(q, vec![None, None]);
    }

    #[test]
    fn ir_and_win_rate_use_the_ddof0_standard_deviation() {
        let values = [0.1, -0.1, 0.2, -0.2];
        let m = mean(&values).expect("mean");
        let s = std_ddof0(&values).expect("std");
        assert!((m - 0.0).abs() < 1e-15);
        // ddof=0：方差 = (0.01+0.01+0.04+0.04)/4 = 0.025
        assert!((s - 0.025f64.sqrt()).abs() < 1e-15);
        assert_eq!(win_rate(&values), Some(0.5));
    }
}
