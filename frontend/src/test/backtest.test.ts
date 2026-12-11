/**
 * Backtest validation tests — Issue #24 (SPEC §4.8).
 *
 * Mirrors the server-side rules in `validateBacktest` so the form
 * surfaces errors before round-tripping to the API.
 */

import { describe, expect, it } from 'vitest';

import {
  BACKTEST_DEFAULTS,
  BacktestRequest,
  validateBacktest,
} from '../api/backtest';

function req(overrides: Partial<BacktestRequest> = {}): BacktestRequest {
  return {
    strategy_id: 'strategy-1',
    params: {},
    start_date: '2021-01-01',
    end_date: '2026-01-01',
    initial_cash: '100000',
    benchmark: 'SH000300',
    cost: { commission: '0.00025', stamp_tax: '0.001', slippage: '0.001' },
    rebalance: 'weekly',
    weight_method: 'equal',
    max_position_pct: '0.10',
    stop_loss_pct: '0.08',
    take_profit_pct: '0.30',
    trailing_stop_pct: '0',
    max_hold_days: 0,
    max_holdings: 20,
    price_basis: 'qfq',
    price_anchor_date: null,
    ...overrides,
  };
}

describe('validateBacktest', () => {
  it('accepts a well-formed payload', () => {
    expect(validateBacktest(req())).toEqual({ ok: true });
  });

  it('rejects missing strategy_id', () => {
    const r = validateBacktest(req({ strategy_id: '' }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('strategy_id');
  });

  it('rejects a misspelled price basis', () => {
    // ★ 拼错一个字母**静默**变成别的口径，比报错坏得多（§8.3.2）。
    const r = validateBacktest(
      req({ price_basis: 'qfqq' as unknown as 'qfq' }),
    );
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('price_basis');
  });

  it('accepts the three price bases', () => {
    for (const basis of ['qfq', 'hfq', 'raw'] as const) {
      expect(validateBacktest(req({ price_basis: basis })).ok).toBe(true);
    }
  });

  it('rejects start_date >= end_date', () => {
    const r = validateBacktest(req({ start_date: '2026-01-01', end_date: '2021-01-01' }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('end_date');
  });

  it('rejects span > 5 years', () => {
    const r = validateBacktest(req({ start_date: '2019-01-01', end_date: '2026-01-01' }));
    expect(r.ok).toBe(false);
    if (!r.ok) {
      expect(r.field).toBe('end_date');
      expect(r.reason).toContain('5');
    }
  });

  it('rejects initial_cash < 10000', () => {
    const r = validateBacktest(req({ initial_cash: '9999' }));
    expect(r.ok).toBe(false);
    if (!r.ok) {
      expect(r.field).toBe('initial_cash');
      expect(r.reason).toContain('10000');
    }
  });

  it('rejects commission outside [0, 0.01]', () => {
    const r1 = validateBacktest(req({ cost: { commission: '-0.001', stamp_tax: '0', slippage: '0' } }));
    expect(r1.ok).toBe(false);
    if (!r1.ok) {
      expect(r1.field).toBe('cost.commission');
      expect(r1.reason).toContain('[0, 0.01]');
    }
    const r2 = validateBacktest(req({ cost: { commission: '0.05', stamp_tax: '0', slippage: '0' } }));
    expect(r2.ok).toBe(false);
    if (!r2.ok) {
      expect(r2.field).toBe('cost.commission');
      expect(r2.reason).toContain('[0, 0.01]');
    }
  });

  it('rejects max_position_pct > 1', () => {
    const r = validateBacktest(req({ max_position_pct: '1.5' }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('max_position_pct');
  });

  it('rejects max_holdings out of [1, 100]', () => {
    const r1 = validateBacktest(req({ max_holdings: 0 }));
    expect(r1.ok).toBe(false);
    if (!r1.ok) {
      expect(r1.field).toBe('max_holdings');
      expect(r1.reason).toContain('[1, 100]');
    }
    const r2 = validateBacktest(req({ max_holdings: 101 }));
    expect(r2.ok).toBe(false);
    if (!r2.ok) {
      expect(r2.field).toBe('max_holdings');
      expect(r2.reason).toContain('[1, 100]');
    }
  });

  it('rejects invalid rebalance frequency', () => {
    const r = validateBacktest(req({ rebalance: 'hourly' as never }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('rebalance');
  });

  it('rejects invalid weight_method', () => {
    const r = validateBacktest(req({ weight_method: 'random' as never }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('weight_method');
  });

  it('BACKTEST_DEFAULTS matches SPEC §4.8 expectations', () => {
    expect(BACKTEST_DEFAULTS.start_date).toBe('2021-01-01');
    expect(BACKTEST_DEFAULTS.benchmark).toBe('SH000300');
    expect(BACKTEST_DEFAULTS.initial_cash).toBe('100000.00');
    expect(BACKTEST_DEFAULTS.cost.commission).toBe('0.00025');
    expect(BACKTEST_DEFAULTS.max_holdings).toBe(20);
  });
});
