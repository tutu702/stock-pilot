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
 *   GET /market/trading-days    → TradingDaysResponse
 *
 * ★ `?date=` —— **看哪一天的行情**: 不给日期(或给今天)⇒ 实时行情;
 *   给过去的某一天 ⇒ 本地日线宽表的历史视图(后端把周末/节假日落到最近的交易日)。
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
  /** 生效的数据源名（`tickflow` / `fuyao` / …），降级时是 `degraded`。 */
  data_source: string;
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
  /** 成交额(元) */
  amount: number;
  /** 成交量(手) */
  volume: number;
  /** The turnover rate in percent — `null` when neither the upstream nor the
   *  local share-capital table can produce it. */
  turnover_pct: number | null;
  /** N 日涨跌幅(百分数) —— 由本地日线推导, 数据不足时为 `null`。 */
  change_pct_nd: number | null;
  sparkline: number[];
}

export interface RankResponse {
  type: 'gainers' | 'losers' | 'amount' | 'volume' | 'turnover';
  items: RankItem[];
  as_of: string;
  /** N 日涨跌幅的窗口(交易日) —— 前端按它渲染列名。 */
  nd_window?: number;
}

export type RankType = 'gainers' | 'losers' | 'amount' | 'volume' | 'turnover';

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

/**
 * 那天的行情**补齐进度** —— 本地没有时后端会去数据源拿, 前端轮询它。
 *
 * * `ready` —— 那天的数据已经能出数;
 * * `syncing` —— 正在从数据源拉(看板此时回 409 `data.syncing`);
 * * `closed` —— 那天不是交易日(休市);
 * * `failed` —— 拉失败了(消息里说明原因)。
 */
export interface HistorySyncResponse {
  date: string;
  status: 'ready' | 'syncing' | 'closed' | 'failed';
  message: string;
  /** 补齐写回本地日线的行数。 */
  bars: number;
}

/** 本地宽表覆盖的交易日 —— 日期选择器的边界。 */
export interface TradingDaysResponse {
  /** 交易日（新 → 旧）—— `YYYY-MM-DD`。 */
  items: string[];
  /** 本地宽表最早覆盖的一天。 */
  earliest: string | null;
  /** 本地宽表最新覆盖的一天。 */
  latest: string | null;
  /**
   * 「今天」——**服务端**的 CST 日期。
   *
   * ★ 前端**不要**用浏览器本地时区算今天：行情与后端都按 CST，
   *   两边不是同一天时，页头与日期选择器显示的日期会不一致。
   */
  today: string;
}

export const marketApi = {
  status: () => api.get<MarketStatus>('/market/status'),

  /** `date` = `YYYY-MM-DD`; 不给 = 实时。 */
  indices: (date?: string) =>
    api.get<{ items: IndexQuote[]; as_of?: string }>('/market/indices', { query: { date } }),

  stats: (date?: string) => api.get<MarketStats>('/market/stats', { query: { date } }),

  rank: (type: RankType, limit = 20, date?: string) =>
    api.get<RankResponse>(`/market/rank/${type}`, {
      query: { limit: Math.min(Math.max(limit, 1), 100), date },
    }),

  sectors: (kind: SectorKind, limit = 10, date?: string) =>
    api.get<SectorResponse>('/market/sectors', {
      query: { kind, limit: Math.min(Math.max(limit, 1), 50), date },
    }),

  /** 有数据的交易日 —— 日期选择器据此定边界。 */
  tradingDays: (limit = 120) =>
    api.get<TradingDaysResponse>('/market/trading-days', { query: { limit } }),

  /**
   * 那天的补齐进度 —— 看板回 409 `data.syncing` 时轮询它。
   *
   * ★ 补全市场一天要一分多钟(上游限流), 所以看板**不吊着等**,
   *   而是回「正在同步」, 由前端来问进度。
   */
  historySync: (date: string) =>
    api.get<HistorySyncResponse>('/market/history/sync', { query: { date } }),
};
