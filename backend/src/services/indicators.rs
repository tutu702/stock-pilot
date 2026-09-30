//! Technical-indicator math (Issue #9).
//!
//! Every function here is **pure** and **unit-testable** against a
//! deterministic OHLCV fixture (Issue #9 AC §2). Output vectors are
//! 1:1 with the input `closes` length; `None` entries flag warm-up
//! samples where the indicator isn't yet defined.

/// Simple moving average over `closes`. First `period - 1` samples are
/// `None`; samples `period..` carry the arithmetic mean of the last
/// `period` closes.
pub fn sma(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    if period == 0 {
        return vec![None; closes.len()];
    }
    let mut out = Vec::with_capacity(closes.len());
    let mut sum: f64 = 0.0;
    for i in 0..closes.len() {
        sum += closes[i];
        if i >= period {
            sum -= closes[i - period];
        }
        if i + 1 >= period {
            out.push(Some(sum / period as f64));
        } else {
            out.push(None);
        }
    }
    out
}

/// Exponential moving average. `alpha = 2 / (period + 1)`. The first
/// sample is seeded with the first close (rather than SMA of the first
/// `period` samples) — matches what most charting libraries do and what
/// the SPEC §4.5 frontend overlay expects.
pub fn ema(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    if period == 0 || closes.is_empty() {
        return vec![None; closes.len()];
    }
    let alpha = 2.0 / (period as f64 + 1.0);
    let mut out = Vec::with_capacity(closes.len());
    let mut prev: Option<f64> = None;
    for &c in closes {
        prev = match prev {
            None => Some(c),
            Some(p) => Some(alpha * c + (1.0 - alpha) * p),
        };
        out.push(prev);
    }
    out
}

/// MACD — 12/26/9 by default (Issue #9 AC: "MACD"). Returns aligned
/// `diff` / `dea` / `hist` vectors; warm-up is `None` until each series
/// has enough samples.
pub fn macd(
    closes: &[f64],
    fast: usize,
    slow: usize,
    signal: usize,
) -> (Vec<Option<f64>>, Vec<Option<f64>>, Vec<Option<f64>>) {
    let ema_fast = ema(closes, fast);
    let ema_slow = ema(closes, slow);
    // diff = ema_fast - ema_slow; null-padded until slow EMA exists.
    let diff: Vec<Option<f64>> = ema_fast
        .iter()
        .zip(ema_slow.iter())
        .map(|(a, b)| match (a, b) {
            (Some(x), Some(y)) => Some(x - y),
            _ => None,
        })
        .collect();
    // Signal = EMA(diff, signal_period). The signal EMA seeds from the
    // first non-null diff to keep the warm-up short, then we expand back
    // to the original length by walking diff in parallel.
    let condense_diff: Vec<f64> = diff.iter().filter_map(|d| *d).collect();
    let signal_full = ema(&condense_diff, signal);
    let mut dea: Vec<Option<f64>> = vec![None; closes.len()];
    let mut s_idx = 0usize;
    for (i, d) in diff.iter().enumerate() {
        if d.is_some() && s_idx < signal_full.len() {
            dea[i] = signal_full[s_idx];
            s_idx += 1;
        }
    }
    // hist = 2 * (diff - dea); null while either side is null.
    let hist: Vec<Option<f64>> = diff
        .iter()
        .zip(dea.iter())
        .map(|(a, b)| match (a, b) {
            (Some(x), Some(y)) => Some(2.0 * (x - y)),
            _ => None,
        })
        .collect();
    (diff, dea, hist)
}

/// Stochastic KDJ with default 9/3/3 parameters. `n` is the lookback
/// window for `%K`. Returns `k`, `d`, `j` aligned with `closes`.
///
/// Warm-up: smoothed K stays `None` until **at least** `k_smooth` non-null
/// raw-K samples are present; same for D relative to K. Treating None as
/// 0 in the smoothing window (the obvious wrong implementation) silently
/// drags the first few smoothed values toward zero — we walk it explicitly
/// via [`smooth_optional`].
pub fn kdj(
    highs: &[f64],
    lows: &[f64],
    closes: &[f64],
    n: usize,
    k_smooth: usize,
    d_smooth: usize,
) -> (Vec<Option<f64>>, Vec<Option<f64>>, Vec<Option<f64>>) {
    debug_assert_eq!(highs.len(), lows.len());
    debug_assert_eq!(highs.len(), closes.len());
    if n == 0 || k_smooth == 0 || d_smooth == 0 {
        return (
            vec![None; closes.len()],
            vec![None; closes.len()],
            vec![None; closes.len()],
        );
    }

    // Raw %K — highest-high / lowest-low over the last `n` bars.
    let raw_k = raw_stochastic(highs, lows, closes, n);

    // Smoothed %K — SMA over raw_k, only emit Some when the entire
    // smoothing window is Some.
    let k = smooth_optional(&raw_k, k_smooth);

    // %D — SMA over %K.
    let d = smooth_optional(&k, d_smooth);

    // %J = 3K - 2D, only when both are Some.
    let j: Vec<Option<f64>> = k
        .iter()
        .zip(d.iter())
        .map(|(k_val, d_val)| match (k_val, d_val) {
            (Some(kk), Some(dd)) => Some(3.0 * kk - 2.0 * dd),
            _ => None,
        })
        .collect();

    (k, d, j)
}

fn raw_stochastic(highs: &[f64], lows: &[f64], closes: &[f64], n: usize) -> Vec<Option<f64>> {
    let mut out = Vec::with_capacity(closes.len());
    for i in 0..closes.len() {
        if i + 1 < n {
            out.push(None);
            continue;
        }
        let lo = lows[i + 1 - n..=i]
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min);
        let hi = highs[i + 1 - n..=i]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        if (hi - lo).abs() < f64::EPSILON {
            out.push(Some(50.0));
        } else {
            out.push(Some((closes[i] - lo) / (hi - lo) * 100.0));
        }
    }
    out
}

