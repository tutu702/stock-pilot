/**
 * 列注册表与取值解析单测。
 */

import { describe, expect, it } from 'vitest';

import {
  BUILTIN_COLUMN_DEFS,
  COLUMN_DEF_BY_ID,
  DEFAULT_COLUMN_CONFIG,
  EXT_COLUMN_DEFS,
  EXT_GROUPS,
  extColumnDef,
  extColumnId,
  reorderVisibleColumns,
  resolveVisibleColumns,
  SYMBOL_COLUMN,
  type ColumnConfig,
} from '../lib/watchlist-column-defs';
import {
  columnSortValue,
  columnValue,
  formatColumnValue,
  rowDirection,
} from '../lib/watchlist-column-values';
import type { DailyMetrics, EnrichedRow } from '../api/watchlist';

function makeRow(over: Partial<EnrichedRow> = {}): EnrichedRow {
  return {
    id: 'i1',
    code: '600519',
    symbol: 'SH600519',
    name: '贵州茅台',
    asset_type: 'stock',
    group_ids: [],
    note: null,
    starred: false,
    added_at: '2026-09-30T08:00:00Z',
    rt_price: 1680.5,
    rt_pct: 0.012,
    close: 1660,
    change: 20.5,
    change_pct: 0.012,
    turnover_pct: 0.45,
    volume_ratio: null,
    change_speed: null,
    consecutive_limit_ups: 2,
    limit_up_price: 1826,
    pct_since_added: 0.03,
    as_of: '2026-10-02',
    ...over,
  } as EnrichedRow;
}

const METRICS: Record<string, DailyMetrics> = {
  '600519': {
    rsi_14: 25.5,
    momentum_60d: -3.25,
    volume_ratio: 1.37,
    signals: ['60日新低'],
  },
};

// ─── 注册表 ────────────────────────────────────────────────────────

