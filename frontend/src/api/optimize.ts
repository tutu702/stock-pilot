/**
 * 参数优化与滚动样本外 —— 方案 §8.10（M7）。
 *
 *   POST /backtest/optimize                 → { task_id, status, preview }
 *   POST /backtest/walk-forward             → { task_id, status, preview }
 *   GET  /backtest/optimize/:id             → OptimizationEnvelope
 *   GET  /backtest/walk-forward/:id         → OptimizationEnvelope
 *   GET  /backtest/optimize/:id/export.csv  → text/csv blob
 *
 * ★ **结果只存内存 5 分钟**（方案 §8.10）—— 过期就没了，导出 CSV 才是
 *   存档。前端据此提示「结果已过期，请重新运行或导出 CSV」。
 * ★ **结果不落 backtest_reports** —— 一次网格搜索几百行「结果」，那是
 *   试算，不是回测。
 */

import { api, API_PREFIX } from './client';
import type { BacktestRequest, BacktestStatus } from './backtest';

/** The objective whitelist (方案 §8.10) —— 后端是权威，前端只做展示。 */
export const OPTIMIZE_OBJECTIVES: Array<{
  value: string;
  label: string;
  hint: string;
}> = [
  { value: 'sharpe', label: '夏普比率', hint: '年化收益 / 日收益波动' },
  { value: 'sortino', label: '索提诺比率', hint: '年化收益 / 下行波动' },
  { value: 'calmar', label: '卡玛比率', hint: '年化收益 / 最大回撤' },
  { value: 'annual_return', label: '年化收益', hint: '按 252 个交易日年化' },
  { value: 'total_return', label: '总收益', hint: '末值 / 首值 − 1' },
  {
    value: 'excess_return',
    label: '超额收益',
    hint: '没有基准数据时 = 总收益（限制项会写明）',
  },
  { value: 'mc_dd_p95', label: '蒙特卡洛回撤 p95', hint: '自助法，种子写死可复现' },
];

/**
 * The objectives the backend **refuses** (方案 §8.10).
 *
 * ★ 退化目标（赢率 / 交易次数 / 持仓天数）可以拿来看，但**不能**当主
 *   目标 —— 赢率可以靠「只赚一点点、亏一大截」刷高。
 * ★ long_short_ratio 在白名单里，但本引擎是**纯多头**，算不出来。
 */
export const DEGENERATE_OBJECTIVES = ['win_rate', 'avg_holding_days', 'n_trades'];
export const UNSUPPORTED_OBJECTIVES = ['long_short_ratio'];

/** One validation window (方案 §8.10) —— 运行前的预览。 */
export interface OptimizeWindow {
  index: number;
  start: string;
  end: string;
}

/** The preview returned when the task is created. */
export interface OptimizePreview {
  objective: string;
  k_folds: number;
  windows: OptimizeWindow[];
  grid_size: number;
  total_runs: number;
}

/** One scored parameter combination. */
export interface OptimizeCombination {
  params: Record<string, unknown>;
  signature: string;
  robust_score: number;
  median: number;
  worst: number;
  total_trades: number;
  insufficient_trades: boolean;
  window_values: number[];
  window_returns: number[];
}

/** The result of a parameter optimization. */
export interface OptimizeResult {
  task_id: string;
  objective: string;
  k_folds: number;
  windows: OptimizeWindow[];
  champion: OptimizeCombination | null;
  combinations: OptimizeCombination[];
  plateau: string;
  convergence: string;
  degradation: number;
  total_runs: number;
  insufficient_trades: number;
  limitations: string[];
  expires_at: string;
}

/** One walk-forward fold. */
export interface WalkForwardFold {
  index: number;
  train_start: string;
  train_end: string;
  test_start: string;
  test_end: string;
  best_params: Record<string, unknown>;
  best_signature: string;
  is_score: number;
  oos_score: number;
  oos_return: number;
  oos_trades: number;
  included: boolean;
}

/** The result of a walk-forward run. */
export interface WalkForwardResult {
  task_id: string;
  objective: string;
  folds: WalkForwardFold[];
  compounded_oos_return: number;
  degradation: number;
  parameter_drift: string;
  adopted_params: Record<string, unknown>;
  included_folds: number;
  skipped_folds: number;
  limitations: string[];
  expires_at: string;
}

