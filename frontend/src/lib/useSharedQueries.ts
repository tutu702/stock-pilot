/**
 * Shared watchlist query hooks.
 *
 * `useWatchlist` / `useWatchlistGroups` share the list + groups cache across
 * the Watchlist page, HeaderBar, WatchlistGroupBar, etc.
 *
 * `useEnriched` uses the `QK.watchlistEnriched(group, extHash)` cache and
 * corresponds to the backend row-level enriched endpoint.
 */

import { useQuery } from '@tanstack/react-query';

import { watchlistApi } from '../api/watchlist';
import { extHash, QK } from './queryKeys';

/**
 * The user's watchlist items.
 *
 * The cache holds the **items array** — not the raw list response —
 * because every write hook (`useAdd`, `useRemoveItem`, …) writes the
 * array straight back into `QK.watchlist()`. Keeping one shape avoids
 * the `select`/write mismatch that silently empties the list after a
 * mutation.
 */
export function useWatchlist() {
  return useQuery({
    queryKey: QK.watchlist(),
    queryFn: async () => (await watchlistApi.list()).items,
    staleTime: 60_000,
  });
}

export function useWatchlistGroups() {
  return useQuery({
    queryKey: QK.watchlistGroups(),
    queryFn: () => watchlistApi.groups(),
    staleTime: 60_000,
  });
}

/**
 * Per-group count + average change for the sidebar sub-menu.
 *
 * Polled every 15 s while the sub-menu is open — the backend caches the
 * figures for 10 s, so the poll stays cheap.
 */
export function useWatchlistGroupStats(enabled = true) {
  return useQuery({
    queryKey: QK.watchlistGroupStats(),
    queryFn: () => watchlistApi.groupStats(),
    enabled,
    staleTime: 15_000,
    refetchInterval: enabled ? 15_000 : false,
  });
}

export function useEnriched(group: string, extColumns: string[] = []) {
  return useQuery({
    queryKey: QK.watchlistEnriched(group, extHash(extColumns)),
    queryFn: () =>
      watchlistApi.enriched({
        group,
        ext_columns: extColumns.length ? extColumns : undefined,
      }),
    enabled: true, // Always return enriched even on empty list (empty-state UI)
    staleTime: 60_000,
  });
}

/**
 * Daily-bar metrics for the given codes (RSI14 / 60D momentum / volume
 * ratio / signals).
 *
 * Served by a dedicated endpoint because the metrics need daily
 * K-lines, not the in-memory quote cache — keeping them out of
 * `useEnriched` keeps that hot path a single in-memory join.
 *
 * The codes are sorted in the cache key so the same set in a different
 * order hits the same entry.
 */
export function useWatchlistMetrics(codes: string[]) {
  const sorted = [...codes].sort();
  return useQuery({
    queryKey: QK.watchlistMetrics(sorted),
    queryFn: () => watchlistApi.metrics(sorted),
    enabled: sorted.length > 0,
    // The backend caches per symbol for 30 minutes — no need to
    // refetch more often than that.
    staleTime: 5 * 60_000,
  });
}
