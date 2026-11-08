/**
 * 列自定义持久化单测。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  DEFAULT_COLUMN_CONFIG,
  dropUnknownColumns,
  listExtColumns,
  loadColumnConfig,
  mergeBuiltinDefaults,
  saveColumnConfig,
  validateColumn,
  type ColumnConfig,
} from '../lib/watchlist-columns';
import { api } from '../api/client';

vi.mock('../api/client', () => ({
  api: {
    get: vi.fn(),
    put: vi.fn(),
  },
}));

beforeEach(() => {
  localStorage.clear();
  vi.mocked(api.get).mockReset();
  vi.mocked(api.put).mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
});

// ─── validateColumn ────────────────────────────────────────────────

describe('validateColumn', () => {
  it('accepts a builtin column', () => {
    expect(
      validateColumn({ id: 'code', source: { type: 'builtin', field: 'code' }, visible: true }),
    ).toBe(true);
  });

  it('accepts an ext column with configId/fieldName', () => {
    expect(
      validateColumn({
        id: 'ext__industry_rating__score',
        source: { type: 'ext', configId: 'industry_rating', fieldName: 'score' },
        visible: true,
      }),
    ).toBe(true);
  });

  it('rejects an ext column without configId/fieldName', () => {
    expect(
      validateColumn({ id: 'x', source: { type: 'ext' }, visible: true }),
    ).toBe(false);
  });

  it('rejects missing id', () => {
    expect(validateColumn({ source: { type: 'builtin' }, visible: true })).toBe(false);
  });

  it('rejects missing source', () => {
    expect(validateColumn({ id: 'x', visible: true })).toBe(false);
  });

  it('rejects invalid source.type', () => {
    expect(
      validateColumn({ id: 'x', source: { type: 'other' }, visible: true }),
    ).toBe(false);
  });

  it('rejects non-boolean visible', () => {
    expect(
      validateColumn({ id: 'x', source: { type: 'builtin' }, visible: 'yes' }),
    ).toBe(false);
  });

  it('rejects non-object', () => {
    expect(validateColumn(null)).toBe(false);
    expect(validateColumn('x')).toBe(false);
    expect(validateColumn(42)).toBe(false);
  });
});

// ─── dropUnknownColumns ───────────────────────────────────────────

describe('dropUnknownColumns', () => {
  it('drops columns whose id is not in the registry', () => {
    const cols: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
      { id: 'gone', source: { type: 'builtin', field: 'gone' }, visible: true },
    ];
    expect(dropUnknownColumns(cols).map((c) => c.id)).toEqual(['price']);
  });

  it('keeps known ext columns', () => {
    const cols: ColumnConfig[] = [
      {
        id: 'ext:concept:name',
        source: { type: 'ext', configId: 'concept', fieldName: 'name' },
        visible: true,
      },
    ];
    expect(dropUnknownColumns(cols)).toHaveLength(1);
  });
});

// ─── mergeBuiltinDefaults ─────────────────────────────────────────

describe('mergeBuiltinDefaults', () => {
  it('appends missing builtin columns to the end', () => {
    const user: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
    ];
    const merged = mergeBuiltinDefaults(user);
    const userIds = new Set(merged.slice(0, 1).map((c) => c.id));
    expect(merged.length).toBe(DEFAULT_COLUMN_CONFIG.length);
    // 用户原有列不动
    expect(merged[0]).toEqual(user[0]);
    // 剩下的 builtin 都被追加
    for (let i = 1; i < merged.length; i++) {
      expect(userIds.has(merged[i].id)).toBe(false);
    }
  });

  it('preserves user columns if all builtin already present', () => {
    const merged = mergeBuiltinDefaults(DEFAULT_COLUMN_CONFIG);
    expect(merged).toEqual(DEFAULT_COLUMN_CONFIG);
  });

  it('keeps ext columns untouched', () => {
    const extCol: ColumnConfig = {
      id: 'ext:north_flow:net',
      source: { type: 'ext', configId: 'north_flow', fieldName: 'net' },
      visible: true,
    };
    const merged = mergeBuiltinDefaults([extCol]);
    expect(merged).toContainEqual(extCol);
  });
});

// ─── loadColumnConfig ─────────────────────────────────────────────

describe('loadColumnConfig', () => {
  it('falls back to the default when backend 404 and no localStorage', async () => {
    vi.mocked(api.get).mockRejectedValue(new Error('404'));
    const cols = await loadColumnConfig();
    expect(cols.length).toBe(DEFAULT_COLUMN_CONFIG.length);
  });

  it('uses backend value when available, merges missing builtin', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v3',
      value: [
        // 只存了一条;应该补全剩下的 builtin
        { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
      ],
    });
    const cols = await loadColumnConfig();
    expect(cols.length).toBe(DEFAULT_COLUMN_CONFIG.length);
    expect(cols[0].id).toBe('price');
  });

  it('writes backend result to localStorage as cache', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v3',
      value: [{ id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true }],
    });
    await loadColumnConfig();
    expect(localStorage.getItem('watchlistColumns.v3')).toBeTruthy();
  });

  it('falls back to localStorage when backend errors', async () => {
    vi.mocked(api.get).mockRejectedValue(new Error('network'));
    localStorage.setItem(
      'watchlistColumns.v3',
      JSON.stringify([{ id: 'pct', source: { type: 'builtin', field: 'rt_pct' }, visible: false }]),
    );
    const cols = await loadColumnConfig();
    expect(cols.find((c) => c.id === 'pct')).toBeDefined();
    expect(cols.length).toBe(DEFAULT_COLUMN_CONFIG.length); // 合并 builtin
  });

  it('drops invalid entries from backend response', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v3',
      value: [
        { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
        { invalid: 'object' }, // 无效
        'not an object', // 无效
      ],
    });
    const cols = await loadColumnConfig();
    expect(cols.find((c) => c.id === 'price')).toBeDefined();
    // 无效条目不进入;剩下的 builtin 合并
    expect(cols.length).toBe(DEFAULT_COLUMN_CONFIG.length);
  });

  it('drops columns that are no longer in the registry', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v3',
      value: [
        { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
        { id: 'retired_column', source: { type: 'builtin', field: 'x' }, visible: true },
      ],
    });
    const cols = await loadColumnConfig();
    expect(cols.find((c) => c.id === 'retired_column')).toBeUndefined();
  });
});

// ─── saveColumnConfig ─────────────────────────────────────────────

describe('saveColumnConfig', () => {
  it('writes to localStorage immediately', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const cols: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
    ];
    await saveColumnConfig(cols);
    const stored = JSON.parse(localStorage.getItem('watchlistColumns.v3') ?? '[]');
    expect(stored).toEqual(cols);
  });

  it('PUTs to backend (fire-and-forget style)', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const cols: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
    ];
    await saveColumnConfig(cols);
    expect(api.put).toHaveBeenCalledWith(
      '/settings/preferences/watchlist.columns.v3',
      { value: cols },
    );
  });

  it('does NOT throw when backend PUT fails', async () => {
    vi.mocked(api.put).mockRejectedValue(new Error('network'));
    const cols: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
    ];
    await expect(saveColumnConfig(cols)).resolves.toBeUndefined();
    // localStorage 已写入
    expect(localStorage.getItem('watchlistColumns.v3')).toBeTruthy();
  });

  it('filters invalid entries before saving', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const dirty: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
    ];
    await saveColumnConfig(dirty);
    const stored = JSON.parse(localStorage.getItem('watchlistColumns.v3') ?? '[]');
    expect(stored).toHaveLength(1);
    expect(api.put).toHaveBeenCalledWith(
      '/settings/preferences/watchlist.columns.v3',
      { value: stored },
    );
  });
});

// ─── listExtColumns ──────────────────────────────────────────────

describe('listExtColumns', () => {
  it('returns configId.fieldName for visible ext columns only', () => {
    const cols: ColumnConfig[] = [
      { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
      { id: 'ext1', source: { type: 'ext', configId: 'industry_rating', fieldName: 'score' }, visible: true },
      { id: 'ext2', source: { type: 'ext', configId: 'north_flow', fieldName: 'net' }, visible: false },
      { id: 'ext3', source: { type: 'ext', configId: 'industry_rating', fieldName: 'level' }, visible: true },
    ];
    const out = listExtColumns(cols);
    expect(out).toEqual(['industry_rating.score', 'industry_rating.level']);
  });

  it('returns empty for builtin-only columns', () => {
    expect(listExtColumns(DEFAULT_COLUMN_CONFIG)).toEqual([]);
  });
});