/**
 * The envelope of an optimization task.
 *
 * ★ 结果是**两种形状**（后端用 untagged 枚举序列化），靠 kind 分流 ——
 *   不靠猜字段。
 */
export interface OptimizationEnvelope {
  task_id: string;
  kind: 'optimize' | 'walk_forward';
  status: BacktestStatus;
  progress: number;
  error?: string | null;
  result?: OptimizeResult | WalkForwardResult | null;
  expires_at?: string | null;
}

/** POST /backtest/optimize —— 回测字段 + 网格 + 目标。 */
export interface OptimizeRequest extends BacktestRequest {
  grid: Record<string, Array<string | number>>;
  objective: string;
  k_folds?: number;
}

/** POST /backtest/walk-forward —— 回测字段 + 网格 + 目标 + 折的尺寸。 */
export interface WalkForwardRequest extends BacktestRequest {
  grid: Record<string, Array<string | number>>;
  objective: string;
  train_days?: number;
  test_days?: number;
  step_days?: number;
}

/** The response of both POST endpoints. */
export interface OptimizeQueuedResponse {
  task_id: string;
  status: BacktestStatus;
  preview: OptimizePreview;
}

/** The kind of an optimization job. */
export type OptimizationKind = 'optimize' | 'walk_forward';

export const optimizeApi = {
  /** 建一个参数优化任务。 */
  optimize: (body: OptimizeRequest) =>
    api.post<OptimizeQueuedResponse>('/backtest/optimize', body),

  /** 建一个滚动样本外任务。 */
  walkForward: (body: WalkForwardRequest) =>
    api.post<OptimizeQueuedResponse>('/backtest/walk-forward', body),

  /** 读一个参数优化任务的状态 + 结果。 */
  result: (id: string) =>
    api.get<OptimizationEnvelope>(`/backtest/optimize/${encodeURIComponent(id)}`),

  /** 读一个滚动样本外任务的状态 + 结果。 */
  walkForwardResult: (id: string) =>
    api.get<OptimizationEnvelope>(`/backtest/walk-forward/${encodeURIComponent(id)}`),

  /** 按 kind 读结果。 */
  envelope: (id: string, kind: OptimizationKind) =>
    kind === 'walk_forward' ? optimizeApi.walkForwardResult(id) : optimizeApi.result(id),
};

/**
 * 导出 CSV —— 结果只存内存 5 分钟，导出才是存档。
 *
 * ★ 与 PDF 导出同款：手写 fetch 带上 Bearer token（api.get 会把正文
 *   当 JSON 解）。
 */
export async function exportOptimizationCsv(
  id: string,
  kind: OptimizationKind,
): Promise<string> {
  const headers: Record<string, string> = { Accept: 'text/csv' };
  // eslint-disable-next-line @typescript-eslint/no-require-imports
  const { useSessionStore } = await import('../auth/store');
  const token = useSessionStore.getState().accessToken;
  if (token) headers.Authorization = `Bearer ${token}`;
  const path =
    kind === 'walk_forward'
      ? `/backtest/walk-forward/${encodeURIComponent(id)}/export.csv`
      : `/backtest/optimize/${encodeURIComponent(id)}/export.csv`;
  const resp = await fetch(`${API_PREFIX}${path}`, { headers });
  if (!resp.ok) {
    throw new Error(`csv export failed: HTTP ${resp.status}`);
  }
  const blob = await resp.blob();
  return URL.createObjectURL(blob);
}

// ---------------------------------------------------------------------------
// The grid parsing —— 「10, 20, 30」→ [10, 20, 30]。
// ---------------------------------------------------------------------------

/**
 * Parse one grid cell —— 逗号分隔的候选值。
 *
 * ★ 数字优先（参数多半是数字）；不是数字就**保持字符串**（枚举型参数
 *   也是合法的网格维度）。
 */
