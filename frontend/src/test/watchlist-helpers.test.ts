/**
 * 自选股筛选/排序/统计单测。
 */

import { describe, expect, it } from 'vitest';

import type { EnrichedRow } from '../api/watchlist';
import {
  ALL_BOARDS,
  boardOfSymbol,
  filterWatchlist,
  hiddenCount,
  type Board,
  type FilterOptions,
} from '../lib/filterWatchlist';
import {
  computeGroupPcts,
  groupMetricValue,
  groupSortValue,
} from '../lib/watchlistGroupStats';
import { mergeInto } from '../lib/minuteBatchIncremental';

function makeRow(overrides: Partial<EnrichedRow> = {}): EnrichedRow {
  // 用 spread 顺序让 null 穿透 — `??` 默认值不能用,否则 null 会被替换
  return {
    id: overrides.id ?? crypto.randomUUID(),
    code: overrides.code ?? 'SH600519',
    symbol: 'SH600519', // 必须在 overrides 之后,默认 SH600519
    name: overrides.name ?? '贵州茅台',
    asset_type: overrides.asset_type ?? 'stock',
    group_ids: overrides.group_ids ?? [],
    note: overrides.note ?? null,
    starred: overrides.starred ?? false,
    added_at: overrides.added_at ?? '2026-09-30T08:00:00Z',
    rt_price: overrides.rt_price ?? 1680.5,
    rt_pct: overrides.rt_pct ?? 0.012,
    close: overrides.close ?? 1660.0,
    change: overrides.change ?? 20.5,
    change_pct: overrides.change_pct ?? 0.012,
    turnover_pct: overrides.turnover_pct ?? null,
    volume_ratio: overrides.volume_ratio ?? null,
    change_speed: overrides.change_speed ?? null,
    consecutive_limit_ups: overrides.consecutive_limit_ups ?? 0,
    limit_up_price: overrides.limit_up_price ?? null,
    pct_since_added: overrides.pct_since_added ?? null,
    as_of: overrides.as_of ?? '2026-10-02',
    ...overrides, // 让 overrides 覆盖默认(包括 null)
  };
}

// ─── boardOfSymbol ────────────────────────────────────────────────

describe('boardOfSymbol', () => {
  it('classifies SH main board', () => {
    expect(boardOfSymbol('SH600519', 'stock')).toBe('sh_main');
    expect(boardOfSymbol('SH601318', 'stock')).toBe('sh_main');
  });

  it('classifies STAR market (68)', () => {
    expect(boardOfSymbol('SH688981', 'stock')).toBe('sh_star');
  });

  it('classifies Shenzhen main board (00/20)', () => {
    expect(boardOfSymbol('SZ000001', 'stock')).toBe('sz_main');
    expect(boardOfSymbol('SZ200002', 'stock')).toBe('sz_main');
  });

  it('classifies Chinext (30)', () => {
    expect(boardOfSymbol('SZ300750', 'stock')).toBe('chinext');
  });

  it('classifies BJ exchange (43/83/87)', () => {
    expect(boardOfSymbol('BJ430001', 'stock')).toBe('bj');
    expect(boardOfSymbol('BJ830001', 'stock')).toBe('bj');
    expect(boardOfSymbol('BJ870001', 'stock')).toBe('bj');
  });

  it('classifies ETF (asset_type)', () => {
    expect(boardOfSymbol('SH510170', 'etf')).toBe('etf');
  });

  it('classifies index (asset_type)', () => {
    expect(boardOfSymbol('SH000300', 'index')).toBe('index');
  });
});

// ─── filterWatchlist ─────────────────────────────────────────────

const ALL_BOARDS_SET = new Set<Board>(ALL_BOARDS);

function baseOpts(over: Partial<FilterOptions> = {}): FilterOptions {
  return {
    selectedGroup: 'all',
    groups: [],
    boards: new Set(ALL_BOARDS_SET),
    excludeST: false,
    query: '',
    ...over,
  };
}

