/**
 * Strategy API — the strategy pool and the selection engine.
 *
 *   GET    /strategies?asset_type=&timeframe=   → { items, load_errors }
 *   POST   /strategies                          → create a strategy
 *   GET    /strategies/:id                      → strategy detail
 *   PUT    /strategies/:id                      → update a strategy
 *   DELETE /strategies/:id                      → delete a strategy
 *   POST   /strategies/:id/star | /unstar       → star a strategy
 *   POST   /strategies/:id/duplicate            → copy a strategy
 *   POST   /strategies/run                      → run one strategy
 *   POST   /strategies/run_all                  → run every applicable strategy
 *   GET    /strategies/cached?date=&ids=        → cached results of one day
 *   GET    /strategies/cached-summary           → the same without the rows
 *   GET    /strategies/cached-result/:id        → cached rows of one strategy
 *   POST   /strategies/config                   → save the user's overrides
 *   PATCH  /strategies/config                   → update part of the overrides
 *   DELETE /strategies/config/:id               → drop the overrides
 *   POST   /strategies/reload                   → rebuild the file registry
 *   POST   /strategies/data/sync                → refresh the local market data
 */

import { api } from './client';
import { ApiError } from './error';

/** The asset classes a strategy can be applied to. */
export type AssetType = 'stock' | 'etf';

/** The bar size a strategy runs on. */
export type Timeframe = '1d' | '1m';

/** How a scoring factor is read. */
export type ScoreDirection = 'high' | 'low';

/** The kind of a strategy — the pool groups by it. */
export type StrategyCategory = 'technical' | 'pattern' | 'custom';

/** A declared strategy parameter. */
export interface ParamSpec {
  id: string;
  label: string;
  type: 'int' | 'float' | 'select' | 'bool';
  default: number | string | boolean | null;
  min?: number;
  max?: number;
  options?: Array<{ label: string; value: string | number }>;
  description?: string;
}

/** The baseline filters every strategy inherits. */
export interface BasicFilter {
  price_min?: number | null;
  price_max?: number | null;
  market_cap_min?: number | null;
  market_cap_max?: number | null;
  float_cap_min?: number | null;
  amount_min?: number | null;
  amount_max?: number | null;
  turnover_pct_min?: number | null;
  turnover_pct_max?: number | null;
  exclude_st?: boolean | null;
  boards?: string[] | null;
}

/** A strategy as the pool lists it. */
export interface PoolStrategy {
  id: string;
  name: string;
  description: string;
  category: StrategyCategory;
  /** The Chinese label of the category. */
  category_label: string;
  tags: string[];
  /** `系统` for the built-ins, the owner's nickname otherwise. */
  author: string;
  /** `builtin` / `custom` / `ai` / `composite`. */
  source: string;
  is_public: boolean;
  /** The caller may edit and delete this strategy. */
  can_edit: boolean;
  star_count: number;
  /** The caller starred this strategy. */
  starred: boolean;
  /** When the caller last ran it. */
  last_run_at: string | null;
  updated_at: string;
  asset_types: string[];
  timeframes: string[];
  research_only: boolean;
  params: ParamSpec[];
  scoring: Record<string, number>;
  scoring_directions: Record<string, ScoreDirection>;
}

/** One child of a composite strategy. */
export interface CompositeChild {
  id: string;
  name: string;
  source: string;
  weight: number;
}

/** A strategy with its effective configuration. */
export interface StrategyDetail extends PoolStrategy {
  /** The declared defaults merged with the user's overrides. */
  params_defaults: Record<string, unknown>;
  basic_filter: BasicFilter;
  stop_loss: number | null;
  max_hold_days: number | null;
  display_limit: number | null;
  entry: unknown;
  exit: unknown;
  /** The strategy document — what the JSON editor shows. */
  document: Record<string, unknown>;
  composite_children: CompositeChild[] | null;
}

/** The carrier's source + its fingerprint. */
export interface StrategyCode {
  id: string;
  code: string;
  code_sha256: string | null;
  execution_backend: string;
  required_features: string[];
}

/** One problem of the static check. */
export interface StrategyCodeError {
  code: string;
  message: string;
  /** The 1-based line — null when the problem is about the file. */
  line: number | null;
}