export function parseGridValues(raw: string): Array<string | number> {
  return raw
    .split(/[,，\s]+/)
    .map((piece) => piece.trim())
    .filter((piece) => piece.length > 0)
    .map((piece) => {
      const asNumber = Number(piece);
      return Number.isFinite(asNumber) ? asNumber : piece;
    });
}

/**
 * Build the grid from the raw text inputs.
 *
 * ★ 空格子**跳过**（不是「一个空值候选」）—— 用户没填的维度不该
 *   参与网格。
 */
export function buildGrid(
  raw: Record<string, string>,
): Record<string, Array<string | number>> {
  const grid: Record<string, Array<string | number>> = {};
  for (const [name, value] of Object.entries(raw)) {
    const values = parseGridValues(value);
    if (values.length > 0) grid[name] = values;
  }
  return grid;
}

/** The number of the grid combinations (方案 §8.10 的上限 2000)。 */
export function gridSize(grid: Record<string, Array<string | number>>): number {
  return Object.values(grid).reduce((acc, values) => acc * Math.max(values.length, 1), 1);
}

/**
 * The client-side validation of an optimization request.
 *
 * ★ 与后端的规则**对齐**（后端仍然是权威）：目标白名单、网格非空、
 *   折数 2..6、组合数 ≤ 2000。
 */
export function validateOptimization(
  body: {
    grid: Record<string, Array<string | number>>;
    objective: string;
    k_folds?: number;
    strategy_id?: string | null;
    strategy_ref?: unknown;
    start_date: string;
    end_date: string;
  },
): { ok: true } | { ok: false; reason: string } {
  if (!body.strategy_id && !body.strategy_ref) {
    return { ok: false, reason: '请先选择策略' };
  }
  if (!body.start_date || !body.end_date) {
    return { ok: false, reason: '请填写回测区间' };
  }
  if (DEGENERATE_OBJECTIVES.includes(body.objective)) {
    return {
      ok: false,
      reason: `${body.objective} 是退化目标，不许作主目标（赢率可以靠「只赚一点点、亏一大截」刷高）`,
    };
  }
  if (UNSUPPORTED_OBJECTIVES.includes(body.objective)) {
    return {
      ok: false,
      reason: `${body.objective} 本引擎算不出来（回测是纯多头、不做空）`,
    };
  }
  if (!OPTIMIZE_OBJECTIVES.some((item) => item.value === body.objective)) {
    return { ok: false, reason: `未知的主目标：${body.objective}` };
  }
  const size = gridSize(body.grid);
  if (size <= 1) {
    return { ok: false, reason: '参数网格至少要有一组候选值' };
  }
  if (size > 2000) {
    return { ok: false, reason: `参数网格有 ${size} 组，超过 2000 组上限` };
  }
  if (body.k_folds !== undefined && (body.k_folds < 2 || body.k_folds > 6)) {
    return { ok: false, reason: '验证窗数必须在 2..6 之间' };
  }
  return { ok: true };
}

/** The label of a plateau verdict (方案 §8.10). */
export function plateauLabel(kind: string): { text: string; tone: 'ok' | 'warn' | 'flat' } {
  switch (kind) {
    case 'plateau':
      return { text: '高原（邻域平稳）', tone: 'ok' };
    case 'isolated_peak':
      return { text: '孤立峰（疑似过拟合）', tone: 'warn' };
    default:
      return { text: '无法判定', tone: 'flat' };
  }
}

/** The label of a convergence verdict (方案 §8.10). */
export function convergenceLabel(kind: string): { text: string; tone: 'ok' | 'warn' | 'flat' } {
  switch (kind) {
    case 'unanimous':
      return { text: '各窗冠军一致', tone: 'ok' };
    case 'majority':
      return { text: '多数窗一致', tone: 'warn' };
    case 'scattered':
      return { text: '各窗冠军分散', tone: 'warn' };
    default:
      return { text: '无法判定', tone: 'flat' };
  }
}

/** The label of the parameter drift (方案 §8.10). */
export function driftLabel(kind: string): { text: string; tone: 'ok' | 'warn' } {
  return kind === 'stable'
    ? { text: '参数稳定', tone: 'ok' }
    : { text: '参数漂移', tone: 'warn' };
}
