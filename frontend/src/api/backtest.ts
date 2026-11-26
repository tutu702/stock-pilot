/**
 * Backtest API — typed wrappers (Issue #24 frontend, SPEC §4.8).
 *
 *   POST   /backtest                              → { task_id, status }
 *   GET    /backtest?page=&page_size=             → { items, page, page_size, total }
 *   GET    /backtest/:id                         → BacktestResultEnvelope
 *   GET    /backtest/:id/report                  → BacktestReport
 *   GET    /backtest/:id/export.pdf              → application/pdf blob
 *   DELETE /backtest/:id                         → 204
 *
 * Backend dependency (Issue #16) is not yet implemented. The page
 * renders a graceful warning on 404/501; the same UI lights up
 * with zero FE change when Issue #16 ships.
 */

import { api, API_PREFIX } from './client';

/** Per SPEC §4.8. */
export type RebalanceFrequency = 'daily' | 'weekly' | 'monthly';
export type WeightMethod = 'equal' | 'signal';
export type BacktestStatus = 'queued' | 'running' | 'success' | 'failed' | 'cancelled';

export interface BacktestCost {
  commission: string;
  stamp_tax: string;
  slippage: string;
}

export interface BacktestRequest {
  strategy_id: string;
  params: Record<string, number | string>;
  start_date: string;
  end_date: string;
  initial_cash: string;
  benchmark: string;
  cost: BacktestCost;
  rebalance: RebalanceFrequency;
  weight_method: WeightMethod;
  max_position_pct: string;
  stop_loss_pct: string;
  take_profit_pct: string;
  max_holdings: number;
}

export interface BacktestTask {
  id: string;
  status: BacktestStatus;
  progress: number;
  created_at: string;
  finished_at?: string | null;
  strategy_id: string;
  params: Record<string, number | string>;
  start_date: string;
  end_date: string;
}

export interface BacktestMetrics {
  total_return: string;
  annualized: string;
  max_drawdown: string;
  sharpe: string;
  win_rate: string;
  trade_count: number;
  avg_holding_days: number;
  benchmark_total_return: string;
  alpha: string;
}

export interface EquityPoint {
  ts: string;
  equity: string;
  benchmark: string;
}

export interface TradeRow {
  ts: string;
  code: string;
  name?: string;
  side: 'buy' | 'sell';
  price: string;
  qty: number;
  pnl: string;
  commission: string;
}

export interface BacktestReport {
  metrics: BacktestMetrics;
  equity_curve: EquityPoint[];
  holdings_summary: {
    by_industry: Record<string, string>;
    by_holding_days: Record<string, number>;
  };
  trades: TradeRow[];
  heatmap: Record<string, Record<string, string>>;
}

export interface BacktestResultEnvelope {
  task: BacktestTask;
  report: BacktestReport | null;
}

export interface BacktestListResponse {
  items: BacktestTask[];
  page: number;
  page_size: number;
  total: number;
}

/**
 * The parameter schema of a legacy (database-backed) strategy.
 *
 * The backtest engine still reads its condition trees from the legacy
 * `strategy` table — the file-based strategy engine is wired into the
 * backtest in a later stage.
 */
export interface BacktestParamSchema {
  type: 'int' | 'float' | 'select';
  default: number | string;
  min?: number;
  max?: number;
  options?: Array<{ label: string; value: string | number }>;
  description?: string;
}

/** A strategy the backtest form can pick from. */
export interface BacktestStrategy {
  id: string;
  name: string;
  type: string;
  params_schema: Record<string, BacktestParamSchema>;
  /**
   * `legacy` — the backtest engine understands the strategy.
   * `engine` — the strategy comes from the file-based engine; the
   * backtest cannot run it yet.
   */
  format: string;
}

export const backtestApi = {
  /** The strategies the backtest form offers. */
  strategies: () =>
    api.get<{ items: BacktestStrategy[] }>('/backtest/strategies'),

  create: (body: BacktestRequest) =>
    api.post<{ task_id: string; status: BacktestStatus }>('/backtest', body),

  status: (id: string) =>
    api.get<BacktestResultEnvelope>(`/backtest/${encodeURIComponent(id)}`),

  report: (id: string) =>
    api.get<BacktestReport>(`/backtest/${encodeURIComponent(id)}/report`),

  list: (params?: { page?: number; page_size?: number }) =>
    api.get<BacktestListResponse>('/backtest', { query: params }),

  remove: (id: string) =>
    api.delete<void>(`/backtest/${encodeURIComponent(id)}`),
};

/** Stream the PDF export for download. Returns the object URL so the
 *  caller can revoke it after the browser has saved the file. */
