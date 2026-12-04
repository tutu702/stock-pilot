/**
 * Stock API — typed wrappers (Issue #8 backend, SPEC §4.5).
 *
 *   GET /stocks/:code            → StockDetail
 *   GET /stocks/:code/kline      → KlineResponse   (?period=1m|5m|15m|30m|1h|day|week|month&from=&to=)
 *   GET /stocks/:code/intraday   → IntradayPoint[]  (?date=YYYY-MM-DD)
 *   GET /stocks/:code/fundamentals → Fundamentals
 *   GET /stocks/:code/levels     → LevelsResponse  (?days=250)
 *
 * Note: ticker search lives at `/instruments/search`
 * (see `api/instruments.ts` → `instrumentsApi.search`).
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
  /**
   * 后端是 `Option<f64>` —— **没有值时序列化成 `null`, 不是 `undefined`**。
   *
   * ★ 写成 `turnover_pct?: number` 时 TypeScript 以为「不存在 = undefined」,
   *   于是 `quote.turnover_pct !== undefined` 这道判断对 `null` 是**放行**的 ——
   *   紧接着 `null.toFixed(2)` 就把整个页面炸了(ErrorBoundary: 整页白屏)。
   */
  turnover_pct: number | null;
  pe_ttm: number | null;
  pb: number | null;
  timestamp: string;
}

export interface StockDetail {
  code: string;
  name: string;
  market: 'SH' | 'SZ';
  industry: string;
  /** 后端 `Option<String>` —— 没有时是 `null`。 */
  list_date: string | null;
  status: 'listed' | 'suspended' | 'delisted';
  quote: Quote;
  is_watchlisted: boolean;
  /** 报价是降级来的(上游拿不到, 退回最后一次已知 / 本地收盘价)。 */
  degraded?: boolean;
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

export interface KlineIndicators {
  ma5: Array<number | null>;
  ma10: Array<number | null>;
  ma20: Array<number | null>;
  ma60: Array<number | null>;
  macd: {
    diff: Array<number | null>;
    dea: Array<number | null>;
    hist: Array<number | null>;
  };
  kdj: {
    k: Array<number | null>;
    d: Array<number | null>;
    j: Array<number | null>;
  };
  rsi: Array<number | null>;
  boll: {
    upper: Array<number | null>;
    mid: Array<number | null>;
    lower: Array<number | null>;
  };
  vol_ma5: Array<number | null>;
  vol_ma10: Array<number | null>;
  /** Turnover rate in percent — `null` when the share count is unknown. */
  turnover: Array<number | null>;
}

export interface KlineResponse {
  period: KlinePeriod;
  code: string;
  bars: KlineBar[];
  indicators: KlineIndicators;
}

export interface IntradayPoint {
  ts: string;
  price: number;
  volume: number;
  avg_price: number;
}

export interface Fundamentals {
  name: string;
  industry: string;
  listing_date: string | null;
  /** The reporting period the numbers belong to. */
  period_end: string | null;
  announce_date: string | null;

  price: number | null;
  pe: number | null;
  pb: number | null;
  ps: number | null;
  market_cap: number | null;
  float_cap: number | null;

  roe: number | null;
  roa: number | null;
  gross_margin: number | null;
  net_margin: number | null;

  revenue_yoy: number | null;
  net_income_yoy: number | null;

  eps: number | null;
  bps: number | null;
  ocfps: number | null;

  debt_to_asset_ratio: number | null;
  total_assets: number | null;
  total_liabilities: number | null;
  total_equity: number | null;

  revenue: number | null;
  net_income: number | null;
  net_operating_cash_flow: number | null;
  capex: number | null;

  total_shares: number | null;
  float_shares: number | null;
}

/** The eleven key price level groups the backend computes. */
export type LevelType =
  | 'sr'
  | 'pivot'
  | 'extreme'
  | 'boll'
  | 'keltner_s'
  | 'keltner_m'
  | 'keltner_l'
  | 'atr_stop'
  | 'gap'
  | 'fib'
  | 'round';

export interface PriceLevel {
  value: number;
  label: string;
  type: LevelType;
  side: 'resistance' | 'support' | 'neutral';
  strength?: 'strong' | 'medium' | 'weak';
  /** Pivot only: 0 = P, 1 = R1/S1, 2 = R2/S2, 3 = R3/S3. */
  rank?: number;
}

/** A band sampled per day — the upper / lower rails of a moving channel. */
export interface BandSeries {
  upper: Array<number | null>;
  lower: Array<number | null>;
  mid?: Array<number | null>;
}

export interface AtrSeries {
  stop_loss: Array<number | null>;
  take_profit: Array<number | null>;
}

export interface LevelSeries {
  boll?: BandSeries;
  keltner_s?: BandSeries;
  keltner_m?: BandSeries;
  keltner_l?: BandSeries;
  atr?: AtrSeries;
}

export interface LevelsResponse {
  code: string;
  close: number | null;
  /** Trading dates — 1:1 with the series vectors. */
  dates: string[];
  levels: Partial<Record<LevelType, PriceLevel[]>>;
  series: LevelSeries;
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

  intraday: (code: string, params: { date?: string } = {}) => {
    const search = new URLSearchParams();
    if (params.date) search.set('date', params.date);
    const suffix = search.toString() ? `?${search.toString()}` : '';
    return api.get<IntradayPoint[]>(`/stocks/${encodeURIComponent(code)}/intraday${suffix}`);
  },

  fundamentals: (code: string) =>
    api.get<Fundamentals>(`/stocks/${encodeURIComponent(code)}/fundamentals`),

  levels: (
    code: string,
    params: { days?: number; from?: string; to?: string } = {},
  ) => {
    const search = new URLSearchParams();
    if (params.days) search.set('days', String(params.days));
    if (params.from) search.set('from', params.from);
    if (params.to) search.set('to', params.to);
    const suffix = search.toString() ? `?${search.toString()}` : '';
    return api.get<LevelsResponse>(`/stocks/${encodeURIComponent(code)}/levels${suffix}`);
  },
};
