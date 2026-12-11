/**
 * Factor API — the factor platform (technical plan §6.2 / §10.1).
 *
 *   GET    /factors                 → { factors, groups, revision }
 *   GET    /factors/:id             → { factor, dependency_chain }
 *   POST   /factors/validate        → compile-time check (no execution)
 *   POST   /factors/trial           → sync quick trial (20..120 trading days)
 *   POST   /factors/report          → async single-factor inspection
 *   POST   /factors/batch-report    → async batch inspection (FDR in-batch)
 *   GET    /factors/tasks/:task_id  → task status (same shape as backtest)
 *   GET    /factors/:id/reports     → historical inspection reports
 *   POST   /factors                 → create a user factor (draft)
 *   PATCH  /factors/:id             → update (formula change → version + 1)
 *   POST   /factors/:id/status      → status transition
 *   POST   /factors/:id/archive     → archive
 *   POST   /factors/:id/unarchive   → unarchive
 *   DELETE /factors/:id             → delete
 *
 * Every request goes through `api/client.ts` — token injection and the
 * 401 logout broadcast happen there, never here.
 */

import { api } from './client';

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

/** The asset classes a factor can be applied to. */
export type FactorAssetType = 'stock' | 'etf' | 'index';

/** The lifecycle state of a user factor. */
export type FactorStatus = 'draft' | 'active' | 'watch' | 'retired';

/** `builtin` — from the registry; `custom` — owned by the current user. */
export type FactorSource = 'builtin' | 'custom';

/** The formula wire form (a tagged union on `kind`). */
export type FactorFormula =
  | { kind: 'builtin'; key: string; params: Record<string, number> }
  | { kind: 'polars'; text: string }
  | { kind: 'composite'; components: Array<{ factor_id: string; weight: number }> };

/** One row of the factor catalog. */
export interface FactorEntry {
  id: string;
  label: string;
  group: string;
  group_label: string;
  kind: string;
  version: number;
  direction: string;
  unit: string;
  warmup_bars: number;
  /** `none` / `announce` — the point-in-time policy. */
  pit: string;
  status: FactorStatus;
  source: FactorSource;
  /** The formula object — `{kind, ...}`. */
  formula: FactorFormula;
  dependencies: string[];
  asset_types: FactorAssetType[];
  /** Whether the factor is archived — only user factors can be. */
  archived: boolean;
}

/** A display group and its factor count. */
export interface FactorGroup {
  key: string;
  label: string;
  count: number;
}

/** The catalog response. */
export interface FactorCatalog {
  factors: FactorEntry[];
  groups: FactorGroup[];
  /** The dataset revision the factor values were computed against. */
  revision: number;
}

/** The filters the catalog endpoint accepts. */
export interface FactorListQuery {
  asset_type?: string;
  group?: string;
  status?: string;
  q?: string;
  /** Include the archived factors too — the library toggles them. */
  include_archived?: boolean;
}

/** One factor's full spec + its dependency chain. */
export interface FactorDetail {
  factor: FactorEntry & { dtype: string; tags: string[] };
  dependency_chain: string[];
}

// ---------------------------------------------------------------------------
// Expression validation
// ---------------------------------------------------------------------------

/** A structured compile error (the 16 E codes, `E001`…`E016`). */
export interface FactorExprError {
  code: string;
  message: string;
  /** Character offset into the formula — `null` when not positional. */
  position: number | null;
  /** The length of the offending token — `null` when not positional. */
  len: number | null;
}

/** The result of `POST /factors/validate` (compile time only). */
export interface FactorValidation {
  ok: boolean;
  deps: string[];
  warmup_bars: number;
  errors: FactorExprError[];
}

// ---------------------------------------------------------------------------
// Inspection
// ---------------------------------------------------------------------------

/** The rebalance frequency of an inspection. */
export type FactorRebalance = 'daily' | 'weekly' | 'monthly';

/** The weighting inside a factor group. */
export type FactorWeighting = 'equal' | 'factor';

/** The verdict of an inspection. */
export type FactorVerdict = 'effective' | 'weak' | 'ineffective';

/** One day of the IC series. */
export interface FactorIcPoint {
  date: string;
  ic: number;
}

/** The cross-sectional rank IC summary. */
export interface FactorIcStats {
  mean: number | null;
  std: number | null;
  ir: number | null;
  win_rate: number | null;
  n_days: number;
  /** `n_days + dropped_days` = every trading day inside the window. */
  dropped_days: number;
  series: FactorIcPoint[];
}

