/**
 * Watchlist filter chain.
 *
 * Pure function (no IO / state), easy to unit-test.
 * Pipeline order:
 *   selectedGroup → board → exclude ST → value/text filter → search
 *
 * Board classification:
 *   - SH main board: 60 prefix (also covers STAR 68, BJ 43/83/87)
 *   - SZ main board: 00/30/20 prefix
 *   - ETF: 51/56/58 prefix (asset_type='etf')
 *   - Index: anything that doesn't match the above rules
 *
 * Note: board rules mirror the backend `AssetType::from_symbol`.
 */

import type { EnrichedRow, WatchlistGroup } from '../api/watchlist';

/** Board enum */
export type Board =
  | 'all'           // No filter
  | 'sh_main'       // SH main board 60
  | 'sh_star'       // STAR 68
  | 'sz_main'       // SZ main board 00/20
  | 'chinext'       // ChiNext 30
  | 'bj'            // Beijing Stock Exchange 43/83/87
  | 'etf'           // ETF
  | 'index';        // Index

export function boardOfSymbol(symbol: string, assetType: string): Board {
  if (assetType === 'etf') return 'etf';
  if (assetType === 'index') return 'index';
  const code = symbol.replace(/^[A-Z]+/, ''); // Strip SH/SZ/BJ prefix
  if (code.startsWith('60')) return 'sh_main';
  if (code.startsWith('68')) return 'sh_star';
  if (code.startsWith('00') || code.startsWith('20')) return 'sz_main';
  if (code.startsWith('30')) return 'chinext';
  if (code.startsWith('43') || code.startsWith('83') || code.startsWith('87')) return 'bj';
  return 'index';
}

export interface FilterOptions {
  selectedGroup: string;       // 'all' | 'ungrouped' | groupId
  groups: WatchlistGroup[];
  boards: Set<Board>;          // Selected boards (default: all selected)
  excludeST: boolean;          // Exclude ST/*ST
  query: string;               // Substring match against code/name
}

export const ALL_BOARDS: Board[] = [
  'sh_main', 'sh_star', 'sz_main', 'chinext', 'bj', 'etf', 'index',
];

/** Apply the filter chain and return the filtered rows. */
export function filterWatchlist(
  rows: EnrichedRow[],
  opts: FilterOptions,
): EnrichedRow[] {
  // 1) Group filter (already handled by backend enriched; defensive here)
  let filtered = rows;
  if (opts.selectedGroup !== 'all') {
    if (opts.selectedGroup === 'ungrouped') {
      filtered = filtered.filter((r) => r.group_ids.length === 0);
    } else {
      filtered = filtered.filter((r) => r.group_ids.includes(opts.selectedGroup));
    }
  }

  // 2) Board filter
  if (opts.boards.size > 0 && opts.boards.size < ALL_BOARDS.length) {
    filtered = filtered.filter((r) =>
      opts.boards.has(boardOfSymbol(r.symbol, r.asset_type)),
    );
  }

  // 3) Exclude ST (name contains "ST")
  if (opts.excludeST) {
    filtered = filtered.filter((r) => !r.name.toUpperCase().includes('ST'));
  }

  // 4) Substring search (code/name, case-insensitive)
  const q = opts.query.trim().toLowerCase();
  if (q) {
    filtered = filtered.filter(
      (r) => r.code.toLowerCase().includes(q) || r.name.toLowerCase().includes(q),
    );
  }

  return filtered;
}

/** Compute the hidden-by-filter count (for the header "filtered N" badge). */
export function hiddenCount(
  rows: EnrichedRow[],
  opts: FilterOptions,
): number {
  return rows.length - filterWatchlist(rows, opts).length;
}