/** The declarations the static check read out of the source. */
export interface StrategyMeta {
  id: string;
  name: string;
  description?: string;
  asset_types: string[];
  timeframes: string[];
  tags?: string[];
  category?: string;
  research_only?: boolean;
  params: ParamSpec[];
  basic_filter: BasicFilter;
  scoring: Record<string, number>;
  scoring_directions: Record<string, ScoreDirection>;
  stop_loss?: number | null;
  take_profit?: number | null;
  max_hold_days?: number | null;
  lookback_days?: number | null;
  required_features: string[];
  execution_backend: string;
}

/** The result of the static check. */
export interface StrategyValidateResult {
  ok: boolean;
  meta: StrategyMeta | null;
  deps: string[];
  required_features: string[];
  execution_backend: string;
  warmup_bars: number;
  errors: StrategyCodeError[];
  warnings: string[];
}

/** The result of the dry run. */
export interface StrategyDryRunResult {
  ok: boolean;
  elapsed_ms: number;
  matched_rows: number;
  required_features: string[];
  warnings: string[];
  error: { code: string; message: string } | null;
}

/** The result of the save. */
export interface StrategySaveResult {
  slug: string;
  code_path: string;
  code_sha256: string;
  execution_backend: string;
  revision: number | null;
  warnings: string[];
}

/** The contract the editor shows. */
export interface StrategyPolicy {
  policy: {
    allowed_imports: string[];
    forbidden_modules: string[];
    forbidden_calls: string[];
  };
  constants: Array<{ name: string; meaning: string }>;
  columns: string[];
  entry_points: string[];
  prefixed_columns: Record<string, string>;
}

/** One matched instrument. */
export interface StrategyRow {
  code: string;
  name: string;
  price: number | null;
  change_pct: number | null;
  amount: number | null;
  turnover_pct: number | null;
  market_cap: number | null;
  score: number;
  reasons: string[];
  /**
   * The strategy's **own scoring factors' values** for this symbol.
   *
   * The results table shows them as columns (RSI14 / 60D 动量 …) — the
   * very numbers the ranking used, so the table and the order can never
   * disagree. `null` = the factor could not be computed (warm-up).
   */
  factors?: Record<string, number | null>;
  /** 量比 —— `daily_metrics.vol_ratio_5d` (same day as the price). */
  vol_ratio?: number | null;
  /** 连板 —— `daily_metrics.consecutive_limit_ups`. */
  limit_ups?: number | null;
  /** The entry signals that fired for this symbol. */
  signals?: string[];
}

/** The result of one strategy run. */
export interface RunResult {
  strategy_id: string;
  as_of: string;
  rows: StrategyRow[];
  /** Number of matches before the result was truncated. */
  total: number;
  /** Effective weights of the scoring factors. */
  weights: Record<string, number>;
  elapsed_ms: number;
}

/** A file that failed to load. */
export interface LoadError {
  file: string;
  error: string;
}

/** The strategy list response. */
export interface StrategyListResponse {
  items: PoolStrategy[];
  load_errors: LoadError[];
}

/** One strategy inside the cached results. */
export interface CachedEntry {
  total: number;
  elapsed_ms: number;
  rows?: StrategyRow[] | null;
  /** The trading day this entry was computed on. */
  trade_date?: string | null;
}

/** The cached results of the latest trading day. */
export interface CachedResponse {
  as_of: string | null;
  results: Record<string, CachedEntry>;
  updated_at: string | null;
}

/** The cached rows of one strategy. */
export interface CachedResultResponse {
  strategy_id: string;
  as_of: string | null;
  total: number;
  rows: StrategyRow[];
  updated_at: string | null;
}

/** The user's adjustments of a strategy. */
export interface StrategyConfigPayload {
  params?: Record<string, unknown>;
  basic_filter?: BasicFilter;
  scoring?: Record<string, number>;
  scoring_directions?: Record<string, ScoreDirection>;
  scoring_replace?: boolean;
  stop_loss?: number | null;
  max_hold_days?: number | null;
  display_limit?: number | null;
}

