/**
 * Signal API — the signal library (方案 §7.1 / §10.3).
 *
 *   GET    /signals?include_archived= → { signals }
 *   GET    /signals/options           → the writable fields + operators + groups
 *   POST   /signals/validate          → compile an expression (writes nothing)
 *   POST   /signals                   → create a signal
 *   PATCH  /signals/:id               → update a signal
 *   DELETE /signals/:id               → delete a signal
 *   POST   /signals/:id/archive       → archive a signal
 *   POST   /signals/:id/unarchive     → unarchive a signal
 *
 * ★ The options endpoint is the **single source of truth** for the editor
 *   and for the AI prompt: the fields a signal may reference, the operators
 *   it may use and how they are grouped. A second list would drift, and a
 *   drifted list produces code the gate refuses (方案 §10.3).
 */

import { api } from './client';

/** What a signal is used for. */
export type SignalKind = 'entry' | 'exit' | 'both';

/** One signal in the library. */
export interface SignalEntry {
  id: string;
  name: string;
  kind: SignalKind;
  enabled: boolean;
  /** The Polars expression text (方案 §6.4). */
  expression: string;
  /** 'builtin' / 'custom'. */
  source: 'builtin' | 'custom';
  archived: boolean;
}

/** One field a signal expression may reference. */
export interface SignalField {
  id: string;
  label: string;
  group: string;
  /** A derived factor rather than a raw column. */
  derived: boolean;
}

/** One group of fields. */
export interface SignalGroup {
  key: string;
  label: string;
  count: number;
}

/** One comparison / logic operator. */
export interface SignalOperator {
  symbol: string;
  label: string;
}

/** One function of the expression kernel. */
export interface SignalFunction {
  name: string;
  label: string;
}

/** The options the editor and the AI prompt share. */
export interface SignalOptions {
  fields: SignalField[];
  groups: SignalGroup[];
  operators: SignalOperator[];
  functions: SignalFunction[];
  kinds: Array<{ value: SignalKind; label: string }>;
}

/** One compile error of an expression. */
export interface SignalExpressionError {
  /** The expression kernel's own codes — E001 … E016. */
  code: string;
  message: string;
  /** The byte offset of the offending token. */
  position: number;
  /** The length of the offending token. */
  len: number;
}

/** The result of the compile-only check. */
export interface SignalValidateResult {
  ok: boolean;
  errors: SignalExpressionError[];
}

/** The body of the write endpoints. */
export interface SignalInput {
  /** Required when creating; the path wins when updating. */
  id?: string;
  name: string;
  kind?: SignalKind;
  enabled?: boolean;
  expression: string;
}

/** The library listing. */
export interface SignalListResponse {
  signals: SignalEntry[];
}

export const signalApi = {
  list: (includeArchived = false) =>
    api.get<SignalListResponse>('/signals', {
      query: { include_archived: includeArchived },
    }),

  options: () => api.get<SignalOptions>('/signals/options'),

  validate: (expression: string) =>
    api.post<SignalValidateResult>('/signals/validate', { expression }),

  create: (body: SignalInput) => api.post<{ signal: SignalEntry }>('/signals', body),

  update: (id: string, body: SignalInput) =>
    api.patch<{ signal: SignalEntry }>('/signals/' + encodeURIComponent(id), body),

  remove: (id: string) =>
    api.delete<{ ok: boolean }>('/signals/' + encodeURIComponent(id)),

  archive: (id: string) =>
    api.post<{ signal: SignalEntry }>(
      '/signals/' + encodeURIComponent(id) + '/archive',
      {},
    ),

  unarchive: (id: string) =>
    api.post<{ signal: SignalEntry }>(
      '/signals/' + encodeURIComponent(id) + '/unarchive',
      {},
    ),
};
