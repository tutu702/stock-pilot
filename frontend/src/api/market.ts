/**
 * Market API — typed wrappers for the dashboard endpoints (Issue #7 backend).
 *
 * All endpoints are JWT-protected; the bearer token is injected by `api.client`.
 *
 * Endpoint contracts (SPEC §4.4 + backend `routes::market`):
 *   GET /market/status          → MarketStatus
 *   GET /market/indices         → { items: IndexQuote[] }
 *   GET /market/stats           → MarketStats
 *   GET /market/rank/:type      → RankResponse     (type ∈ gainers|losers|volume|turnover)
 *   GET /market/sectors         → SectorResponse   (?kind=all|industry|concept)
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
  /** The traded value of the whole market (yuan). */
  total_amount: number;
  /** The average traded value per stock (yuan). */
  avg_amount: number;
  timestamp: string;
}

export interface RankItem {
  rank: number;
  code: string;
  name: string;
  price: number;
  change_pct: number;
  amount: number;
  /** The turnover rate in percent — `null` when the upstream omits it. */
  turnover_pct: number | null;
  sparkline: number[];
}

export interface RankResponse {
  type: 'gainers' | 'losers' | 'volume' | 'turnover';
  items: RankItem[];
  as_of: string;
}

export type RankType = 'gainers' | 'losers' | 'volume' | 'turnover';

/** The stock leading a board. */
export interface SectorLeader {
  code: string;
  name: string;
  change_pct: number;
}

/** One board (板块) in the sector ranking. */
export interface SectorItem {
  rank: number;
  name: string;
  /** How many stocks the board holds. */
  count: number;
  /** Equal-weighted average change of the constituents (percent). */
  change_pct: number;
  leader: SectorLeader | null;
}

export interface SectorResponse {
  kind: 'all' | 'industry' | 'concept';
  items: SectorItem[];
  as_of: string;
}

export type SectorKind = 'all' | 'industry' | 'concept';

export const marketApi = {
  status: () => api.get<MarketStatus>('/market/status'),

  indices: () => api.get<{ items: IndexQuote[] }>('/market/indices'),

  stats: () => api.get<MarketStats>('/market/stats'),

  rank: (type: RankType, limit = 20) =>
    api.get<RankResponse>(`/market/rank/${type}?limit=${Math.min(Math.max(limit, 1), 100)}`),

  sectors: (kind: SectorKind, limit = 10) =>
    api.get<SectorResponse>(
      `/market/sectors?kind=${kind}&limit=${Math.min(Math.max(limit, 1), 50)}`,
    ),
};