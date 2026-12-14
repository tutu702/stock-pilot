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

/**
 * The price basis of the **signal** side（方案 §8.3.2）.
 *
 * ★ 信号（因子 / 掩码）用复权连续价，**撮合与费用一律用原始价**。
 * ★ 默认 qfq（前复权）：除权日的价格跳空是**假的**，不复权的信号会把
 *   那一下当成真的崩盘。
 */
export type PriceBasis = 'qfq' | 'hfq' | 'raw';

/**
 * The kind of a task —— backtest / optimize / walk_forward（方案 §8.10）。
 *
 * ★ 三个 kind **共用** backtest_tasks 队列；前端据此分流：优化任务的
 *   「结果」不是回测报告，而是网格结果（去 /optimize/:id 看）。
 */
export type BacktestTaskKind = 'backtest' | 'optimize' | 'walk_forward';

/** How a run refers to its strategy — `{kind: 'file' | 'db', id}`. */
export interface StrategyRef {
  kind: 'file' | 'db';
  id: string;
}

export interface BacktestCost {
  commission: string;
  stamp_tax: string;
  slippage: string;
}

export interface BacktestRequest {
  /**
   * ★ Bypass the single-flight (方案 §8.6 第 2 条): `true` = this run
   *   computes on its own — no riding along, no reusing a finished result.
   */
  force?: boolean;
  /**
   * The DB strategy id — **optional**: a file strategy has no row in the
   * `strategy` table, so it is referenced by `strategy_ref` instead
   * (方案 §8.9 的「修复 ③」).
   */
  strategy_id?: string | null;
  /** The strategy reference — `{kind: 'file' | 'db', id}`. */
  strategy_ref?: StrategyRef;
  /**
   * The codes the run tests. Empty = the user's watchlist.
   * (The old implementation hard-coded five tickers.)
   */
  universe?: string[];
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
  /**
   * The trailing stop — a fraction of the running high. "0" = off.
   *
   * ★ 走引擎的 trail 单（方案 §8.3.1）：引擎要的是**绝对价差**，比例
   *   由胶水按参考位换算 —— 参考位抬高后还要重算。
   */
  trailing_stop_pct: string;
  /** The maximum holding period in trading days. 0 = off. */
  max_hold_days: number;
  max_holdings: number;
  /**
   * The price basis of the **signal** side（§8.3.2）—— qfq / hfq / raw。
   */
  price_basis: PriceBasis;
  /**
   * The qfq anchor —— 缺省 = 区间末日（§8.2）.
   *
   * ★ 换锚点就是换价：同一批 bars 在不同锚点下的前复权价不同。
   */
  price_anchor_date?: string | null;
}

export interface BacktestTask {
  id: string;
  status: BacktestStatus;
  /** The kind of the task —— backtest / optimize / walk_forward（§8.10）。 */
  kind: BacktestTaskKind;
  progress: number;
  created_at: string;
  finished_at?: string | null;
  /** The DB strategy — `null` for a file strategy. */
  strategy_id: string | null;
  /** The strategy reference — `{kind: 'file' | 'db', id}`. */
  strategy_ref?: StrategyRef | null;
  params: Record<string, number | string>;
  start_date: string;
  end_date: string;
  /**
   * The run fingerprint —— 「这个结果是怎么来的」（方案 §8.2）.
   *
   * ★ It covers the strategy code, the parameters, the dataset
   *   revisions, the window and the engine config — **same
   *   `lock_hash` ⇒ same run**.
   */
  lock_hash?: string | null;
  /** The failure reason of a failed task (backend: BacktestTaskDto.error). */
  error?: string | null;
}

/** One checkpoint of the lookahead audit (方案 §8.7). */
export interface LookaheadCheckpoint {
  date: string;
  /** The truncated rerun left the pre-checkpoint equity untouched. */
  truncated_match: boolean;
  /** The perturbed rerun left the pre-checkpoint equity untouched. */
  perturbed_stable: boolean;
  /** The perturbation actually changed the post-checkpoint equity. */
  perturbed_effective: boolean;
  /** Two identical runs gave identical results. */
  repeat_match: boolean;
  max_rel_diff: number;
  passed: boolean;
}

/** The three-checkpoint lookahead audit (方案 §8.7). */
export interface LookaheadAudit {
  checkpoints: LookaheadCheckpoint[];
  rtol: number;
  passed: boolean;
  skipped: boolean;
  skip_reason?: string | null;
  failures: string[];
  deterministic: boolean;
}

/**
 * The evidence chain (方案 §8.7).
 *
 * ★ `limitations` is a **hard contract** — the frontend renders it as
 *   a permanent notice. Hiding it would make a run look sounder than
 *   it is.
 */
