/**
 * Strategies API — typed wrappers (Issue #23 frontend, SPEC §4.7).
 *
 *   GET    /strategies?owner=me|public&tag=&type=&page= → { items, page, page_size, total }
 *   GET    /strategies/:id                                 → StrategyDetail
 *   POST   /strategies { name, type, ... }                 → Strategy
 *   PUT    /strategies/:id { ... }                         → Strategy
 *   DELETE /strategies/:id                                 → 204
 *   POST   /strategies/:id/star   /                       → { star_count }
 *   POST   /strategies/:id/unstar /                       → { star_count }
 *   POST   /strategies/:id/run?date= { params }           → StrategyRunResult
 *
 * Backend dependency (Issue #14) is not yet implemented. The page
 * renders a graceful warning on 404 — same pattern as Issue #22's AI
 * page. The contract here is locked to SPEC §4.7 so the FE wires up
 * the moment Issue #14 ships.
 */

import { api } from './client';

/** Per SPEC §5.5 + Issue #23. */
export type StrategyType = 'visual' | 'python' | 'indicator' | 'pattern' | 'custom';

/** Author label — `系统` for built-ins, user email otherwise. */
export type Author = string;

/** Dynamic parameter spec (Issue #23 §AC12). */
export interface ParamSchema {
  type: 'int' | 'float' | 'select';
  default: number | string;
  min?: number;
  max?: number;
  options?: Array<{ label: string; value: string | number }>;
  description?: string;
}

export type Params = Record<string, number | string>;

/** Condition-tree node used by the visual editor (SPEC §7.3). */
export interface ConditionNode {
  op?: 'AND' | 'OR';
  field?: string;
  comparator?: '>' | '>=' | '<' | '<=' | '==' | '!=' | 'crosses_above' | 'crosses_below';
  value?: number | string;
  children?: ConditionNode[];
}

export type StrategyDefinition = ConditionNode | object;

export interface Strategy {
  id: string;
  name: string;
  description: string;
  type: StrategyType;
  definition: StrategyDefinition;
  params_schema: Record<string, ParamSchema>;
  version: string;
  tags: string[];
  is_public: boolean;
  star_count: number;
  author: Author;
  /** ISO timestamp — used by the pool page for sort + "上次运行". */
  updated_at: string;
}

export interface StrategyDetail extends Strategy {
  /** True iff the caller owns this strategy (controls edit/delete). */
  is_owner: boolean;
  /** True iff this is a built-in (SPEC §4.7 — built-ins are read-only
   *  except for `star` and `copy`). */
  is_builtin: boolean;
}

export interface StrategyRunResult {
  date: string;
  matched_count: number;
  matched_codes: string[];
  details: Array<{
    code: string;
    name: string;
    price: number;
    change_pct: number;
    reasons: string[];
  }>;
}

export const STRATEGY_TYPE_LABELS: Record<StrategyType, string> = {
  visual: '可视化',
  python: 'Python',
  indicator: '技术',
  pattern: '形态',
  custom: '自定义',
};

export const strategyApi = {
  list: (params?: { owner?: 'me' | 'public'; tag?: string; type?: StrategyType; page?: number }) =>
    api.get<{ items: Strategy[]; page: number; page_size: number; total: number }>(
      '/strategies',
      { query: params },
    ),

  detail: (id: string) =>
    api.get<StrategyDetail>(`/strategies/${encodeURIComponent(id)}`),

  create: (body: {
    name: string;
    description?: string;
    type: StrategyType;
    definition: StrategyDefinition;
    params_schema: Record<string, ParamSchema>;
    tags?: string[];
  }) => api.post<Strategy>('/strategies', body),

  update: (
    id: string,
    body: Partial<{
      name: string;
      description: string;
      type: StrategyType;
      definition: StrategyDefinition;
      params_schema: Record<string, ParamSchema>;
      tags: string[];
    }>,
  ) => api.put<Strategy>(`/strategies/${encodeURIComponent(id)}`, body),

  remove: (id: string) => api.delete<void>(`/strategies/${encodeURIComponent(id)}`),

  star: (id: string) =>
    api.post<{ star_count: number }>(`/strategies/${encodeURIComponent(id)}/star`),

  unstar: (id: string) =>
    api.post<{ star_count: number }>(`/strategies/${encodeURIComponent(id)}/unstar`),

  /** Run the strategy against the live market for a given date. */
  run: (id: string, body: { params: Params; date?: string }) =>
    api.post<StrategyRunResult>(`/strategies/${encodeURIComponent(id)}/run`, body),
};

/** Validate a `Params` payload against a `params_schema` (Issue #23 AC §5).
 *  Returns `{ ok: true }` when every field is in-bounds, otherwise the
 *  first failing field. Used by the edit page to surface validation
 *  errors before round-tripping to the API. */
export function validateParams(
  schema: Record<string, ParamSchema>,
  values: Params,
): { ok: true } | { ok: false; field: string; reason: string } {
  for (const [name, spec] of Object.entries(schema)) {
    const v = values[name];
    if (v === undefined || v === null || v === '') {
      return { ok: false, field: name, reason: 'required' };
    }
    if (spec.type === 'int' || spec.type === 'float') {
      const n = typeof v === 'number' ? v : Number(v);
      if (!Number.isFinite(n)) {
        return { ok: false, field: name, reason: 'not a number' };
      }
      if (typeof spec.min === 'number' && n < spec.min) {
        return { ok: false, field: name, reason: `must be ≥ ${spec.min}` };
      }
      if (typeof spec.max === 'number' && n > spec.max) {
        return { ok: false, field: name, reason: `must be ≤ ${spec.max}` };
      }
    }
    if (spec.type === 'select') {
      const allowed = (spec.options ?? []).map((o) => String(o.value));
      if (!allowed.includes(String(v))) {
        return { ok: false, field: name, reason: 'not a valid option' };
      }
    }
  }
  return { ok: true };
}