/** The body of the pool write endpoints. */
export interface PoolStrategyInput {
  name: string;
  description?: string;
  category?: StrategyCategory;
  tags?: string[];
  is_public?: boolean;
  /** The engine part of the strategy document. */
  document: Record<string, unknown>;
}

/** The body of a run request. */
export interface RunRequest {
  strategy_id: string;
  params?: Record<string, unknown>;
  as_of?: string;
  limit?: number;
  order_by?: string;
  descending?: boolean;
}

/** One gate's verdict — the six gates of §7.6. */
export interface StrategyGateResult {
  gate: number;
  name: string;
  ok: boolean;
  problems: string[];
}

/**
 * What one AI generation attempt produced.
 *
 * ★ The source is **not** on disk yet —— the user confirms it first
 *   (方案 §7.6: AI 生成不自动落盘).
 */
export interface AiGenerateResult {
  /** The generated .py source. */
  code: string;
  /** The strategy id the source declares. */
  slug: string;
  /** How many attempts it took (1 = no self-heal needed). */
  attempts: number;
  /** The gate results of the accepted attempt. */
  gates: StrategyGateResult[];
  /** Non-fatal remarks. */
  warnings: string[];
}

/** The body of a batch run request. */
export interface RunAllRequest {
  asset_type?: string;
  timeframe?: string;
  as_of?: string;
  /**
   * ★ 只跑**这些**策略（方案 §10.3）。
   *
   * 不给 = 全部匹配的；给了 = 只跑列表里的（顺序 = 扫描次序）；
   * 空数组 = **一个都不跑** —— 空集与「没给」是两件事。
   */
  strategy_ids?: string[];
}

/** The outcome of a batch run. */
export interface RunAllResponse {
  as_of: string | null;
  results: Record<string, { total: number; elapsed_ms: number }>;
  errors: Array<{ strategy_id: string; error: string }>;
}

/**
 * The body of the `factor -> strategy` endpoint (方案 §11.3).
 *
 * The direction is required when the factor's own direction is unknown.
 */
export interface FromFactorRequest {
  factor_id: string;
  direction?: 'high' | 'low';
  /** How many names to rank — the strategy's own parameter. */
  top_rank?: number;
}

/**
 * What the `factor -> strategy` endpoint produced.
 *
 * The `mapping` array spells out how the plan's parameters landed in
 * this engine — the frontend shows it verbatim, because the difference
 * matters (there is no score threshold here; the gate is the *rank*).
 */
export interface FromFactorResponse {
  slug: string;
  code_path: string;
  code_sha256: string;
  execution_backend: string;
  factor_id: string;
  label: string;
  direction: string;
  /** The run defaults this strategy is meant to run with. */
  run_defaults: { limit: number; max_holdings: number };
  mapping: string[];
  warnings: string[];
}

/** The response of the star endpoints. */
export interface StarResponse {
  strategy_id: string;
  starred: boolean;
  star_count: number;
}

/** The boards a strategy may trade. */
export const BOARD_OPTIONS: Array<{ value: string; label: string }> = [
  { value: 'main', label: '主板' },
  { value: 'gem', label: '创业板' },
  { value: 'star', label: '科创板' },
  { value: 'bse', label: '北交所' },
];

/** The pool categories. */
export const CATEGORY_OPTIONS: Array<{ value: StrategyCategory; label: string }> = [
  { value: 'technical', label: '技术' },
  { value: 'pattern', label: '形态' },
  { value: 'custom', label: '自定义' },
];

/** The document a new strategy starts from — the engine part only. */
export function emptyDocument(): Record<string, unknown> {
  return {
    asset_types: ['stock'],
    timeframes: ['1d'],
    params: [],
    basic_filter: {},
    entry: {
      kind: 'and',
      children: [{ kind: 'leaf', factor: 'rsi14', op: 'lt', value: 30 }],
    },
    exit: null,
    stop_loss: 0.08,
    max_hold_days: 10,
    lookback_days: 60,
    scoring: { rsi14: 1 },
    scoring_directions: { rsi14: 'low' },
  };
}

