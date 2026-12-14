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
  cstToday,
  DEFAULT_SPAN_YEARS,
  shiftYears,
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

  /**
   * ★ 万 2.5（0.00025）是**后端自己的默认佣金**（`BacktestCost::default`），
   *   却落在浏览器 `step="0.0001"` 的网格**中间** —— 原生校验会弹
   *   「请输入有效值。两个最接近的有效值分别为0.0002和0.0003」，
   *   **表单根本提交不了**。
   *   表单加了 `noValidate` ⇒ 校验的权威只有这里 ⇒ 这个值必须**放行**。
   */
  it('accepts a commission off the browser step grid (万2.5)', () => {
    const r = validateBacktest(
      req({ cost: { commission: '0.00025', stamp_tax: '0.001', slippage: '0.001' } }),
    );
    expect(r.ok).toBe(true);
  });

  it('checks the ranges the browser used to check on its own', () => {
    // ★ 表单不再用浏览器的原生校验 ⇒ 原来由 min/max 挡着的字段
    //   必须在这里补上（不然「交给应用层」= 没人管）。
    const cases: Array<[Partial<BacktestRequest>, string]> = [
      [{ cost: { commission: '0.00025', stamp_tax: '0.05', slippage: '0' } }, 'cost.stamp_tax'],
      [{ cost: { commission: '0.00025', stamp_tax: '0', slippage: '0.5' } }, 'cost.slippage'],
      [{ stop_loss_pct: '0.9' }, 'stop_loss_pct'],
      [{ take_profit_pct: '3' }, 'take_profit_pct'],
      [{ trailing_stop_pct: '0.9' }, 'trailing_stop_pct'],
      [{ max_hold_days: 501 }, 'max_hold_days'],
    ];
    for (const [override, field] of cases) {
      const r = validateBacktest(req(override));
      expect(r.ok).toBe(false);
      if (!r.ok) expect(r.field).toBe(field);
    }
    // 最长持有 0 = 不设限 —— 合法。
    expect(validateBacktest(req({ max_hold_days: 0 })).ok).toBe(true);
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
    expect(BACKTEST_DEFAULTS.benchmark).toBe('SH000300');
    expect(BACKTEST_DEFAULTS.initial_cash).toBe('100000.00');
    expect(BACKTEST_DEFAULTS.cost.commission).toBe('0.00025');
    expect(BACKTEST_DEFAULTS.max_holdings).toBe(20);
  });

  /**
   * ★ 起始日期**不许写死** —— 写死的「2021-01-01」过了 5 年就必然超限：
   *   用户打开页面一点「运行回测」就是一句「span must be ≤ 5 years」。
   *   区间必须**随今天滚动**，且默认值永远过得了校验。
   */
  it('the default range rolls with today and always fits the span limit', () => {
    const today = cstToday();
    expect(BACKTEST_DEFAULTS.end_date).toBe(today);
    expect(BACKTEST_DEFAULTS.start_date).toBe(shiftYears(today, -DEFAULT_SPAN_YEARS));
    const r = validateBacktest({
      ...BACKTEST_DEFAULTS,
      strategy_id: 'strategy-1',
      params: {},
    });
    expect(r.ok).toBe(true);
  });

  it('today is the server-side CST day, not the browser local day', () => {
    // 2026-12-14 20:00 UTC ⇒ CST 已是 2026-12-15（UTC+8 没有夏令时）。
    const utc = new Date('2026-12-14T20:00:00Z');
    expect(cstToday(utc)).toBe('2026-12-15');
    // 2026-12-14 15:00 UTC ⇒ CST 还是 2026-12-14。
    expect(cstToday(new Date('2026-12-14T15:00:00Z'))).toBe('2026-12-14');
  });

  it('shifting a year clamps 2/29 to the last day of February', () => {
    expect(shiftYears('2024-02-29', -1)).toBe('2023-02-28');
    expect(shiftYears('2026-12-14', -1)).toBe('2025-12-14');
  });
});
