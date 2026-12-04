/**
 * React Query key factory + SSE invalidation allowlist.
 *
 * Design notes:
 *   - Single `QK` factory centralizes all cache keys to avoid scattering.
 *   - Keys use the array form (not string concatenation).
 *   - `SSE_INVALIDATE_PREFIXES` is a precise allowlist — using
 *     `['watchlist']` wholesale would also wipe `list` / `groups` / `columns`
 *     config caches, which we want to preserve.
 */

import { shortHash } from './blake3';

export const QK = {
  watchlist: () => ['watchlist', 'list'] as const,
  watchlistGroups: () => ['watchlist', 'groups'] as const,
  /**
   * Per-group count + average change, keyed by 'all' | 'ungrouped' | group id.
   * Drives the sidebar group sub-menu.
   */
  watchlistGroupStats: () => ['watchlist', 'group-stats'] as const,
  /**
   * Enriched cache key: group + ext_columns combination.
   * - `ext_hash` is the short hash of the sorted join of `extColumnsParam`.
   */
  watchlistEnriched: (group: string, extHash: string) =>
    ['watchlist', 'enriched', group, extHash] as const,
  watchlistKlineBatch: (symbols: string[], days: number) =>
    ['watchlist', 'kline-batch', symbols.slice().sort().join(','), days] as const,
  /**
   * Daily-bar metrics (RSI14 / 60D momentum / volume ratio / signals).
   * Codes are sorted so the same set in a different order hits the
   * same cache entry.
   */
  watchlistMetrics: (codes: string[]) =>
    ['watchlist', 'metrics', codes.slice().sort().join(',')] as const,
  minuteBatch: (symbols: string[]) =>
    ['watchlist', 'minute-batch', symbols.slice().sort().join(',')] as const,
  watchlistColumns: () => ['watchlist', 'columns'] as const,
  /**
   * 「显示在侧边栏」偏好 — 自选分组是否在左侧菜单展开成子菜单。
   */
  watchlistGroupsInNav: () => ['watchlist', 'groups-in-nav'] as const,
  /** Instrument search */
  instrumentSearch: (q: string, types: string) =>
    ['instrument-search', q.trim(), types] as const,
  /** Per-stock detail cache */
  stockDetail: (code: string) => ['stocks', code] as const,
  /** 数据源卡片列表 */
  dataSources: () => ['data-sources', 'list'] as const,
  /** 能力矩阵(数据集 × 源 × 当前路由) */
  dataSourceMatrix: () => ['data-sources', 'capability-matrix'] as const,
} as const;

/**
 * SSE invalidation allowlist — only the following prefixes are invalidated
 * when a tick is pushed. Wholesale `['watchlist']` is intentionally avoided
 * so `list` / `groups` / `columns` config caches survive.
 */
export const SSE_INVALIDATE_PREFIXES = [
  ['watchlist', 'enriched'],
  ['watchlist', 'kline-batch'],
] as const;

/**
 * Convert an `extColumns` array into a stable short hash.
 * Usage: `extHash(extColumnsParam)` → `QK.watchlistEnriched(group, hash)`.
 */
export function extHash(extColumns: string[]): string {
  if (extColumns.length === 0) return 'none';
  return shortHash(extColumns.slice().sort().join(','));
}
