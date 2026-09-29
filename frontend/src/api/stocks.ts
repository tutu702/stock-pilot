/**
 * Stock API — typed wrappers (Issue #8 backend, SPEC §4.5).
 *
 *   GET /stocks/:code            → StockDetail
 *   GET /stocks/:code/kline      → KlineResponse   (?period=1m|5m|15m|30m|1h|day|week|month&from=&to=)
 *   GET /stocks/:code/intraday   → { points: IntradayPoint[], big_orders: ... }
 *   GET /stocks/:code/fundamentals → Fundamentals
 *   GET /stocks/search?q=...     → { items: SearchHit[] }
 */

import { api } from './client';

export interface Quote {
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
  pe_ttm?: number;
  pb?: number;
  timestamp: string;
}

export interface StockDetail {
  code: string;
  name: string;
  market: 'SH' | 'SZ';
  industry: string;
  list_date: string;
  status: 'listed' | 'suspended' | 'delisted';
  quote: Quote;
  is_watchlisted: boolean;
}

export type KlinePeriod = '1m' | '5m' | '15m' | '30m' | '1h' | 'day' | 'week' | 'month';

export interface KlineBar {
  ts: string;
  open: number;
  high: number;
  low: number;
  close: number;
  volume: number;
  amount: number;
}

export interface KlineResponse {
  period: KlinePeriod;
  code: string;
  bars: KlineBar[];
}

export interface IntradayPoint {
  ts: string;
  price: number;
  volume: number;
  avg_price: number;
}

export interface Fundamentals {
  main_business: string;
  industry: string;
  pe_ttm: number;
  pb: number;
  roe: number;
  profit_growth_5y: number[];
  dividend_yield: number;
  as_of: string;
}

export interface SearchHit {
  code: string;
  name: string;
  market: 'SH' | 'SZ';
  status: string;
}

export const stocksApi = {
  detail: (code: string) => api.get<StockDetail>(`/stocks/${encodeURIComponent(code)}`),

  kline: (code: string, params: { period: KlinePeriod; from?: string; to?: string }) => {
    const search = new URLSearchParams({ period: params.period });
    if (params.from) search.set('from', params.from);
    if (params.to) search.set('to', params.to);
    return api.get<KlineResponse>(
      `/stocks/${encodeURIComponent(code)}/kline?${search.toString()}`,
    );
  },

  intraday: (code: string) =>
    api.get<{ points: IntradayPoint[]; big_orders: IntradayPoint[] }>(
      `/stocks/${encodeURIComponent(code)}/intraday`,
    ),

  fundamentals: (code: string) =>
    api.get<Fundamentals>(`/stocks/${encodeURIComponent(code)}/fundamentals`),

  search: (q: string) =>
    api.get<{ items: SearchHit[] }>(`/stocks/search?q=${encodeURIComponent(q)}`),
};