export async function exportBacktestPdf(id: string): Promise<string> {
  const headers: Record<string, string> = { Accept: 'application/pdf' };
  // We need the bearer token — `api.get` would JSON-decode the body,
  // so we hand-roll a fetch here the same way the watchlist CSV
  // export does in `frontend/src/api/watchlist.ts`.
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { useSessionStore } = await import('../auth/store');
  const token = useSessionStore.getState().accessToken;
  if (token) headers.Authorization = `Bearer ${token}`;
  const resp = await fetch(`${API_PREFIX}/backtest/${encodeURIComponent(id)}/export.pdf`, {
    headers,
  });
  if (!resp.ok) {
    throw new Error(`pdf export failed: HTTP ${resp.status}`);
  }
  const blob = await resp.blob();
  return URL.createObjectURL(blob);
}

// ---------------------------------------------------------------------------
// Client-side validation (mirrors SPEC §4.8 server rules). Surface
// errors BEFORE the request so users get a fast feedback loop.
// ---------------------------------------------------------------------------

export interface ValidationOk {
  ok: true;
}

export interface ValidationErr {
  ok: false;
  field: string;
  reason: string;
}

export type ValidationResult = ValidationOk | ValidationErr;

const MAX_SPAN_YEARS = 5;
const MIN_INITIAL_CASH = 10_000;
const MAX_COMMISSION = 0.01;
const MIN_COMMISSION = 0;
const MAX_MAX_HOLDINGS = 100;
const MIN_MAX_HOLDINGS = 1;

export function validateBacktest(body: BacktestRequest): ValidationResult {
  if (!body.strategy_id) {
    return { ok: false, field: 'strategy_id', reason: 'required' };
  }
  if (!body.start_date || !body.end_date) {
    return { ok: false, field: 'start_date', reason: 'required' };
  }
  const start = Date.parse(body.start_date);
  const end = Date.parse(body.end_date);
  if (Number.isNaN(start) || Number.isNaN(end)) {
    return { ok: false, field: 'start_date', reason: 'invalid date' };
  }
  if (start >= end) {
    return { ok: false, field: 'end_date', reason: 'must be after start_date' };
  }
  const spanYears = (end - start) / (365.25 * 24 * 60 * 60 * 1000);
  if (spanYears > MAX_SPAN_YEARS) {
    return {
      ok: false,
      field: 'end_date',
      reason: `span must be ≤ ${MAX_SPAN_YEARS} years`,
    };
  }
  const cash = Number(body.initial_cash);
  if (!Number.isFinite(cash) || cash < MIN_INITIAL_CASH) {
    return {
      ok: false,
      field: 'initial_cash',
      reason: `must be ≥ ${MIN_INITIAL_CASH}`,
    };
  }
  const commission = Number(body.cost.commission);
  if (!Number.isFinite(commission) || commission < MIN_COMMISSION || commission > MAX_COMMISSION) {
    return {
      ok: false,
      field: 'cost.commission',
      reason: `must be in [${MIN_COMMISSION}, ${MAX_COMMISSION}]`,
    };
  }
  const maxPos = Number(body.max_position_pct);
  if (!Number.isFinite(maxPos) || maxPos <= 0 || maxPos > 1) {
    return {
      ok: false,
      field: 'max_position_pct',
      reason: 'must be in (0, 1]',
    };
  }
  const maxHoldings = body.max_holdings;
  if (
    !Number.isFinite(maxHoldings) ||
    maxHoldings < MIN_MAX_HOLDINGS ||
    maxHoldings > MAX_MAX_HOLDINGS
  ) {
    return {
      ok: false,
      field: 'max_holdings',
      reason: `must be in [${MIN_MAX_HOLDINGS}, ${MAX_MAX_HOLDINGS}]`,
    };
  }
  if (!['daily', 'weekly', 'monthly'].includes(body.rebalance)) {
    return { ok: false, field: 'rebalance', reason: 'invalid value' };
  }
  if (!['equal', 'signal'].includes(body.weight_method)) {
    return { ok: false, field: 'weight_method', reason: 'invalid value' };
  }
  if (!body.benchmark) {
    return { ok: false, field: 'benchmark', reason: 'required' };
  }
  return { ok: true };
}

/** SPEC §4.8 defaults — exported so the page initialises a fresh
 *  config with one click. */
export const BACKTEST_DEFAULTS: Omit<BacktestRequest, 'strategy_id' | 'params'> = {
  start_date: '2021-01-01',
  end_date: new Date().toISOString().slice(0, 10),
  initial_cash: '100000.00',
  benchmark: 'SH000300',
  cost: { commission: '0.00025', stamp_tax: '0.001', slippage: '0.001' },
  rebalance: 'weekly',
  weight_method: 'equal',
  max_position_pct: '0.10',
  stop_loss_pct: '0.08',
  take_profit_pct: '0.30',
  max_holdings: 20,
};