/**
 * Market API — typed wrappers for the dashboard endpoints (Issue #7 backend).
 *
 * All endpoints are JWT-protected; the bearer token is injected by `api.client`.
 *
 * Endpoint contracts (SPEC §4.4 + backend `routes::market`):
 *   GET /market/status          → MarketStatus
 *   GET /market/indices         → { items: IndexQuote[] }
 *   GET /market/stats           → MarketStats
 *   GET /market/rank/:type      → RankResponse     (type ∈ gainers|losers|volume)
 *
 * Every response can degrade into the same shape with `data_source: "degraded"`
 * — the pages treat that flag as "show last cached value + retry banner".
 */

import { api } from './client';

export type MarketSession = 'morning' | 'afternoon' | 'closed';

export interface MarketStatus {
  is_trading: boolean;
  session: MarketSession;
  server_time: string;
  last_data_update: string;
  data_source: 'tickflow' | 'degraded';
  delay_seconds: number;
}

export interface IndexQuote {
  code: string;
  name: string;
  price: number;
  change: number;
  change_pct: number;
  timestamp: string;
}

export interface MarketStats {
  advance: number;
  decline: number;
  limit_up: number;
  limit_down: number;
  flat: number;
  timestamp: string;
}

export interface RankItem {
  rank: number;
  code: string;
  name: string;
  price: number;
  change_pct: number;
  amount: number;
  sparkline: number[];
}

export interface RankResponse {
  type: 'gainers' | 'losers' | 'volume';
  items: RankItem[];
  as_of: string;
}

export type RankType = 'gainers' | 'losers' | 'volume';

export const marketApi = {
  status: () => api.get<MarketStatus>('/market/status'),

  indices: () => api.get<{ items: IndexQuote[] }>('/market/indices'),

  stats: () => api.get<MarketStats>('/market/stats'),

  rank: (type: RankType, limit = 20) =>
    api.get<RankResponse>(`/market/rank/${type}?limit=${Math.min(Math.max(limit, 1), 100)}`),
};