export const strategyApi = {
  list: (params?: {
    asset_type?: string;
    timeframe?: string;
    include_research?: boolean;
  }) =>
    api.get<StrategyListResponse>('/strategies', {
      query: params as Record<string, string | number | boolean> | undefined,
    }),

  detail: (id: string) =>
    api.get<StrategyDetail>(`/strategies/${encodeURIComponent(id)}`),

  create: (body: PoolStrategyInput) =>
    api.post<PoolStrategy>('/strategies', body),

  update: (id: string, body: PoolStrategyInput) =>
    api.put<PoolStrategy>(`/strategies/${encodeURIComponent(id)}`, body),

  remove: (id: string) =>
    api.delete<{ deleted: string; warnings: string[] }>(
      `/strategies/${encodeURIComponent(id)}`,
    ),

  star: (id: string) =>
    api.post<StarResponse>(`/strategies/${encodeURIComponent(id)}/star`, {}),

  unstar: (id: string) =>
    api.post<StarResponse>(`/strategies/${encodeURIComponent(id)}/unstar`, {}),

  duplicate: (id: string) =>
    api.post<PoolStrategy>(`/strategies/${encodeURIComponent(id)}/duplicate`, {}),

  /** Generate a `rank by this factor` strategy (方案 §11.3). */
  fromFactor: (body: FromFactorRequest) =>
    api.post<FromFactorResponse>('/strategies/from-factor', body),

  run: (body: RunRequest) => api.post<RunResult>('/strategies/run', body),

  /**
   * AI 生成 .py 源码（方案 §7.6）—— **不自动落盘**。
   *
   * 生成物要走 saveCode 才写进仓库（写-验-撤）。
   */
  aiGenerate: (body: {
    prompt: string;
    slug?: string;
    name?: string;
    asset_types?: string[];
  }) =>
    // ★ A deadline: the model may take a while, but the request must
    //   **settle** — a promise that never resolves leaves the button at
    //   「生成中…」with no error and no way out.
    api.post<AiGenerateResult>('/strategies/ai/generate', body, { timeoutMs: 180_000 }),

  runAll: (body: RunAllRequest) =>
    api.post<RunAllResponse>('/strategies/run_all', body),

  /**
   * The merged cached view — **one day + one scope**.
   *
   * ★ 不给 `date` = 本地缓存里最新的一天；给了 = 就是那一天。
   *   `strategy_ids` 收窄到某些策略 —— 合并视图里混进范围外的策略，
   *   页面上就分不清「这次扫描的结果」与「上次的结果」。
   */
  cached: (params?: { date?: string | null; strategy_ids?: string[] }) =>
    api.get<CachedResponse>('/strategies/cached', {
      query: {
        date: params?.date ?? undefined,
        strategy_ids: params?.strategy_ids?.length
          ? params.strategy_ids.join(',')
          : undefined,
      },
    }),

  cachedSummary: () => api.get<CachedResponse>('/strategies/cached-summary'),

  cachedResult: (id: string) =>
    api.get<CachedResultResponse>(`/strategies/cached-result/${encodeURIComponent(id)}`),

  saveConfig: (body: StrategyConfigPayload & { strategy_id: string }) =>
    api.post<{ strategy_id: string; payload: StrategyConfigPayload }>(
      '/strategies/config',
      body,
    ),

  patchConfig: (body: StrategyConfigPayload & { strategy_id: string }) =>
    api.patch<{ strategy_id: string; payload: StrategyConfigPayload }>(
      '/strategies/config',
      body,
    ),

  resetConfig: (id: string) =>
    api.delete<void>(`/strategies/config/${encodeURIComponent(id)}`),

  reload: () => api.post<{ total: number }>('/strategies/reload', {}),

  // ── The .py carrier (方案 §10.2) ──
  /** The carrier's source. */
  getCode: (id: string) =>
    api.get<StrategyCode>(`/strategies/${encodeURIComponent(id)}/code`),

  /** The contract the editor shows（契约常量表 + 白名单 + 可用字段）。 */
  policy: () => api.get<StrategyPolicy>('/strategies/policy'),

  /** The static check —— 第一道 AST 闸门（Rust 侧）。 */
  validateCode: (body: { code: string; filename?: string }) =>
    api.post<StrategyValidateResult>('/strategies/validate', body),

  /** The write / verify / roll back write（§7.6 的落盘链路）。 */
  saveCode: (body: {
    slug: string;
    code: string;
    source?: string;
    params?: Record<string, number | string>;
  }) => api.post<StrategySaveResult>('/strategies/code/save', body),

  /** The dynamic check —— 干跑一次（§7.6 的第 6 道闸）。 */
  dryRun: (body: { code: string; params?: Record<string, number | string> }) =>
    api.post<StrategyDryRunResult>('/strategies/dry-run', body),

  syncData: () =>
    api.post<{ instruments: number; profiles: number; bars: number }>(
      '/strategies/data/sync',
      {},
    ),

  // ── 策略池的勾选（扫描范围）──

  /**
   * The picked ids — the scan scope, in the pick order.
   *
   * ★ `null` = **从来没存过**（不是「一个都没选」）—— 两者不能混：
   *   前者按「整个池」处理，后者就是「一个都不跑」。
   */
  poolSelection: async (): Promise<string[] | null> => {
    try {
      const res = await api.get<{ key: string; value: string[] | null }>(
        '/settings/preferences/strategy.pool',
      );
      return Array.isArray(res?.value) ? res.value : null;
    } catch (err) {
      // 404 = 这个键还没写过 —— 不是错误。
      if (err instanceof ApiError && err.status === 404) return null;
      throw err;
    }
  },

  /** Persist the scan scope (the pool's picks) for this user. */
  savePoolSelection: (ids: string[]) =>
    api.put<{ key: string; value: string[] }>('/settings/preferences/strategy.pool', {
      value: ids,
    }),
};

