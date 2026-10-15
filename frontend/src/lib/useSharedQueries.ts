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

export function useWatchlist() {
  return useQuery({
    queryKey: QK.watchlist(),
    queryFn: () => watchlistApi.list(),
    select: (res) => res.items,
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
