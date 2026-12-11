/**
 * `useQuote(code)` — single source of truth for a stock's live quote.
 *
 * Hook shared by Market / Watchlist / Stock detail pages:
 *
 *   1. Pulls the authoritative snapshot from `/stocks/:code` (REST).
 *   2. Subscribes to live updates pushed by the background sampler. The
 *      sampler currently dispatches via a `CustomEvent` on `window` (to be
 *      replaced once the WS gateway lands); the hook listens for the event
 *      and patches the cached quote in place so all subscribers re-render
 *      within < 200ms.
 *   3. Polls `/stocks/:code` every `pollMs` (default 3s) as a fallback for
 *      when the live channel is silent (WS not connected or local dev has
 *      no sampler).
 *
 * Deliberately a thin wrapper over `@tanstack/react-query` so the cache is
 * shared across pages.
 */

import { useEffect, useRef } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';

import { Quote, stocksApi, StockDetail } from '../api/stocks';
import { toBareCode } from '../lib/board';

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

/** Push a quote update — used by the WS gateway. Tests can also
 *  drive this directly to exercise the live-update path. */
export function broadcastQuoteUpdate(update: QuoteUpdate): void {
  window.dispatchEvent(
    new CustomEvent<QuoteUpdate>(QUOTE_UPDATED_EVENT, { detail: update }),
  );
}

export const QUOTE_QUERY_KEY = (code: string) => ['stocks', code] as const;

interface UseQuoteOptions {
  /**
   * Polling interval in ms; pass `false` to disable.
   *
   * 默认 15 秒 —— 全项目的行情轮询节奏是 **4 次/分钟**(技术方案里的
   * 「行情实时性不用那么高」)。个股详情开着弹窗时也在轮询, 3 秒一次就是
   * 每分钟 20 次 —— 一个人开两个页面就把 60 次/分钟的限流吃掉了。
   */
  pollMs?: number | false;
}

/** 端点在报错时的轮询退避 —— 失败了就别按 4 次/分钟去捶它。
 *
 * ★ React Query 自己还会重试(`retry`), 所以「失败一次」在一次轮询里会
 *   变成好几个请求。接口真的挂了(500/502)时, 15 秒一次 + 重试 = 每分钟
 *   十几次请求 —— DevTools 里就是「大量频繁的请求」。失败后退到 60 秒,
 *   页面照样能自愈, 但不再刷屏。
 */
export const ERROR_POLL_MS = 60_000;

/** Fetch + live-patch a single stock quote. Returns the same shape as
 *  `useQuery` so callers can spread `{ data, isLoading, error }`. */
export function useQuote(code: string | null | undefined, options: UseQuoteOptions = {}) {
  const queryClient = useQueryClient();
  const { pollMs = 15_000 } = options;
  const liveRef = useRef<Quote | null>(null);

  const query = useQuery<QuoteEntry>({
    queryKey: code ? QUOTE_QUERY_KEY(code) : ['stocks', 'noop'],
    queryFn: async () => {
      const detail = await stocksApi.detail(code!);
      return { detail, live: liveRef.current ?? detail.quote };
    },
    enabled: Boolean(code),
    staleTime: 1000,
  });

  // 轮询: 自己管定时器, 并且 `cancelRefetch: false`。
  //
  // ★ React Query 默认的 `refetchInterval` 会在下一次轮询时**掐掉**上一次还在
  //   飞的请求(`cancelRefetch: true`)。上游一慢(响应慢于轮询间隔), 每个请求
  //   都被下一次掐掉 —— 页面永远拿不到数据, 只看到「加载失败」。
  //   后台标签页不轮询(与原来的 `refetchIntervalInBackground: false` 同口径)。
  //
  // ★ 用「链式 setTimeout」而不是 `setInterval`: 下一轮在**上一轮结束后**
  //   才排 —— 请求慢的时候不会叠成一堆(叠起来就是 DevTools 里那一串红叉)。
  //   上一轮失败时改用 60 秒的退避间隔, 别去捶一个已经挂了的端点。
  const refetchRef = useRef(query.refetch);
  refetchRef.current = query.refetch;
  const failedRef = useRef(false);
  failedRef.current = query.isError;
  useEffect(() => {
    if (!code || pollMs === false) return;
    let timer: number | null = null;
    let cancelled = false;

    const schedule = (delay: number) => {
      timer = window.setTimeout(() => {
        if (cancelled) return;
        // 后台标签页不轮询 —— 但要接着排下一轮, 别就此停下。
        if (typeof document !== 'undefined' && document.hidden) {
          schedule(delay);
          return;
        }
        void refetchRef.current({ cancelRefetch: false }).then(
          (result) =>
            schedule(result?.isError || failedRef.current ? ERROR_POLL_MS : pollMs),
          () => schedule(ERROR_POLL_MS),
        );
      }, delay);
    };

    schedule(pollMs);
    return () => {
      cancelled = true;
      if (timer != null) window.clearTimeout(timer);
    };
  }, [code, pollMs]);

  // Subscribe to live updates from the market sampler.
  useEffect(() => {
    if (!code) return;
    // ★ 比较前先归一 —— 后端推的是**项目符号**(`SZ300433`), 而页面上的
    //   code 常常是**裸码**(`300433`)。不归一就永远比不相等: 实时推送
    //   静默失效, 页面只剩轮询能更新报价。
    const target = toBareCode(code);
    const handler = (event: Event) => {
      const detail = (event as CustomEvent<QuoteUpdate>).detail;
      if (toBareCode(detail.code) !== target) return;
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
