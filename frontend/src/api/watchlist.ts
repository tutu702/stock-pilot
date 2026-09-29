/**
 * Watchlist API — typed wrappers (Issue #10 backend, SPEC §4.6).
 *
 *   GET    /watchlist                  → WatchlistResponse
 *   POST   /watchlist                  { code, group_id? } → WatchlistItem
 *   PATCH  /watchlist/:id              { group_id?, starred?, note? } → WatchlistItem
 *   DELETE /watchlist/:id              → 204
 *   POST   /watchlist/batch-delete     { ids: string[] } → 204
 *   GET    /watchlist/groups           → { items: WatchlistGroup[] }
 *   POST   /watchlist/groups           { name } → WatchlistGroup
 *   GET    /watchlist/export.csv       → text/csv (UTF-8 BOM)
 *
 * CSV export streams server-side; we use fetch + a temporary <a> rather than
 * react-query since it has no JSON body.
 */

import { api, API_PREFIX } from './client';
import { useSessionStore } from '../auth/store';

export interface WatchlistItem {
  id: string;
  code: string;
  name: string;
  group_id: string | null;
  starred: boolean;
  note: string;
  added_at: string;
  // Live fields the watchlist server joins in from the quote cache (Issue #6)
  // — may be missing for stocks the cache hasn't refreshed yet.
  price?: number;
  change?: number;
  change_pct?: number;
  timestamp?: string;
}

export interface WatchlistGroup {
  id: string;
  name: string;
  count: number;
}

export interface WatchlistResponse {
  items: WatchlistItem[];
}

export interface AddWatchlistRequest {
  code: string;
  group_id?: string;
}

export interface PatchWatchlistRequest {
  group_id?: string | null;
  starred?: boolean;
  note?: string;
}

export const watchlistApi = {
  list: () => api.get<WatchlistResponse>('/watchlist'),

  add: (body: AddWatchlistRequest) =>
    api.post<WatchlistItem>('/watchlist', body),

  patch: (id: string, body: PatchWatchlistRequest) =>
    api.patch<WatchlistItem>(`/watchlist/${id}`, body),

  remove: (id: string) => api.delete<void>(`/watchlist/${id}`),

  batchDelete: (ids: string[]) =>
    api.post<void>('/watchlist/batch-delete', { ids }),

  groups: () => api.get<{ items: WatchlistGroup[] }>('/watchlist/groups'),

  addGroup: (name: string) =>
    api.post<WatchlistGroup>('/watchlist/groups', { name }),
};

/** Build a temporary anchor to download the CSV. Returns the object URL so
 *  the caller can revoke it once the click has been processed. */
export async function exportWatchlistCsv(): Promise<string> {
  // We bypass the typed `api` helper so we can stream the response text
  // without forcing JSON parsing on a 200 response.
  const headers: Record<string, string> = { Accept: 'text/csv' };
  const session = useSessionStore.getState();
  if (session.accessToken) headers.Authorization = `Bearer ${session.accessToken}`;
  const resp = await fetch(`${API_PREFIX}/watchlist/export.csv`, { headers });
  if (!resp.ok) throw new Error(`csv export failed: HTTP ${resp.status}`);
  const blob = await resp.blob();
  return URL.createObjectURL(blob);
}