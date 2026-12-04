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

import { QK, SSE_INVALIDATE_PREFIXES } from '../lib/queryKeys';
import { useSessionStore } from '../auth/store';
import { broadcastQuoteUpdate } from './useQuote';
import type { Quote } from '../api/stocks';

/** Backend SSE event name (aligned with backend routes::ws::EventName::QuoteUpdated) */
const QUOTE_UPDATED_EVENT = 'quote.updated';

/** Backoff cap */
const MAX_BACKOFF_MS = 60_000;
/** Consecutive-failure threshold for raising the toast */
const TOAST_THRESHOLD = 3;
/** Toast event name (subscribed by the frontend Toast component) */
const SSE_RECONNECT_TOAST = 'stock-pilot:sse-reconnect-failed';
/** 合并一串行情事件的去抖窗口(ms)。 */
const INVALIDATE_DEBOUNCE_MS = 800;

interface QuoteUpdateEvent {
  symbol: string;
  /** 后端推的就是整个 `Quote` 结构 —— 复用同一份类型, 不另抄一遍。 */
  quote: Quote;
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
    let invalidateTimer: number | null = null;
    let consecutiveFailures = 0;
    let cancelled = false;

    /** 这只票在自选里吗 —— 自选表只有自选股, 别的票变了不用刷它。 */
    const isWatched = (symbol: string): boolean => {
      const items = queryClient.getQueryData(QK.watchlist()) as
        | Array<{ code: string; symbol: string }>
        | undefined;
      // 自选缓存还没热 —— 不拦(宁可多刷一次, 别漏更新)。
      if (!items) return true;
      return items.some((it) => it.symbol === symbol || it.code === symbol);
    };

    /**
     * 失效自选相关的前缀 —— **合并一串事件**。
     *
     * ★ 行情事件很密(每个 tick 每只变了的票一条)。每条事件都 invalidate 一次
     *   = 自选表被刷成请求风暴, 还会把 60 次/分钟的限流打爆 —— 连带个股详情
     *   都拿不到数据(429)。所以: 只在「这只票在自选里」时失效, 并且尾部去抖,
     *   一批事件只发一次请求。
     */
    const scheduleInvalidate = (symbol: string) => {
      if (!isWatched(symbol)) return;
      if (invalidateTimer != null) return;
      invalidateTimer = window.setTimeout(() => {
        invalidateTimer = null;
        for (const prefix of SSE_INVALIDATE_PREFIXES) {
          queryClient.invalidateQueries({
            queryKey: prefix as readonly unknown[],
            exact: false,
          });
        }
      }, INVALIDATE_DEBOUNCE_MS);
    };

    function connect() {
      if (cancelled) return;
      // `EventSource` 不能自定义请求头 —— 鉴权只能走查询参数
      // (后端 `/intraday/stream` 与 `/ws/market` 同一个约定)。
      const token = useSessionStore.getState().accessToken;
      const url = token
        ? `/api/v1/intraday/stream?token=${encodeURIComponent(token)}`
        : '/api/v1/intraday/stream';
      es = new EventSource(url);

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

        // 2) Precisely invalidate enriched (allowlist) —— 合并 + 只管自选股。
        scheduleInvalidate(payload.symbol);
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
      if (invalidateTimer != null) window.clearTimeout(invalidateTimer);
      es?.close();
      es = null;
    };
  }, [enabled, queryClient]);
}

/** SSE reconnect toast event name (subscribed by the Toast component) */
export const SSE_RECONNECT_TOAST_EVENT = SSE_RECONNECT_TOAST;