export interface BacktestEvidence {
  engine_version?: string;
  semantics_version?: string;
  lock_hash?: string;
  lookahead_audit?: LookaheadAudit;
  limitations?: string[];
  entries?: number;
  exits?: number;
  dates?: number;
  symbols?: string[];
  no_reference_price_days?: number;
  cross_check?: string;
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
  /**
   * The Monte-Carlo drawdown percentiles (自助法，种子写死 ⇒ 可复现).
   *
   * ★ 历史结果没有这两个字段 → 可选。
   */
  mc_dd_p50?: string;
  mc_dd_p95?: string;
}

/** One instrument's breakdown —— 「分标的」tab。 */
export interface BacktestSymbolSummary {
  code: string;
  trades: number;
  wins: number;
  win_rate: number;
  pnl: number;
  avg_holding_days: number;
}

/** One factor's attribution —— 「因子归因」tab。 */
export interface BacktestAttributionFactor {
  factor: string;
  /** The mean value on the entry day of the winning trades. */
  win_mean: string | null;
  /** The mean value on the entry day of the losing trades. */
  loss_mean: string | null;
  /** `win_mean − loss_mean`. */
  delta: string | null;
  /** How many round trips carried a value for this factor. */
  samples: number;
}

/**
 * The factor attribution —— 盈利单与亏损单的**入场信号日**因子均值对比
 * （方案 §3.8 / §11.3）。
 *
 * ★ `undefined` = **没算**（历史结果没有这列）—— 与「归因结果为空」
 *   是两件事，前端要分开显示。
 */
export interface BacktestAttribution {
  factors: BacktestAttributionFactor[];
  wins: number;
  losses: number;
  /** What could not be attributed —— 逐条显示，别吞掉。 */
  skipped: string[];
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
  /**
   * Why the position was closed —— `Signal` / `StopLoss` /
   * `TakeProfit` / `TrailingStop` / `MaxHold`.
   *
   * ★ 空 = 引擎没给（历史结果没有这个字段）。
   */
  exit_reason?: string;
}

export interface BacktestReport {
  metrics: BacktestMetrics;
  equity_curve: EquityPoint[];
  holdings_summary: {
    by_industry: Record<string, string>;
    by_holding_days: Record<string, number>;
    /** The per-instrument breakdown —— 「分标的」tab。 */
    by_symbol?: BacktestSymbolSummary[];
  };
  trades: TradeRow[];
  heatmap: Record<string, Record<string, string>>;
  /** The factor attribution —— 「因子归因」tab。 */
  attribution?: BacktestAttribution;
  /** The evidence chain — audit, limitations, engine version (§8.7). */
  evidence?: BacktestEvidence;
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
   * How the run refers to this strategy.
   *
   * ★ `file` — the `.py` carrier's id; `db` — the `strategy` table's
   *   uuid. **Both are runnable** (方案 §8.9 的「修复 ③」) — the old
   *   `format: 'legacy' | 'engine'` flag disabled the file strategies.
   */
  ref: StrategyRef;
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

