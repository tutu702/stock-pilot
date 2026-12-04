/**
 * Watchlist API typed wrappers.
 *
 *   GET    /api/v1/watchlist                    → WatchlistListResponse
 *   GET    /api/v1/watchlist/enriched           → EnrichedResponse (main view)
 *   POST   /api/v1/watchlist                    { code, group_ids? } → WatchlistItem
 *   POST   /api/v1/watchlist/batch              { codes[], group_ids[]? } → WatchlistListResponse
 *   POST   /api/v1/watchlist/{code}/top         → WatchlistListResponse
 *   PATCH  /api/v1/watchlist/{id}               { note?, starred? } → WatchlistItem
 *   DELETE /api/v1/watchlist/{id}               → WatchlistListResponse
 *   DELETE /api/v1/watchlist                    → WatchlistListResponse (clear all)
 *
 *   GET    /api/v1/watchlist/groups             → WatchlistGroup[]
 *   POST   /api/v1/watchlist/groups             { name, color? } → WatchlistGroup
 *   PUT    /api/v1/watchlist/groups/{id}        { name?, color? } → WatchlistGroup
 *   DELETE /api/v1/watchlist/groups/{id}        → WatchlistListResponse
 *   POST   /api/v1/watchlist/groups/{id}/clear  → WatchlistListResponse
 *   PUT    /api/v1/watchlist/groups/reorder     { ordered_ids[] } → { ok: true }
 *
 *   POST   /api/v1/watchlist/groups/{gid}/members/{sym}    → WatchlistListResponse
 *   DELETE /api/v1/watchlist/groups/{gid}/members/{sym}    → WatchlistListResponse
 *
 *   GET    /api/v1/watchlist/ocr-status         → OcrStatus
 *   POST   /api/v1/watchlist/import-codes       { text } → ImportResult
 *
 * All write endpoints return the full `WatchlistListResponse` so the
 * frontend can immediately overwrite its local cache via `setQueryData`.
 */

import { api } from './client';

// ─── Types ────────────────────────────────────────────────────────────

export interface WatchlistItem {
  id: string;
  code: string;
  symbol: string;
  name: string;
  asset_type: 'stock' | 'etf' | 'index';
  group_ids: string[];
  note: string | null;
  starred: boolean;
  added_at: string;
}

export interface WatchlistGroup {
  id: string;
  user_id: string;
  name: string;
  color: string | null;
  sort: number;
  count: number;
  created_at: string;
  updated_at: string;
}

export interface WatchlistListResponse {
  items: WatchlistItem[];
  groups: WatchlistGroup[];
  total: number;
}

export interface EnrichedRow {
  id: string;
  code: string;
  symbol: string;
  name: string;
  asset_type: 'stock' | 'etf' | 'index';
  group_ids: string[];
  note: string | null;
  starred: boolean;
  added_at: string;
  /**
   * Units: `rt_pct` / `change_pct` / `pct_since_added` are decimal fractions
   * (0.0424 = +4.24%) and must be multiplied by 100 for display, while
   * `turnover_pct` is a percentage number (5.74 = 5.74%).
   */
  rt_price: number | null;
  rt_pct: number | null;
  close: number | null;
  change: number | null;
  change_pct: number | null;
  turnover_pct: number | null;
  volume_ratio: number | null;
  change_speed: number | null;
  consecutive_limit_ups: number;
  limit_up_price: number | null;
  pct_since_added: number | null;
  as_of: string;
  [key: `ext__${string}`]: number | string | null;
}

/**
 * Per-symbol daily-bar metrics, keyed by code.
 *
 * Served by `GET /watchlist/metrics?codes=…` — separate from the
 * enriched endpoint because these need daily K-lines (RSI14, 60-day
 * momentum, volume ratio) rather than the in-memory quote cache.
 */
export interface DailyMetrics {
  rsi_14: number | null;
  momentum_60d: number | null;
  volume_ratio: number | null;
  signals: string[];
}

/**
 * Member count and equal-weight average change of one group tab.
 * Computed over the unfiltered row set, so every tab carries a figure
 * regardless of which group is currently selected.
 */
export interface TabStat {
  count: number;
  sampled: number;
  pct: number | null;
}

export interface EnrichedResponse {
  rows: EnrichedRow[];
  groups: WatchlistGroup[];
  as_of: string;
  elapsed_ms: number;
  /** Keyed by 'all' | 'ungrouped' | group id. */
  tab_stats: Record<string, TabStat>;
  /** 生效的数据源名（`tickflow` / `fuyao` / …）；`degraded` when the prices
   *  are the last known ones — the upstream was unreachable when the
   *  response was built. */
  data_source?: string;
}

export interface ImportCandidate {
  code: string;
  symbol: string | null;
  name: string | null;
  asset_type: 'stock' | 'etf' | 'index' | null;
  matched: boolean;
  already_in_watchlist: boolean;
}

export interface ImportResult {
  provider: string;
  source: string;
  codes: string[];
  candidates: ImportCandidate[];
}

