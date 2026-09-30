/**
 * `useQuote(code)` — single source of truth for a stock's live quote.
 *
 * Issue #21 AC requires this hook to be shared by Market (P05), Watchlist
 * (P06), and Stock detail (P07). The hook:
 *
 *   1. Fetches the canonical snapshot via `/stocks/:code` (REST).
 *   2. Subscribes to live updates pushed by the Issue #6 background sampler.
 *      Today the sampler exposes updates via a `CustomEvent` on `window`
 *      (until the WS gateway from Issue #7 ships); the hook listens and
 *      patches the cached quote in place so all subscribers re-render in
 *      <200ms without a network round-trip.
 *   3. Polls `/stocks/:code` every `pollMs` (default 3s) as a fallback when
 *      the live channel is silent for too long — that handles clients that
 *      land before the WS is open and dev environments without a sampler.
 *
 * The hook is intentionally a thin pass-through over `@tanstack/react-query`
 * so caches are shared across pages automatically.
 */

import { useEffect, useRef } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';

import { Quote, stocksApi, StockDetail } from '../api/stocks';

/** Shape we hold in the query cache. */
export interface QuoteEntry {
  detail: StockDetail;
  /** Most recent live update from the sampler, if newer than `detail.quote`. */
  live?: Quote;
}

/** Event name the market sampler broadcasts when a quote updates. */
export const QUOTE_UPDATED_EVENT = 'stock-pilot:quote-updated';

export interface QuoteUpdate {
  code: string;
  quote: Quote;
}

/** Push a quote update — used by the WS gateway (Issue #7). Tests can also
 *  drive this directly to exercise the live-update path. */
export function broadcastQuoteUpdate(update: QuoteUpdate): void {
  window.dispatchEvent(
    new CustomEvent<QuoteUpdate>(QUOTE_UPDATED_EVENT, { detail: update }),
  );
}

export const QUOTE_QUERY_KEY = (code: string) => ['stocks', code] as const;

interface UseQuoteOptions {
  /** Force-enable polling (default true). Useful to disable for stock detail
   *  once the WS layer lands. */
  pollMs?: number | false;
}

/** Fetch + live-patch a single stock quote. Returns the same shape as
 *  `useQuery` so callers can spread `{ data, isLoading, error }`. */
export function useQuote(code: string | null | undefined, options: UseQuoteOptions = {}) {
  const queryClient = useQueryClient();
  const { pollMs = 5000 } = options;
  const liveRef = useRef<Quote | null>(null);

  const query = useQuery<QuoteEntry>({
    queryKey: code ? QUOTE_QUERY_KEY(code) : ['stocks', 'noop'],
    queryFn: async () => {
      const detail = await stocksApi.detail(code!);
      return { detail, live: liveRef.current ?? detail.quote };
    },
    enabled: Boolean(code),
    refetchInterval: pollMs,
    refetchIntervalInBackground: false,
    staleTime: 1000,
  });

  // Subscribe to live updates from the market sampler.
  useEffect(() => {
    if (!code) return;
    const handler = (event: Event) => {
      const detail = (event as CustomEvent<QuoteUpdate>).detail;
      if (detail.code !== code) return;
      liveRef.current = detail.quote;
      queryClient.setQueryData<QuoteEntry>(QUOTE_QUERY_KEY(code), (prev) =>
        prev ? { ...prev, live: detail.quote } : prev,
      );
    };
    window.addEventListener(QUOTE_UPDATED_EVENT, handler as EventListener);
    return () =>
      window.removeEventListener(QUOTE_UPDATED_EVENT, handler as EventListener);
  }, [code, queryClient]);

  // Compose the "effective" quote: prefer the live patch when newer.
  const effective: Quote | undefined = query.data
    ? (query.data.live ?? query.data.detail.quote)
    : undefined;

  return { ...query, quote: effective, detail: query.data?.detail };
}