  /**
   * Cancel a queued or running backtest (方案 §8.6 第 1 条).
   *
   * ★ A task that already finished cannot be cancelled — the backend
   *   answers 409 `task.cancelled` (a "cancelled" that
   *   did not stop anything would be a lie).
   */
  cancel: (id: string) =>
    api.post<BacktestTask>(`/backtest/${encodeURIComponent(id)}/cancel`, {}),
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
const MAX_STAMP_TAX = 0.01;
const MIN_STAMP_TAX = 0;
const MAX_SLIPPAGE = 0.05;
const MIN_SLIPPAGE = 0;
const MAX_STOP_LOSS = 0.5;
const MAX_TAKE_PROFIT = 2;
const MAX_TRAILING_STOP = 0.5;
const MAX_HOLD_DAYS = 500;
const MAX_MAX_HOLDINGS = 100;
const MIN_MAX_HOLDINGS = 1;

/**
 * 一个数落在 `[min, max]` 里吗。**纯函数**。
 *
 * ★ 表单上的 `noValidate` 把校验交给了这里 ⇒ **浏览器原来用 min/max
 *   挡的那些字段必须在这里补上**（印花税 / 滑点 / 止损 / 止盈 / 移动止损 /
 *   最长持有），不然「交给应用层」就变成了「没人管」。
 */
function inRange(value: number, min: number, max: number): boolean {
  return Number.isFinite(value) && value >= min && value <= max;
}

export function validateBacktest(body: BacktestRequest): ValidationResult {
  if (!body.strategy_id && !body.strategy_ref) {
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
  if (!inRange(Number(body.cost.stamp_tax), MIN_STAMP_TAX, MAX_STAMP_TAX)) {
    return {
      ok: false,
      field: 'cost.stamp_tax',
      reason: `must be in [${MIN_STAMP_TAX}, ${MAX_STAMP_TAX}]`,
    };
  }
  if (!inRange(Number(body.cost.slippage), MIN_SLIPPAGE, MAX_SLIPPAGE)) {
    return {
      ok: false,
      field: 'cost.slippage',
      reason: `must be in [${MIN_SLIPPAGE}, ${MAX_SLIPPAGE}]`,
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
  if (!inRange(Number(body.stop_loss_pct), 0, MAX_STOP_LOSS)) {
    return {
      ok: false,
      field: 'stop_loss_pct',
      reason: `must be in [0, ${MAX_STOP_LOSS}]`,
    };
  }
  if (!inRange(Number(body.take_profit_pct), 0, MAX_TAKE_PROFIT)) {
    return {
      ok: false,
      field: 'take_profit_pct',
      reason: `must be in [0, ${MAX_TAKE_PROFIT}]`,
    };
  }
  if (!inRange(Number(body.trailing_stop_pct), 0, MAX_TRAILING_STOP)) {
    return {
      ok: false,
      field: 'trailing_stop_pct',
      reason: `must be in [0, ${MAX_TRAILING_STOP}]`,
    };
  }
  // 最长持有 0 = 不设限（§8.3.1）。
  if (!inRange(Number(body.max_hold_days), 0, MAX_HOLD_DAYS)) {
    return {
      ok: false,
      field: 'max_hold_days',
      reason: `must be in [0, ${MAX_HOLD_DAYS}]`,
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
  // price_basis —— 三档写死（§8.3.2）。拼错一个字母**静默**变成别的
  // 口径，比报错坏得多。
  if (!['qfq', 'hfq', 'raw'].includes(body.price_basis)) {
    return { ok: false, field: 'price_basis', reason: 'must be qfq | hfq | raw' };
  }
  return { ok: true };
}

/**
 * 今天 —— **CST**（UTC+8，无夏令时）。
 *
 * ★ 「今天」只有一个口径 —— 服务端的 CST（`models::market::CST`）。
 *   拿浏览器本地时区算的话，跨时区时页头与日期选择器会显示**不同的日期**。
 *   这里按 UTC+8 换算 ⇒ 与服务端同一个口径，不依赖浏览器在哪个时区。
 */
export function cstToday(now: Date = new Date()): string {
  return new Date(now.getTime() + 8 * 60 * 60 * 1000).toISOString().slice(0, 10);
}

/**
 * `YYYY-MM-DD` 往前推（或往后推）若干年。
 *
 * 2/29 在平年不存在 ⇒ 夹到当月最后一天（2/28），不许悄悄滚到 3/1。
 */
export function shiftYears(iso: string, years: number): string {
  const [y, m, d] = iso.split('-').map(Number);
  if (!y || !m || !d) return iso;
  const target = y + years;
  const lastDay = new Date(Date.UTC(target, m, 0)).getUTCDate();
  const day = Math.min(d, lastDay);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${String(target).padStart(4, '0')}-${pad(m)}-${pad(day)}`;
}

/**
 * 默认回测区间 = **今天往前推 1 年**。
 *
 * ★ 起始日期**不能写死**：写死的「2021-01-01」过了 5 年就必然超限 ——
 *   用户打开页面一点「运行回测」就是一句「span must be ≤ 5 years」。
 *   区间随今天滚动 ⇒ 默认值永远落在允许的窗口里。
 *
 * ★ 为什么是 1 年：后端还有一道**区间护栏**
 *   （`BACKTEST_MAX_TRADING_DAYS`，默认 **500 个交易日** ≈ 2 年）——
 *   默认值必须落在**两道闸都过得去**的窗口里。
 */
export const DEFAULT_SPAN_YEARS = 1;

/** SPEC §4.8 defaults — exported so the page initialises a fresh
 *  config with one click. */
export const BACKTEST_DEFAULTS: Omit<BacktestRequest, 'strategy_id' | 'params'> = {
  start_date: shiftYears(cstToday(), -DEFAULT_SPAN_YEARS),
  end_date: cstToday(),
  initial_cash: '100000.00',
  benchmark: 'SH000300',
  cost: { commission: '0.00025', stamp_tax: '0.001', slippage: '0.001' },
  rebalance: 'weekly',
  weight_method: 'equal',
  max_position_pct: '0.10',
  stop_loss_pct: '0.08',
  take_profit_pct: '0.30',
  trailing_stop_pct: '0',
  max_hold_days: 0,
  max_holdings: 20,
  price_basis: 'qfq',
  price_anchor_date: null,
};