/** One factor group's return series. */
export interface FactorGroupSeries {
  group: number;
  returns: number[];
  nav: number[];
}

/** The long-short spread — a **theoretical** portfolio. */
export interface FactorLongShort {
  returns: number[];
  nav: number[];
  /** Always `theoretical_factor_spread`. */
  portfolio_type: string;
  /** Always `false` — A-shares can't be shorted on the retail side. */
  executable_short: boolean;
  total_return: number;
  annual_return: number;
  max_drawdown: number;
  sharpe: number;
  win_rate: number;
}

/** The significance block. */
export interface FactorSignificance {
  /** Newey-West HAC t — the lag is frozen at 1. */
  t_nw: number | null;
  t_naive: number | null;
  p_value: number | null;
  /** The in-batch BH-FDR q value — `null` for a single-factor run. */
  q_value: number | null;
  /** Always 1. */
  nw_lag: number;
}

/** The cost snapshot (written into the report for reproducibility). */
export interface FactorCost {
  commission: number;
  stamp_tax: number;
  slippage: number;
  round_trip: number;
}

/** The full inspection report — stored in `factor_reports.payload`. */
export interface FactorReport {
  factor_id: string;
  factor_version: number;
  asset_type: string;
  start: string;
  end: string;
  horizon: number;
  rebalance: FactorRebalance;
  n_groups: number;
  weighting: FactorWeighting;
  ic: FactorIcStats;
  groups: FactorGroupSeries[];
  long_short: FactorLongShort | null;
  turnover: number | null;
  significance: FactorSignificance;
  verdict: FactorVerdict;
  cost: FactorCost;
  /** The caveats that must be rendered verbatim. */
  limitations: string[];
  /** Always `null` — neutralisation is not implemented yet. */
  ic_neutralized: number | null;
}

/** The body of `POST /factors/report`. */
export interface FactorReportRequest {
  factor_id: string;
  start?: string;
  end?: string;
  horizon?: number;
  rebalance?: FactorRebalance;
  n_groups?: number;
  weighting?: FactorWeighting;
  asset_type?: string;
  symbols?: string[];
}

/** The body of `POST /factors/batch-report`. */
export interface FactorBatchReportRequest {
  factor_ids: string[];
  symbols?: string[];
  days?: number;
  horizon?: number;
  rebalance?: FactorRebalance;
  n_groups?: number;
  weighting?: FactorWeighting;
  asset_type?: string;
}

/** The synchronous trial result (`POST /factors/trial`). */
export interface FactorTrialResult {
  rank_ic: {
    mean: number | null;
    ir: number | null;
    win_rate: number | null;
    n_days: number;
  };
  t_nw: number | null;
  t_naive: number | null;
  p_value: number | null;
  q_value: number | null;
  nw_lag: number;
  verdict: FactorVerdict;
  fingerprint: string;
  report_id: string;
  limitations: string[];
}

/** One report inside a task result. */
export interface FactorReportEntry {
  report_id: string;
  factor_id: string;
  fingerprint: string;
  payload: FactorReport;
}

/** The result payload of a report task. */
export interface FactorReportTaskResult {
  reports: FactorReportEntry[];
  /** `factor_id` → the in-batch q value. */
  q_values: Record<string, number | null>;
}

/** A historical report row (`GET /factors/:id/reports`). */
export interface FactorReportRow {
  report_id: string;
  factor_id: string;
  factor_version: number;
  asset_type: string;
  start_date: string;
  end_date: string;
  horizon: number;
  rebalance: FactorRebalance;
  n_groups: number;
  weighting: FactorWeighting;
  fingerprint: string;
  limitations: string[];
  payload: FactorReport;
  created_at: string;
}

// ---------------------------------------------------------------------------
// User-factor CRUD
// ---------------------------------------------------------------------------

/** The create/update body — mirrors the backend's `FactorDefInput`. */
export interface FactorDefInput {
  /** Must start with `uf_` (custom) or `cf_` (composite). */
  factor_id: string;
  label: string;
  group_key: string;
  kind?: 'custom' | 'composite';
  formula_text?: string;
  lang?: string;
  direction?: string;
  unit?: string;
  asset_types?: string[];
  tags?: string[];
}

/** A user factor definition as the server returns it. */
export interface FactorDef {
  factor_id: string;
  version: number;
  label: string;
  group_key: string;
  kind: string;
  formula_text: string;
  lang: string;
  direction: string;
  unit: string;
  status: FactorStatus;
  asset_types: string[];
  dependencies: string[];
  warmup_bars: number;
  pit: string;
  components: unknown;
  tags: string[];
  archived_at: string | null;
}

