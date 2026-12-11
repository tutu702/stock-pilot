/**
 * 参数优化 / 滚动样本外的前端校验 —— 方案 §8.10（M7）。
 *
 * 与后端的规则**对齐**（后端仍然是权威）：目标白名单、网格非空、
 * 折数 2..6、组合数 ≤ 2000。
 */

import { describe, expect, it } from 'vitest';

import {
  DEGENERATE_OBJECTIVES,
  UNSUPPORTED_OBJECTIVES,
  buildGrid,
  convergenceLabel,
  driftLabel,
  gridSize,
  parseGridValues,
  plateauLabel,
  validateOptimization,
} from '../api/optimize';

function body(overrides: Partial<Parameters<typeof validateOptimization>[0]> = {}) {
  return {
    grid: { window: [10, 20] },
    objective: 'sharpe',
    k_folds: 4,
    strategy_id: 'strategy-1',
    strategy_ref: null,
    start_date: '2021-01-01',
    end_date: '2026-01-01',
    ...overrides,
  };
}

describe('parseGridValues', () => {
  it('parses the comma separated numbers', () => {
    expect(parseGridValues('10, 20,30')).toEqual([10, 20, 30]);
  });

  it('keeps a non-numeric value as a string', () => {
    // 枚举型参数也是合法的网格维度。
    expect(parseGridValues('ma, macd')).toEqual(['ma', 'macd']);
  });

  it('drops the empty pieces', () => {
    expect(parseGridValues('10, , 20')).toEqual([10, 20]);
    expect(parseGridValues('   ')).toEqual([]);
  });
});

describe('buildGrid', () => {
  it('skips the empty dimensions', () => {
    const grid = buildGrid({ window: '10,20', threshold: '  ' });
    expect(Object.keys(grid)).toEqual(['window']);
    expect(grid.window).toEqual([10, 20]);
  });
});

describe('gridSize', () => {
  it('is the cartesian product', () => {
    expect(gridSize({ a: [1, 2, 3], b: [4, 5] })).toBe(6);
  });

  it('is one for an empty grid', () => {
    expect(gridSize({})).toBe(1);
  });
});

describe('validateOptimization', () => {
  it('accepts a well-formed payload', () => {
    expect(validateOptimization(body())).toEqual({ ok: true });
  });

  it('rejects the degenerate objectives', () => {
    for (const objective of DEGENERATE_OBJECTIVES) {
      const r = validateOptimization(body({ objective }));
      expect(r.ok).toBe(false);
      if (!r.ok) expect(r.reason).toContain('退化目标');
    }
  });

  it('rejects the objectives the engine cannot compute', () => {
    for (const objective of UNSUPPORTED_OBJECTIVES) {
      const r = validateOptimization(body({ objective }));
      expect(r.ok).toBe(false);
      if (!r.ok) expect(r.reason).toContain('纯多头');
    }
  });

  it('rejects an unknown objective', () => {
    const r = validateOptimization(body({ objective: 'my_own_metric' }));
    expect(r.ok).toBe(false);
  });

  it('rejects an empty grid', () => {
    const r = validateOptimization(body({ grid: { window: [10] } }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toContain('候选值');
  });

  it('rejects an oversized grid', () => {
    const grid: Record<string, number[]> = {};
    for (let i = 0; i < 60; i += 1) grid[`p${i}`] = Array.from({ length: 40 }, (_, v) => v);
    const r = validateOptimization(body({ grid }));
    expect(r.ok).toBe(false);
    if (!r.ok) expect(r.reason).toContain('2000');
  });

  it('rejects a fold count outside 2..6', () => {
    expect(validateOptimization(body({ k_folds: 1 })).ok).toBe(false);
    expect(validateOptimization(body({ k_folds: 7 })).ok).toBe(false);
    expect(validateOptimization(body({ k_folds: 2 })).ok).toBe(true);
    expect(validateOptimization(body({ k_folds: 6 })).ok).toBe(true);
  });

  it('rejects a missing strategy', () => {
    const r = validateOptimization(body({ strategy_id: null, strategy_ref: null }));
    expect(r.ok).toBe(false);
  });
});

describe('the verdict labels', () => {
  it('labels the plateau', () => {
    expect(plateauLabel('plateau').tone).toBe('ok');
    expect(plateauLabel('isolated_peak').tone).toBe('warn');
    expect(plateauLabel('unknown').tone).toBe('flat');
  });

  it('labels the convergence', () => {
    expect(convergenceLabel('unanimous').tone).toBe('ok');
    expect(convergenceLabel('scattered').tone).toBe('warn');
  });

  it('labels the parameter drift', () => {
    expect(driftLabel('stable').tone).toBe('ok');
    expect(driftLabel('drifting').tone).toBe('warn');
  });
});
