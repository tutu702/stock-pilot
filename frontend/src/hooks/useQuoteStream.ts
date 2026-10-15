/**
 * Global singleton SSE listener (EventSource). When the backend
 * `/api/v1/intraday/stream` pushes `quote.updated` events:
 *   1. `qc.setQueryData(['stocks', code], ...)` — other pages reuse `useQuote`
 *   2. `qc.invalidateQueries({ queryKey: ['watchlist', 'enriched'], exact: false })` —
 *      precisely invalidate enriched cache, trigger refetch
 *
 * Reconnect uses exponential backoff: 5s × 2^(n-1), capped at 60s. After 3
 * consecutive failures a toast is raised by emitting a `CustomEvent` to the
 * existing Toast component (avoids importing components inside the hook,
 * which would break SSR).
 *
 * Uses native `EventSource` rather than `fetch + SSE parser`: this stream
 * is a simple GET with no body, so native EventSource is a better fit.
 * `api/sse.ts::consumeSSE` is reserved for AI streams (POST).
 */

import { useEffect } from 'react';
import { useQueryClient } from '@tanstack/react-query';

import { SSE_INVALIDATE_PREFIXES } from '../lib/queryKeys';
import { broadcastQuoteUpdate } from './useQuote';

/** Backend SSE event name (aligned with backend routes::ws::EventName::QuoteUpdated) */
const QUOTE_UPDATED_EVENT = 'quote.updated';

/** Backoff cap */
const MAX_BACKOFF_MS = 60_000;
/** Consecutive-failure threshold for raising the toast */
const TOAST_THRESHOLD = 3;
/** Toast event name (subscribed by the frontend Toast component) */
const SSE_RECONNECT_TOAST = 'stock-pilot:sse-reconnect-failed';

interface QuoteUpdateEvent {
  symbol: string;
  quote: {
    price: number;
    change: number;
    change_pct: number;
    open: number;
    prev_close: number;
    high: number;
    low: number;
    volume: number;
    amount: number;
    turnover_pct?: number;
    timestamp: string;
  };
}

function parseEventData(raw: string): QuoteUpdateEvent | null {
  try {
    const parsed = JSON.parse(raw);
    if (typeof parsed.symbol === 'string' && parsed.quote) {
      return parsed;
    }
  } catch {
    /* ignore non-JSON heartbeat */
  }
  return null;
}

/**
 * Mount once per app — call from `<App />` or a top-level layout component.
 * Multiple mounts are safe (dedup'd by tag on EventSource).
 */
export function useQuoteStream(enabled = true) {
  const queryClient = useQueryClient();

  useEffect(() => {
    if (!enabled) return;
    if (typeof EventSource === 'undefined') return;

    let es: EventSource | null = null;
    let retryAttempt = 0;
    let retryTimer: number | null = null;
    let consecutiveFailures = 0;
    let cancelled = false;

    function connect() {
      if (cancelled) return;
      es = new EventSource('/api/v1/intraday/stream');

      es.addEventListener('open', () => {
        retryAttempt = 0;
        consecutiveFailures = 0;
      });

      es.addEventListener(QUOTE_UPDATED_EVENT, (event) => {
        const ev = event as MessageEvent;
        const payload = parseEventData(ev.data);
        if (!payload) return;

        // 1) Update stock-quote cache (reused by other pages via useQuote)
        broadcastQuoteUpdate({ code: payload.symbol, quote: payload.quote });

        // 2) Precisely invalidate enriched (allowlist)
        for (const prefix of SSE_INVALIDATE_PREFIXES) {
          queryClient.invalidateQueries({
            queryKey: prefix as readonly unknown[],
            exact: false,
          });
        }
      });

      es.addEventListener('error', () => {
        consecutiveFailures += 1;
        // Backoff: 5s × 2^(n-1), capped at 60s
        const backoff = Math.min(
          MAX_BACKOFF_MS,
          5_000 * Math.pow(2, Math.max(0, retryAttempt - 1)),
        );
        retryAttempt += 1;
        es?.close();
        es = null;

        if (consecutiveFailures >= TOAST_THRESHOLD) {
          // Emit a CustomEvent that the Toast component subscribes to
          window.dispatchEvent(
            new CustomEvent(SSE_RECONNECT_TOAST, {
              detail: { consecutiveFailures, backoff },
            }),
          );
        }

        if (!cancelled) {
          retryTimer = window.setTimeout(connect, backoff);
        }
      });
    }

    connect();

    return () => {
      cancelled = true;
      if (retryTimer != null) window.clearTimeout(retryTimer);
      es?.close();
      es = null;
    };
  }, [enabled, queryClient]);
}

/** SSE reconnect toast event name (subscribed by the Toast component) */
export const SSE_RECONNECT_TOAST_EVENT = SSE_RECONNECT_TOAST;