// ---------------------------------------------------------------------------
// Task status
// ---------------------------------------------------------------------------

/** The task lifecycle — identical to the backtest task states. */
export type FactorTaskStatus =
  | 'queued'
  | 'running'
  | 'success'
  | 'failed'
  | 'cancelled';

/** A factor inspection task row. */
export interface FactorTask {
  task_id: string;
  kind: string;
  status: FactorTaskStatus;
  progress: number;
  request: unknown;
  result: FactorReportTaskResult | null;
  error_code: string | null;
  error: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
}

/** A terminal task state — the poller stops here. */
export const FACTOR_TASK_TERMINAL: FactorTaskStatus[] = [
  'success',
  'failed',
  'cancelled',
];

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

export const factorsApi = {
  /** The catalog — built-ins merged with the current user's factors. */
  list: (query?: FactorListQuery) =>
    api.get<FactorCatalog>('/factors', { query: toQuery(query) }),

  /** One factor's spec + dependency chain. */
  detail: (id: string) =>
    api.get<FactorDetail>(`/factors/${encodeURIComponent(id)}`),

  /** Compile-time validation — never executes the expression. */
  validate: (formula: string, lang = 'polars') =>
    api.post<FactorValidation>('/factors/validate', { formula, lang }),

  /** A quick synchronous trial over the last `days` trading days. */
  trial: (body: { factor_id: string; days?: number; asset_type?: string }) =>
    api.post<FactorTrialResult>('/factors/trial', body),

  /** Queue a single-factor inspection. */
  report: (body: FactorReportRequest) =>
    api.post<{ task_id: string; status: string }>('/factors/report', body),

  /** Queue a batch inspection — the q values are computed in-batch. */
  batchReport: (body: FactorBatchReportRequest) =>
    api.post<{ task_id: string; status: string }>('/factors/batch-report', body),

  /** Poll one inspection task. */
  task: (taskId: string) =>
    api.get<FactorTask>(`/factors/tasks/${encodeURIComponent(taskId)}`),

  /** The historical reports of one factor. */
  reports: (id: string) =>
    api.get<{ items: FactorReportRow[] }>(`/factors/${encodeURIComponent(id)}/reports`),

  /** Create a user factor (lands in `draft`). */
  create: (body: FactorDefInput) =>
    api.post<FactorDef>('/factors', body),

  /** Update a user factor — a formula change bumps the version. */
  update: (id: string, body: Partial<FactorDefInput>) =>
    api.patch<FactorDef>(`/factors/${encodeURIComponent(id)}`, body),

  /** Move a factor through its lifecycle. */
  setStatus: (id: string, status: FactorStatus) =>
    api.post<FactorDef>(`/factors/${encodeURIComponent(id)}/status`, { status }),

  /** Archive a factor (it disappears from the default listing). */
  archive: (id: string) =>
    api.post<FactorDef>(`/factors/${encodeURIComponent(id)}/archive`, {}),

  /** Un-archive a factor. */
  unarchive: (id: string) =>
    api.post<FactorDef>(`/factors/${encodeURIComponent(id)}/unarchive`, {}),

  /** Delete a factor — `force` skips the reference check. */
  remove: (id: string, force = false) =>
    api.delete<void>(`/factors/${encodeURIComponent(id)}`, {
      query: { force: force ? 'true' : 'false' },
    }),
};

/** Drop the empty filters — `client.ts` skips blank values anyway, but
 *  an explicit `undefined` would still stringify as the key `undefined`. */
function toQuery(query?: FactorListQuery): Record<string, string> {
  const out: Record<string, string> = {};
  if (!query) return out;
  for (const [key, value] of Object.entries(query)) {
    if (value == null || value === '') continue;
    // The booleans ride as "true"/"false" — the client drops empty values.
    out[key] = typeof value === 'boolean' ? String(value) : value;
  }
  return out;
}

/** The verdict badge — effective / marginal / ineffective. */
export const VERDICT_LABEL: Record<FactorVerdict, string> = {
  effective: '有效',
  weak: '边缘',
  ineffective: '不显著',
};

/** Whether a verdict counts as "the factor works" (§11.3). */
export function isEffective(
  tNw: number | null | undefined,
  q: number | null | undefined,
): boolean {
  return tNw != null && Math.abs(tNw) >= 2 && q != null && q <= 0.1;
}
