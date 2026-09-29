/**
 * K-line indicator overlay tests (Issue #21 AC).
 *
 * Verifies the SMA math used by `KlineChart` so the visual baseline is
 * computed deterministically — any future change to the algorithm must
 * be matched by an updated baseline screenshot.
 */

import { describe, expect, it } from 'vitest';

import { sma } from '../components/KlineChart';
import type { KlineBar } from '../api/stocks';

function bars(closes: number[]): KlineBar[] {
  return closes.map((close, i) => ({
    ts: `2026-09-${String(i + 1).padStart(2, '0')}`,
    open: close,
    high: close,
    low: close,
    close,
    volume: 0,
    amount: 0,
  }));
}

describe('sma (simple moving average)', () => {
  it('returns nulls until the window is full', () => {
    const series = bars([1, 2, 3, 4, 5]);
    const out = sma(series, 3);
    expect(out[0]).toBeNull();
    expect(out[1]).toBeNull();
    expect(out[2]).toBe(2); // (1+2+3)/3
    expect(out[3]).toBe(3); // (2+3+4)/3
    expect(out[4]).toBe(4); // (3+4+5)/3
  });

  it('handles period 1 as identity', () => {
    const series = bars([5, 6, 7]);
    expect(sma(series, 1)).toEqual([5, 6, 7]);
  });

  it('handles period larger than the series', () => {
    const series = bars([1, 2]);
    const out = sma(series, 5);
    expect(out).toEqual([null, null]);
  });

  it('computes the running mean correctly for a longer series', () => {
    // Closed-form: prices = 1..10, window = 5, the running mean is
    // (i-4 .. i) summed / 5 = (5i - 10) / 5 for the last 5.
    const series = bars([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    const out = sma(series, 5);
    expect(out.slice(0, 4)).toEqual([null, null, null, null]);
    expect(out[4]).toBe(3); // (1+2+3+4+5)/5
    expect(out[5]).toBe(4); // (2+3+4+5+6)/5
    expect(out[9]).toBe(8); // (6+7+8+9+10)/5
  });
});