describe('filterWatchlist', () => {
  const g1 = 'g1';
  const g2 = 'g2';
  const rows = [
    makeRow({ id: '1', code: '600519', symbol: 'SH600519', name: '贵州茅台', group_ids: [g1] }),
    makeRow({ id: '2', code: '000001', symbol: 'SZ000001', name: '平安银行', group_ids: [g1, g2] }),
    makeRow({ id: '3', code: '600036', symbol: 'SH600036', name: '招商银行', group_ids: [g2] }),
    makeRow({ id: '4', code: '300750', symbol: 'SZ300750', name: '宁德时代', group_ids: [] }),
    makeRow({ id: '5', code: '510170', symbol: 'SH510170', name: '华泰柏瑞', asset_type: 'etf', group_ids: [g2] }),
    makeRow({ id: '6', code: '600519', symbol: 'SH600519', name: 'ST 茅台', group_ids: [g1] }),
  ];

  it('returns all when no filter', () => {
    const out = filterWatchlist(rows, baseOpts());
    expect(out).toHaveLength(6);
  });

  it('filters by selectedGroup=ungrouped', () => {
    const out = filterWatchlist(rows, baseOpts({ selectedGroup: 'ungrouped' }));
    expect(out.map((r) => r.id)).toEqual(['4']);
  });

  it('filters by selectedGroup=g1', () => {
    const out = filterWatchlist(rows, baseOpts({ selectedGroup: g1 }));
    expect(out.map((r) => r.id).sort()).toEqual(['1', '2', '6']);
  });

  it('filters by board=chinext only', () => {
    const out = filterWatchlist(rows, baseOpts({ boards: new Set<Board>(['chinext']) }));
    expect(out.map((r) => r.id)).toEqual(['4']);
  });

  it('filters by board=etf only', () => {
    const out = filterWatchlist(rows, baseOpts({ boards: new Set<Board>(['etf']) }));
    expect(out.map((r) => r.id)).toEqual(['5']);
  });

  it('filters by board=etf only', () => {
    const out = filterWatchlist(rows, baseOpts({ boards: new Set<Board>(['etf']) }));
    expect(out.map((r) => r.id)).toEqual(['5']);
  });

  it('excludeST removes names with ST', () => {
    const out = filterWatchlist(rows, baseOpts({ excludeST: true }));
    expect(out.find((r) => r.id === '6')).toBeUndefined();
    expect(out).toHaveLength(5);
  });

  it('matches Chinese name substring case-insensitive', () => {
    const out = filterWatchlist(rows, baseOpts({ query: '银行' }));
    expect(out.map((r) => r.id).sort()).toEqual(['2', '3']);
  });

  it('matches code substring', () => {
    const out = filterWatchlist(rows, baseOpts({ query: '600' }));
    expect(out.map((r) => r.id).sort()).toEqual(['1', '3', '6']);
  });

  it('combines all filters', () => {
    const out = filterWatchlist(rows, baseOpts({
      boards: new Set<Board>(['sh_main']),
      excludeST: true,
      query: '银行',
    }));
    // 不应包含 ST 茅台、宁德时代、深市的平安银行
    expect(out.map((r) => r.id).sort()).toEqual(['3']);
  });

  it('hiddenCount returns hidden rows count', () => {
    expect(hiddenCount(rows, baseOpts({ excludeST: true }))).toBe(1);
    expect(hiddenCount(rows, baseOpts({ query: '银行' }))).toBe(4);
  });
});

// ─── computeGroupPcts ────────────────────────────────────────────