describe('column registry', () => {
  it('every builtin column has a unique id', () => {
    const ids = BUILTIN_COLUMN_DEFS.map((d) => d.id);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it('every builtin column belongs to a declared group', () => {
    const groups = new Set([
      'price',
      'watch',
      'trade',
      'tech',
      'momentum',
      'limit',
      'signal',
    ]);
    for (const d of BUILTIN_COLUMN_DEFS) {
      expect(groups.has(d.group)).toBe(true);
    }
  });

  it('default config enables the eight reference columns', () => {
    const visible = DEFAULT_COLUMN_CONFIG.filter((c) => c.visible).map((c) => c.id);
    expect(visible).toEqual([
      'price',
      'pct',
      'turnover',
      'volume_ratio',
      'rsi_14',
      'momentum_60d',
      'limit_ups',
      'signals',
    ]);
  });

  it('ext column ids are unique and resolvable', () => {
    const ids = EXT_COLUMN_DEFS.map((d) => d.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const id of ids) {
      expect(COLUMN_DEF_BY_ID.get(id)).toBeDefined();
    }
  });

  it('extColumnDef builds a def from a group field', () => {
    const group = EXT_GROUPS[0];
    const def = extColumnDef(group, group.fields[0].name);
    expect(def?.id).toBe(extColumnId(group.id, group.fields[0].name));
    expect(extColumnDef(group, 'nope')).toBeNull();
  });
});

// ─── 可见列解析 ────────────────────────────────────────────────────

describe('resolveVisibleColumns', () => {
  it('puts the fixed symbol column first', () => {
    const cols = resolveVisibleColumns(DEFAULT_COLUMN_CONFIG);
    expect(cols[0].id).toBe(SYMBOL_COLUMN.id);
    expect(cols[0].fixed).toBe(true);
  });

  it('renders only the visible columns, in config order', () => {
    const config: ColumnConfig[] = [
      { id: 'pct', source: { type: 'builtin', field: 'rt_pct' }, visible: true },
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
      { id: 'turnover', source: { type: 'builtin', field: 'turnover_pct' }, visible: false },
    ];
    const cols = resolveVisibleColumns(config);
    expect(cols.map((c) => c.id)).toEqual(['symbol', 'pct', 'price']);
  });

  it('skips columns that are not in the registry', () => {
    const config: ColumnConfig[] = [
      { id: 'ghost', source: { type: 'builtin', field: 'x' }, visible: true },
    ];
    expect(resolveVisibleColumns(config).map((c) => c.id)).toEqual(['symbol']);
  });
});

// ─── 拖拽排序 ──────────────────────────────────────────────────────

describe('reorderVisibleColumns', () => {
  it('reorders the visible columns and keeps the hidden ones', () => {
    const config: ColumnConfig[] = [
      { id: 'a', source: { type: 'builtin', field: 'a' }, visible: true },
      { id: 'hidden', source: { type: 'builtin', field: 'h' }, visible: false },
      { id: 'b', source: { type: 'builtin', field: 'b' }, visible: true },
    ];
    const next = reorderVisibleColumns(config, ['b', 'a']);
    expect(next.map((c) => c.id)).toEqual(['b', 'a', 'hidden']);
    expect(next[0].visible).toBe(true);
    expect(next[2].visible).toBe(false);
  });
});

// ─── 取值 ──────────────────────────────────────────────────────────

describe('columnValue', () => {
  const def = (id: string) => COLUMN_DEF_BY_ID.get(id)!;

  it('reads the realtime price from the row', () => {
    expect(columnValue(def('price'), makeRow(), METRICS)).toBe(1680.5);
  });

  it('reads the daily metrics for RSI / momentum / volume ratio / signals', () => {
    const row = makeRow();
    expect(columnValue(def('rsi_14'), row, METRICS)).toBe(25.5);
    expect(columnValue(def('momentum_60d'), row, METRICS)).toBe(-3.25);
    expect(columnValue(def('volume_ratio'), row, METRICS)).toBe(1.37);
    expect(columnValue(def('signals'), row, METRICS)).toEqual(['60日新低']);
  });

  it('falls back to the row volume ratio when present', () => {
    expect(columnValue(def('volume_ratio'), makeRow({ volume_ratio: 2.5 }), METRICS)).toBe(2.5);
  });

  it('returns null when the metric is missing', () => {
    expect(columnValue(def('rsi_14'), makeRow(), {})).toBeNull();
  });

  it('reads the ext value off the flattened row key', () => {
    const row = makeRow({ 'ext__concept__name': '白酒' } as Partial<EnrichedRow>);
    const d = extColumnDef(EXT_GROUPS[0], 'name')!;
    expect(columnValue(d, row, METRICS)).toBe('白酒');
  });
});

// ─── 格式化 ────────────────────────────────────────────────────────

describe('formatColumnValue', () => {
  const def = (id: string) => COLUMN_DEF_BY_ID.get(id)!;

  it('scales the decimal fraction for pct columns', () => {
    expect(formatColumnValue(def('pct'), 0.012)).toBe('+1.20%');
  });

  it('does not scale the already-percentage turnover', () => {
    expect(formatColumnValue(def('turnover'), 0.45)).toBe('+0.45%');
  });

  it('formats the limit-up count as a badge label', () => {
    expect(formatColumnValue(def('limit_ups'), 3)).toBe('3连');
  });

  it('renders null as an em-dash', () => {
    expect(formatColumnValue(def('price'), null)).toBe('—');
  });

  it('renders a signal list space-separated', () => {
    expect(formatColumnValue(def('signals'), ['60日新高'])).toBe('60日新高');
  });
});

// ─── 排序 ──────────────────────────────────────────────────────────

describe('columnSortValue', () => {
  it('returns null for a missing value so it sorts last', () => {
    const def = COLUMN_DEF_BY_ID.get('rsi_14')!;
    expect(columnSortValue(def, makeRow(), {})).toBeNull();
  });

  it('returns a numeric value for numeric columns', () => {
    const def = COLUMN_DEF_BY_ID.get('price')!;
    expect(columnSortValue(def, makeRow(), METRICS)).toBe(1680.5);
  });
});

describe('rowDirection', () => {
  it('reads the sign off the change pct', () => {
    expect(rowDirection(makeRow({ rt_pct: 0.01 }))).toBe(1);
    expect(rowDirection(makeRow({ rt_pct: -0.01 }))).toBe(-1);
    expect(rowDirection(makeRow({ rt_pct: 0 }))).toBe(0);
  });
});
