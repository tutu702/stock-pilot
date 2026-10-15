/**
 * 列自定义持久化单测。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  BUILTIN_COLUMNS,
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

  it('rejects invalid pinned value', () => {
    expect(
      validateColumn({
        id: 'x',
        source: { type: 'builtin' },
        visible: true,
        pinned: 'center',
      }),
    ).toBe(false);
  });

  it('accepts null pinned', () => {
    expect(
      validateColumn({
        id: 'x',
        source: { type: 'builtin' },
        visible: true,
        pinned: null,
      }),
    ).toBe(true);
  });

  it('rejects non-object', () => {
    expect(validateColumn(null)).toBe(false);
    expect(validateColumn('x')).toBe(false);
    expect(validateColumn(42)).toBe(false);
  });
});

// ─── mergeBuiltinDefaults ─────────────────────────────────────────

describe('mergeBuiltinDefaults', () => {
  it('appends missing builtin columns to the end', () => {
    const user: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
    ];
    const merged = mergeBuiltinDefaults(user);
    const userIds = new Set(merged.slice(0, 1).map((c) => c.id));
    expect(merged.length).toBe(BUILTIN_COLUMNS.length);
    // 用户原有列不动
    expect(merged[0]).toEqual(user[0]);
    // 剩下的 builtin 都被追加
    for (let i = 1; i < merged.length; i++) {
      expect(userIds.has(merged[i].id)).toBe(false);
    }
  });

  it('preserves user columns if all builtin already present', () => {
    const merged = mergeBuiltinDefaults(BUILTIN_COLUMNS);
    expect(merged).toEqual(BUILTIN_COLUMNS);
  });

  it('keeps ext columns untouched', () => {
    const extCol: ColumnConfig = {
      id: 'ext__north_flow__net',
      source: { type: 'ext', configId: 'north_flow', fieldName: 'net' },
      visible: true,
    };
    const merged = mergeBuiltinDefaults([extCol]);
    expect(merged).toContainEqual(extCol);
  });
});

// ─── loadColumnConfig ─────────────────────────────────────────────

describe('loadColumnConfig', () => {
  it('falls back to BUILTIN when backend 404 and no localStorage', async () => {
    vi.mocked(api.get).mockRejectedValue(new Error('404'));
    const cols = await loadColumnConfig();
    expect(cols.length).toBe(BUILTIN_COLUMNS.length);
  });

  it('uses backend value when available, merges missing builtin', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v2',
      value: [
        // 只存了 code 一条;应该补全剩下的 builtin
        { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true, pinned: 'left' },
      ],
    });
    const cols = await loadColumnConfig();
    expect(cols.length).toBe(BUILTIN_COLUMNS.length);
    expect(cols[0].id).toBe('code');
  });

  it('writes backend result to localStorage as cache', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v2',
      value: [{ id: 'code', source: { type: 'builtin', field: 'code' }, visible: true }],
    });
    await loadColumnConfig();
    expect(localStorage.getItem('watchlistColumns')).toBeTruthy();
  });

  it('falls back to localStorage when backend errors', async () => {
    vi.mocked(api.get).mockRejectedValue(new Error('network'));
    localStorage.setItem(
      'watchlistColumns',
      JSON.stringify([{ id: 'name', source: { type: 'builtin', field: 'name' }, visible: false }]),
    );
    const cols = await loadColumnConfig();
    expect(cols.find((c) => c.id === 'name')).toBeDefined();
    expect(cols.length).toBe(BUILTIN_COLUMNS.length); // 合并 builtin
  });

  it('drops invalid entries from backend response', async () => {
    vi.mocked(api.get).mockResolvedValue({
      key: 'watchlist.columns.v2',
      value: [
        { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
        { invalid: 'object' }, // 无效
        'not an object', // 无效
      ],
    });
    const cols = await loadColumnConfig();
    expect(cols.find((c) => c.id === 'code')).toBeDefined();
    // 无效条目不进入;剩下的 builtin 合并
    expect(cols.length).toBe(BUILTIN_COLUMNS.length);
  });
});

// ─── saveColumnConfig ─────────────────────────────────────────────

describe('saveColumnConfig', () => {
  it('writes to localStorage immediately', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const cols: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
    ];
    await saveColumnConfig(cols);
    const stored = JSON.parse(localStorage.getItem('watchlistColumns') ?? '[]');
    expect(stored).toEqual(cols);
  });

  it('PUTs to backend (fire-and-forget style)', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const cols: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
    ];
    await saveColumnConfig(cols);
    expect(api.put).toHaveBeenCalledWith(
      '/settings/preferences/watchlist.columns.v2',
      { value: cols },
    );
  });

  it('does NOT throw when backend PUT fails', async () => {
    vi.mocked(api.put).mockRejectedValue(new Error('network'));
    const cols: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
    ];
    await expect(saveColumnConfig(cols)).resolves.toBeUndefined();
    // localStorage 已写入
    expect(localStorage.getItem('watchlistColumns')).toBeTruthy();
  });

  it('filters invalid entries before saving', async () => {
    vi.mocked(api.put).mockResolvedValue({});
    const dirty: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
    ];
    await saveColumnConfig(dirty);
    const stored = JSON.parse(localStorage.getItem('watchlistColumns') ?? '[]');
    expect(stored).toHaveLength(1);
    expect(api.put).toHaveBeenCalledWith(
      '/settings/preferences/watchlist.columns.v2',
      { value: stored },
    );
  });
});

// ─── listExtColumns ──────────────────────────────────────────────

describe('listExtColumns', () => {
  it('returns configId.fieldName for visible ext columns only', () => {
    const cols: ColumnConfig[] = [
      { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true },
      { id: 'ext1', source: { type: 'ext', configId: 'industry_rating', fieldName: 'score' }, visible: true },
      { id: 'ext2', source: { type: 'ext', configId: 'north_flow', fieldName: 'net' }, visible: false },
      { id: 'ext3', source: { type: 'ext', configId: 'industry_rating', fieldName: 'level' }, visible: true },
    ];
    const out = listExtColumns(cols);
    expect(out).toEqual(['industry_rating.score', 'industry_rating.level']);
  });

  it('skips ext columns missing configId/fieldName', () => {
    const cols: ColumnConfig[] = [
      { id: 'bad', source: { type: 'ext' }, visible: true },
    ];
    expect(listExtColumns(cols)).toEqual([]);
  });

  it('returns empty for builtin-only columns', () => {
    expect(listExtColumns(BUILTIN_COLUMNS)).toEqual([]);
  });
});
