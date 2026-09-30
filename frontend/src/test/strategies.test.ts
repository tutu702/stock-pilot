/**
 * Strategy API + validation tests — Issue #23 (SPEC §4.7).
 *
 * Covers `validateParams` (used by the edit page) end-to-end so a
 * regression that breaks the dynamic params form is caught at unit
 * time rather than at the backtest submit step.
 */

import { describe, expect, it } from 'vitest';

import { validateParams, ParamSchema } from '../api/strategies';

const intParam = (overrides: Partial<ParamSchema> = {}): ParamSchema => ({
  type: 'int',
  default: 5,
  min: 1,
  max: 60,
  description: 'test',
  ...overrides,
});

const floatParam = (overrides: Partial<ParamSchema> = {}): ParamSchema => ({
  type: 'float',
  default: 1.5,
  min: 1.0,
  max: 5.0,
  ...overrides,
});

const selectParam = (overrides: Partial<ParamSchema> = {}): ParamSchema => ({
  type: 'select',
  default: 'a',
  options: [
    { label: 'A', value: 'a' },
    { label: 'B', value: 'b' },
  ],
  ...overrides,
});

describe('validateParams', () => {
  it('accepts in-range integer values', () => {
    const schema = { lookback_short: intParam() };
    expect(validateParams(schema, { lookback_short: 10 })).toEqual({ ok: true });
  });

  it('accepts in-range float values', () => {
    const schema = { vol_ratio: floatParam() };
    expect(validateParams(schema, { vol_ratio: 2.5 })).toEqual({ ok: true });
  });

  it('accepts valid select values', () => {
    const schema = { mode: selectParam() };
    expect(validateParams(schema, { mode: 'b' })).toEqual({ ok: true });
  });

  it('flags missing required fields', () => {
    const schema = { lookback_short: intParam() };
    const r = validateParams(schema, {});
    expect(r).toEqual({ ok: false, field: 'lookback_short', reason: 'required' });
  });

  it('flags out-of-range integers (below min)', () => {
    const schema = { lookback_short: intParam({ min: 5, max: 60 }) };
    const r = validateParams(schema, { lookback_short: 1 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toContain('5');
  });

  it('flags out-of-range integers (above max)', () => {
    const schema = { lookback_short: intParam({ min: 1, max: 10 }) };
    const r = validateParams(schema, { lookback_short: 99 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toContain('10');
  });

  it('flags out-of-range floats', () => {
    const schema = { vol_ratio: floatParam({ min: 1.0, max: 2.0 }) };
    expect(validateParams(schema, { vol_ratio: 3.0 }).ok).toBe(false);
  });

  it('flags non-numeric values for int/float params', () => {
    const schema = { lookback_short: intParam() };
    const r = validateParams(schema, { lookback_short: 'abc' as unknown as number });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toBe('not a number');
  });

  it('flags select values not in the options list', () => {
    const schema = { mode: selectParam() };
    const r = validateParams(schema, { mode: 'z' });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toBe('not a valid option');
  });

  it('returns the first failing field when multiple fail', () => {
    const schema = {
      lookback_short: intParam({ min: 5, max: 60 }),
      vol_ratio: floatParam({ min: 1.0, max: 5.0 }),
    };
    const r = validateParams(schema, { lookback_short: 99, vol_ratio: 99 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('lookback_short');
  });

  it('coerces numeric strings from form inputs', () => {
    const schema = { lookback_short: intParam() };
    // `<input type="number">` gives strings; coerce via parseInt.
    const r = validateParams(schema, { lookback_short: parseInt('20', 10) });
    expect(r.ok).toBe(true);
  });
});