/**
 * Validate a parameter payload against the declared parameter specs.
 * Returns the first failing field so the form can point at it.
 */
export function validateParams(
  specs: ParamSpec[],
  values: Record<string, unknown>,
): { ok: true } | { ok: false; field: string; reason: string } {
  for (const spec of specs) {
    const raw = values[spec.id];
    if (raw === undefined || raw === null || raw === '') {
      return { ok: false, field: spec.id, reason: 'required' };
    }
    if (spec.type === 'int' || spec.type === 'float') {
      const n = typeof raw === 'number' ? raw : Number(raw);
      if (!Number.isFinite(n)) {
        return { ok: false, field: spec.id, reason: 'not a number' };
      }
      if (typeof spec.min === 'number' && n < spec.min) {
        return { ok: false, field: spec.id, reason: `must be ≥ ${spec.min}` };
      }
      if (typeof spec.max === 'number' && n > spec.max) {
        return { ok: false, field: spec.id, reason: `must be ≤ ${spec.max}` };
      }
    }
    if (spec.type === 'select') {
      const allowed = (spec.options ?? []).map((o) => String(o.value));
      if (!allowed.includes(String(raw))) {
        return { ok: false, field: spec.id, reason: 'not a valid option' };
      }
    }
  }
  return { ok: true };
}

/** Validate the scoring weights — every weight must be a finite, non-negative number. */
export function validateScoring(
  scoring: Record<string, number>,
): { ok: true } | { ok: false; field: string; reason: string } {
  for (const [factor, weight] of Object.entries(scoring)) {
    if (!Number.isFinite(weight)) {
      return { ok: false, field: factor, reason: 'not a number' };
    }
    if (weight < 0) {
      return { ok: false, field: factor, reason: 'must be ≥ 0' };
    }
  }
  return { ok: true };
}

/**
 * Check that a strategy document is well-formed before it is sent.
 *
 * The backend validates the document as well — this only catches the
 * obvious mistakes (broken JSON, missing sections) in the editor.
 */
export function validateDocument(
  text: string,
): { ok: true; document: Record<string, unknown> } | { ok: false; error: string } {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch (e) {
    return { ok: false, error: `JSON 解析失败：${(e as Error).message}` };
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
    return { ok: false, error: '策略文档必须是一个 JSON 对象' };
  }
  const document = parsed as Record<string, unknown>;
  if (!Array.isArray(document.asset_types) || document.asset_types.length === 0) {
    return { ok: false, error: 'asset_types 必须是非空数组' };
  }
  if (!Array.isArray(document.timeframes) || document.timeframes.length === 0) {
    return { ok: false, error: 'timeframes 必须是非空数组' };
  }
  return { ok: true, document };
}
