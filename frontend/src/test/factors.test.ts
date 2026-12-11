/**
 * Factor API + verdict rules (technical plan §10.1 / §11.3).
 *
 * The verdict rule is the contract the UI renders:
 *   |t_nw| ≥ 2 **and** q ≤ 0.1 → 「有效」.
 * A single-factor run has no q value — the badge then falls back to the
 * t statistic alone, so the helper must not silently say "有效" for a
 * missing q.
 */

import { describe, expect, it } from 'vitest';

import { isEffective } from '../api/factors';

describe('isEffective', () => {
  it('accepts |t| ≥ 2 with q ≤ 0.1', () => {
    expect(isEffective(2.5, 0.05)).toBe(true);
    expect(isEffective(-2.5, 0.05)).toBe(true);
    expect(isEffective(2, 0.1)).toBe(true);
  });

  it('rejects a weak t even with a good q', () => {
    expect(isEffective(1.9, 0.01)).toBe(false);
  });

  it('rejects a good t with a large q', () => {
    expect(isEffective(3, 0.2)).toBe(false);
  });

  it('rejects a missing q (a single-factor run has none)', () => {
    expect(isEffective(3, null)).toBe(false);
    expect(isEffective(3, undefined)).toBe(false);
  });

  it('rejects a missing t', () => {
    expect(isEffective(null, 0.01)).toBe(false);
  });
});