export interface OcrStatus {
  available: string[];
  recommended: string;
}

// ─── Inputs ───────────────────────────────────────────────────────────

export interface AddWatchlistRequest {
  code: string;
  group_ids?: string[];
  note?: string;
}

export interface BatchAddRequest {
  codes: string[];
  group_ids?: string[];
}

export interface PatchWatchlistRequest {
  note?: string | null;
  starred?: boolean;
}

export interface CreateGroupRequest {
  name: string;
  color?: string;
}

export interface PatchGroupRequest {
  name?: string;
  color?: string;
}

// ─── API ──────────────────────────────────────────────────────────────

export const watchlistApi = {
  // ─── List / Read ─────────────────────────────────────────────────
  list: () => api.get<WatchlistListResponse>('/watchlist'),

  enriched: (params: { group?: string; ext_columns?: string[] }) => {
    const search = new URLSearchParams();
    if (params.group) search.set('group', params.group);
    if (params.ext_columns && params.ext_columns.length) {
      search.set('ext_columns', params.ext_columns.join(','));
    }
    const qs = search.toString();
    return api.get<EnrichedResponse>(
      `/watchlist/enriched${qs ? `?${qs}` : ''}`,
    );
  },

  /**
   * Daily-bar metrics (RSI14 / 60D momentum / volume ratio / signals)
   * for the given codes. Codes with no usable price history are absent
   * from the returned map.
   */
  metrics: (codes: string[]) => {
    const search = new URLSearchParams({ codes: codes.join(',') });
    return api.get<Record<string, DailyMetrics>>(`/watchlist/metrics?${search.toString()}`);
  },

  groups: () => api.get<WatchlistGroup[]>('/watchlist/groups'),

  /**
   * Per-group member count and equal-weight average change.
   * Keyed by 'all' | 'ungrouped' | group id.
   */
  groupStats: () =>
    api.get<Record<string, TabStat>>('/watchlist/group-stats'),

  // ─── Write (single stock) ────────────────────────────────────────────────
  add: (body: AddWatchlistRequest) =>
    api.post<WatchlistItem>('/watchlist', body),

  batchAdd: (body: BatchAddRequest) =>
    api.post<WatchlistListResponse>('/watchlist/batch', body),

  patch: (id: string, body: PatchWatchlistRequest) =>
    api.patch<WatchlistItem>(`/watchlist/${encodeURIComponent(id)}`, body),

  remove: (id: string) =>
    api.delete<WatchlistListResponse>(`/watchlist/${encodeURIComponent(id)}`),

  clearAll: () => api.delete<WatchlistListResponse>('/watchlist'),

  moveToTop: (code: string) =>
    api.post<WatchlistListResponse>(
      `/watchlist/${encodeURIComponent(code)}/top`,
      {},
    ),

  // ─── Groups ──────────────────────────────────────────────────────
  createGroup: (body: CreateGroupRequest) =>
    api.post<WatchlistGroup>('/watchlist/groups', body),

  patchGroup: (id: string, body: PatchGroupRequest) =>
    api.put<WatchlistGroup>(
      `/watchlist/groups/${encodeURIComponent(id)}`,
      body,
    ),

  deleteGroup: (id: string) =>
    api.delete<WatchlistListResponse>(
      `/watchlist/groups/${encodeURIComponent(id)}`,
    ),

  clearGroup: (id: string) =>
    api.post<WatchlistListResponse>(
      `/watchlist/groups/${encodeURIComponent(id)}/clear`,
      {},
    ),

  reorderGroups: (ordered_ids: string[]) =>
    api.put<{ ok: boolean }>('/watchlist/groups/reorder', { ordered_ids }),

  // ─── Members ─────────────────────────────────────────────────────
  addMember: (gid: string, symbol: string) =>
    api.post<WatchlistListResponse>(
      `/watchlist/groups/${encodeURIComponent(gid)}/members/${encodeURIComponent(symbol)}`,
      {},
    ),

  removeMember: (gid: string, symbol: string) =>
    api.delete<WatchlistListResponse>(
      `/watchlist/groups/${encodeURIComponent(gid)}/members/${encodeURIComponent(symbol)}`,
    ),

  // ─── Imports ─────────────────────────────────────────────────────
  ocrStatus: () => api.get<OcrStatus>('/watchlist/ocr-status'),

  importCodes: (text: string) =>
    api.post<ImportResult>('/watchlist/import-codes', { text }),

  /** Multipart CSV/TXT upload — field name 'file' */
  importCsv: (file: File) => {
    const fd = new FormData();
    fd.append('file', file);
    return api.upload<ImportResult>('/watchlist/import-csv', fd);
  },

  /** Multipart image batch upload (up to 10) — field name 'image' */
  importImage: (files: File[]) => {
    if (files.length > 10) {
      return Promise.reject(new Error('最多上传 10 张图片'));
    }
    const fd = new FormData();
    for (const f of files) {
      fd.append('image', f);
    }
    return api.upload<ImportResult>('/watchlist/import-image', fd);
  },
};
