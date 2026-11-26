/**
 * Strategy API contract + validation tests.
 *
 * Covers the parameter, scoring and document validators the strategy
 * pages use, plus the shape of the strategy payloads the pool shows.
 */

import { describe, expect, it } from 'vitest';

import {
  emptyDocument,
  ParamSpec,
  PoolStrategy,
  validateDocument,
  validateParams,
  validateScoring,
} from '../api/strategies';

const intParam = (overrides: Partial<ParamSpec> = {}): ParamSpec => ({
  id: 'period',
  label: '周期',
  type: 'int',
  default: 5,
  min: 1,
  max: 60,
  ...overrides,
});

const floatParam = (overrides: Partial<ParamSpec> = {}): ParamSpec => ({
  id: 'vol_ratio',
  label: '量比',
  type: 'float',
  default: 1.5,
  min: 1.0,
  max: 5.0,
  ...overrides,
});

const selectParam = (overrides: Partial<ParamSpec> = {}): ParamSpec => ({
  id: 'mode',
  label: '模式',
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
    const schema = [intParam()];
    expect(validateParams(schema, { period: 10 })).toEqual({ ok: true });
  });

  it('accepts in-range float values', () => {
    const schema = [floatParam()];
    expect(validateParams(schema, { vol_ratio: 2.5 })).toEqual({ ok: true });
  });

  it('accepts valid select values', () => {
    const schema = [selectParam()];
    expect(validateParams(schema, { mode: 'b' })).toEqual({ ok: true });
  });

  it('flags missing required fields', () => {
    const schema = [intParam()];
    expect(validateParams(schema, {})).toEqual({
      ok: false,
      field: 'period',
      reason: 'required',
    });
  });

  it('flags out-of-range integers', () => {
    const schema = [intParam()];
    const r = validateParams(schema, { period: 99 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toContain('60');
  });

  it('flags out-of-range floats', () => {
    const schema = [floatParam()];
    expect(validateParams(schema, { vol_ratio: 9.0 }).ok).toBe(false);
  });

  it('flags non-numeric values', () => {
    const schema = [intParam()];
    const r = validateParams(schema, { period: 'abc' as unknown as number });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toBe('not a number');
  });

  it('flags select values outside the option list', () => {
    const schema = [selectParam()];
    const r = validateParams(schema, { mode: 'z' });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toBe('not a valid option');
  });

  it('returns the first failing field when multiple fail', () => {
    const schema = [intParam(), floatParam()];
    const r = validateParams(schema, { period: 99, vol_ratio: 99 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('period');
  });
});

describe('validateScoring', () => {
  it('accepts non-negative weights', () => {
    expect(validateScoring({ rsi14: 0.5, momentum20: 0 })).toEqual({ ok: true });
  });

  it('rejects negative weights', () => {
    const r = validateScoring({ rsi14: -0.1 });
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.field).toBe('rsi14');
  });

  it('rejects non-finite weights', () => {
    expect(validateScoring({ rsi14: Number.NaN }).ok).toBe(false);
  });
});

describe('validateDocument', () => {
  it('accepts a well-formed document', () => {
    const r = validateDocument(JSON.stringify(emptyDocument()));
    expect(r.ok).toBe(true);
  });

  it('rejects broken JSON', () => {
    const r = validateDocument('{ not json');
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.error).toContain('JSON');
  });

  it('rejects a document without asset types', () => {
    const r = validateDocument(JSON.stringify({ timeframes: ['1d'] }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.error).toContain('asset_types');
  });

  it('rejects a document without timeframes', () => {
    const r = validateDocument(JSON.stringify({ asset_types: ['stock'] }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.error).toContain('timeframes');
  });
});

describe('pool payloads', () => {
  it('carries the pool metadata', () => {
    const strategy: PoolStrategy = {
      id: 'breakout_ma20',
      name: '放量突破 20 日均线',
      description: '',
      category: 'technical',
      category_label: '技术',
      tags: ['突破'],
      author: '系统',
      source: 'builtin',
      is_public: true,
      can_edit: false,
      star_count: 3,
      starred: false,
      last_run_at: null,
      updated_at: '2026-11-10T00:00:00Z',
      asset_types: ['stock'],
      timeframes: ['1d'],
      research_only: false,
      params: [],
      scoring: { rsi14: 1 },
      scoring_directions: { rsi14: 'low' },
    };
    expect(strategy.category_label).toBe('技术');
    expect(strategy.can_edit).toBe(false);
  });
});