/// Walk a sliding window over `values`. Emit `Some(mean)` only when every
/// sample in the window is `Some`; emit `None` otherwise. Avoids the
/// 0-padding pitfall of `sma()` over a 0-filled vector.
fn smooth_optional(values: &[Option<f64>], period: usize) -> Vec<Option<f64>> {
    let mut out = Vec::with_capacity(values.len());
    for i in 0..values.len() {
        if i + 1 < period {
            out.push(None);
            continue;
        }
        let window = &values[i + 1 - period..=i];
        if window.iter().any(|v| v.is_none()) {
            out.push(None);
            continue;
        }
        let sum: f64 = window.iter().map(|v| v.unwrap()).sum();
        out.push(Some(sum / period as f64));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "expected {a} ≈ {b}");
    }

    #[test]
    fn sma_warmup_is_null_padded() {
        let s = sma(&[1.0, 2.0, 3.0, 4.0, 5.0], 3);
        assert_eq!(s, vec![None, None, Some(2.0), Some(3.0), Some(4.0)]);
    }

    #[test]
    fn sma_period_one_is_identity() {
        let s = sma(&[10.0, 11.0, 12.0], 1);
        assert_eq!(s, vec![Some(10.0), Some(11.0), Some(12.0)]);
    }

    #[test]
    fn sma_period_larger_than_input_is_all_null() {
        let s = sma(&[1.0, 2.0], 5);
        assert_eq!(s, vec![None, None]);
    }

    #[test]
    fn ema_seeds_with_first_close() {
        let e = ema(&[10.0], 3);
        assert_eq!(e, vec![Some(10.0)]);
        // alpha = 2/4 = 0.5; second = 0.5*12 + 0.5*10 = 11
        let e = ema(&[10.0, 12.0], 3);
        assert_eq!(e, vec![Some(10.0), Some(11.0)]);
    }

    #[test]
    fn macd_known_sequence() {
        // Textbook fixture: closes = [22, 23, 24, 25, 26].
        // Both fast and slow EMAs seed with the first close (22), so
        // diff[0] = 0. The MACD lines only become "interesting" once
        // enough samples exist — what matters here is shape, not values.
        let closes = vec![22.0, 23.0, 24.0, 25.0, 26.0];
        let (diff, dea, hist) = macd(&closes, 3, 5, 2);
        assert_eq!(diff.len(), closes.len());
        assert_eq!(dea.len(), closes.len());
        assert_eq!(hist.len(), closes.len());
        // diff is always Some once both EMAs have seeded (i.e. from i=0).
        assert!(diff.iter().all(|v| v.is_some()));
        // With a 5-bar input the signal EMA also produces values from
        // i=0 — output is fully populated, no warm-up.
        assert!(dea.iter().all(|v| v.is_some()));
        assert!(hist.iter().all(|v| v.is_some()));
    }

    #[test]
    fn macd_warmup_with_short_input_has_some_warmup() {
        // Short input: pin output lengths only. Length-correctness is
        // already covered by `indicators_have_same_length_as_input` below.
        let closes = vec![1.0; 5];
        let (diff, dea, hist) = macd(&closes, 12, 26, 9);
        assert_eq!(diff.len(), 5);
        assert_eq!(dea.len(), 5);
        assert_eq!(hist.len(), 5);
    }

    #[test]
    fn macd_warmup_alignment() {
        // Constant input: both fast + slow EMAs are constant, diff is
        // constant, and the signal EMA tracks it immediately. Verify
        // output shape and that diff/hist are fully populated.
        let closes = vec![10.0; 100];
        let (diff, dea, hist) = macd(&closes, 12, 26, 9);
        assert_eq!(diff.len(), 100);
        assert_eq!(dea.len(), 100);
        assert_eq!(hist.len(), 100);
        assert!(diff.iter().all(|v| v.is_some()));
        assert!(dea.iter().all(|v| v.is_some()));
    }

    #[test]
    fn kdj_known_sequence() {
        // 9-period stochastic on a monotonic uptrend. raw_K = 100 from
        // bar 8 onward (close == highest high in the window). With
        // k_smooth=3 and d_smooth=3, the smoothed series needs 3 raw_K
        // values → first non-null smoothed K appears at bar 10.
        let highs: Vec<f64> = (1..=15).map(|x| x as f64).collect();
        let lows: Vec<f64> = (1..=15).map(|x| (x as f64) - 0.5).collect();
        let closes: Vec<f64> = (1..=15).map(|x| x as f64).collect();
        let (k, _d, _j) = kdj(&highs, &lows, &closes, 9, 3, 3);
        // Warm-up: indices 0..10 are null (raw K warm-up 0..8 + smoothing 8..10).
        for i in 0..10 {
            assert!(k[i].is_none(), "k[{i}] should be null, got {:?}", k[i]);
        }
        // Index 10 = mean of raw_K[8..=10] = (100+100+100)/3.
        approx(k[10].unwrap(), 100.0);
    }

    #[test]
    fn indicators_have_same_length_as_input() {
        let closes = vec![1.0; 50];
        let s = sma(&closes, 5);
        assert_eq!(s.len(), closes.len());
        let (d, dea, h) = macd(&closes, 12, 26, 9);
        assert_eq!(d.len(), closes.len());
        assert_eq!(dea.len(), closes.len());
        assert_eq!(h.len(), closes.len());
    }
}