describe('computeGroupPcts', () => {
  it('aggregates all bucket', () => {
    const rows = [
      makeRow({ rt_pct: 0.05 }),
      makeRow({ rt_pct: -0.02 }),
      makeRow({ rt_pct: 0.01 }),
    ];
    const out = computeGroupPcts(rows);
    expect(out.all.pct).toBeCloseTo(0.04 / 3, 6);
    expect(out.all.up).toBe(2);
    expect(out.all.down).toBe(1);
    expect(out.all.sampled).toBe(3);
  });

  it('handles empty input', () => {
    const out = computeGroupPcts([]);
    expect(out.all.pct).toBeNull();
    expect(out.all.sampled).toBe(0);
  });

  it('groups by group_ids (multi-group)', () => {
    const g1 = 'g1';
    const g2 = 'g2';
    const rows = [
      makeRow({ rt_pct: 0.10, group_ids: [g1] }),
      makeRow({ rt_pct: 0.20, group_ids: [g2] }),
      makeRow({ rt_pct: 0.05, group_ids: [g1, g2] }), // 双重计入
    ];
    const out = computeGroupPcts(rows);
    expect(out[g1].sampled).toBe(2); // 0.10 + 0.05
    expect(out[g1].pct).toBeCloseTo(0.075, 6);
    expect(out[g2].sampled).toBe(2); // 0.20 + 0.05
    expect(out[g2].pct).toBeCloseTo(0.125, 6);
    expect(out.all.sampled).toBe(3);
  });

  it('ungrouped bucket only includes rows with empty group_ids', () => {
    const rows = [
      makeRow({ rt_pct: 0.1, group_ids: [] }),
      makeRow({ rt_pct: 0.2, group_ids: ['g1'] }),
    ];
    const out = computeGroupPcts(rows);
    expect(out.ungrouped.sampled).toBe(1);
    expect(out.ungrouped.pct).toBeCloseTo(0.1, 6);
  });

  it('skips rows with null pct', () => {
    const rows = [
      makeRow({ rt_pct: 0.1 }),
      makeRow({ rt_pct: null, change_pct: 0.05 }),
      makeRow({ rt_pct: null, change_pct: null }),
    ];
    const out = computeGroupPcts(rows);
    expect(out.all.sampled).toBe(2);
    expect(out.all.pct).toBeCloseTo(0.075, 6);
  });

  it('median for odd/even count', () => {
    const out = computeGroupPcts([
      makeRow({ rt_pct: 0.01 }),
      makeRow({ rt_pct: 0.03 }),
      makeRow({ rt_pct: 0.05 }),
    ]);
    expect(out.all.median).toBeCloseTo(0.03, 6);

    const out2 = computeGroupPcts([
      makeRow({ rt_pct: 0.01 }),
      makeRow({ rt_pct: 0.02 }),
    ]);
    expect(out2.all.median).toBeCloseTo(0.015, 6);
  });

  it('up/down/flat counts correct', () => {
    const out = computeGroupPcts([
      makeRow({ rt_pct: 0.01 }),
      makeRow({ rt_pct: 0 }),
      makeRow({ rt_pct: -0.01 }),
      makeRow({ rt_pct: 0.02 }),
    ]);
    expect(out.all.up).toBe(2);
    expect(out.all.down).toBe(1);
    expect(out.all.flat).toBe(1);
  });
});

describe('groupMetricValue', () => {
  it('returns mean by default', () => {
    expect(groupMetricValue({ pct: 0.05, up: 1, down: 0, flat: 0, sampled: 1 } as any, 'mean')).toBe(0.05);
  });

  it('up_ratio returns 0.5 when half up', () => {
    expect(
      groupMetricValue({ pct: 0, up: 5, down: 5, flat: 0, sampled: 10 } as any, 'up_ratio'),
    ).toBe(0.5);
  });
});

describe('groupSortValue', () => {
  it('desc returns pct (positive first)', () => {
    expect(groupSortValue({ pct: 0.05 } as any, 'desc')).toBe(0.05);
    expect(groupSortValue({ pct: null } as any, 'desc')).toBe(-Infinity);
  });
  it('asc returns -pct', () => {
    expect(groupSortValue({ pct: 0.05 } as any, 'asc')).toBe(-0.05);
  });
});

// ─── mergeInto ────────────────────────────────────────────────────

describe('mergeInto minute batch', () => {
  it('merges new points into base', () => {
    const base = {
      SH600519: [
        { ts: '09:31', price: 100, volume: 1000, avg_price: 100 },
        { ts: '09:32', price: 101, volume: 500, avg_price: 100.5 },
      ],
    };
    const patch = {
      SH600519: [
        { ts: '09:33', price: 102, volume: 700, avg_price: 101 },
      ],
    };
    const out = mergeInto(base, patch);
    expect(out.SH600519).toHaveLength(3);
    expect(out.SH600519[2].price).toBe(102);
  });

  it('dedupes by (symbol, ts)', () => {
    const base = { SH600519: [{ ts: '09:31', price: 100, volume: 1, avg_price: 100 }] };
    const patch = { SH600519: [{ ts: '09:31', price: 999, volume: 999, avg_price: 999 }] };
    const out = mergeInto(base, patch);
    expect(out.SH600519).toHaveLength(1);
    expect(out.SH600519[0].price).toBe(100); // 保留旧值
  });

  it('handles empty patch', () => {
    const base = { SH600519: [{ ts: '09:31', price: 100, volume: 1, avg_price: 100 }] };
    expect(mergeInto(base, {})).toEqual(base);
  });
});
