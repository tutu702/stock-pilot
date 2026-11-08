/**
 * Column-customization config loader and saver.
 *
 * Three-tier fallback load:
 *   1) Backend `GET /api/v1/settings/preferences/watchlist.columns.v3`
 *   2) localStorage `watchlistColumns.v3`
 *   3) `DEFAULT_COLUMN_CONFIG` fallback
 *
 * Dual-write save: localStorage immediately + backend PUT (fire-and-forget;
 * a failed PUT does not block the local write).
 * Schema validation: unknown column ids are dropped and missing builtin
 * columns are auto-appended, so an old payload never loses definitions.
 *
 * The column *definitions* (label / group / data source) live in
 * `watchlist-column-defs.ts` — this module only owns persistence.
 */

import { api } from '../api/client';
import {
  COLUMN_DEF_BY_ID,
  DEFAULT_COLUMN_CONFIG,
  type ColumnConfig,
} from './watchlist-column-defs';

export type { ColumnConfig } from './watchlist-column-defs';

export { BUILTIN_COLUMN_DEFS, COLUMN_DEF_BY_ID, DEFAULT_COLUMN_CONFIG } from './watchlist-column-defs';

/** Preference key on the backend. */
export const PREF_KEY = 'watchlist.columns.v3';
/** localStorage key. */
export const LS_KEY = 'watchlistColumns.v3';

// ─── Schema validate + merge missing builtin ────────────────────────

/** Validate a single column schema entry. */
export function validateColumn(c: unknown): c is ColumnConfig {
  if (!c || typeof c !== 'object') return false;
  const o = c as Record<string, unknown>;
  if (typeof o.id !== 'string' || !o.id) return false;
  if (!o.source || typeof o.source !== 'object') return false;
  const s = o.source as Record<string, unknown>;
  if (s.type !== 'builtin' && s.type !== 'ext') return false;
  if (s.type === 'ext') {
    if (typeof s.configId !== 'string' || !s.configId) return false;
    if (typeof s.fieldName !== 'string' || !s.fieldName) return false;
  }
  if (typeof o.visible !== 'boolean') return false;
  return true;
}

/**
 * Merge builtin defaults: builtin columns missing from the user config
 * are appended to the end, keeping backward compatibility.
 */
export function mergeBuiltinDefaults(user: ColumnConfig[]): ColumnConfig[] {
  const userIds = new Set(user.map((c) => c.id));
  const missing = DEFAULT_COLUMN_CONFIG.filter((c) => !userIds.has(c.id));
  return [...user, ...missing];
}

/**
 * Drop entries whose id is unknown to the registry.
 *
 * A payload saved by an older build may reference a column that no
 * longer exists — rendering it would produce an empty column forever.
 */
export function dropUnknownColumns(columns: ColumnConfig[]): ColumnConfig[] {
  return columns.filter((c) => COLUMN_DEF_BY_ID.has(c.id));
}

// ─── Load (3-tier fallback) ────────────────────────────────────────

/**
 * Load column config: backend → localStorage → builtin default.
 *
 * - Backend success: validate + drop unknown + merge builtin, return
 *   (also overwrite localStorage).
 * - Backend 404 / error: fall back to localStorage.
 * - localStorage hit: same treatment as the backend payload.
 * - Neither: return the builtin default.
 */
export async function loadColumnConfig(): Promise<ColumnConfig[]> {
  // 1) Try backend
  try {
    const resp = await api.get<{ key: string; value: ColumnConfig[] } | null>(
      `/settings/preferences/${encodeURIComponent(PREF_KEY)}`,
    );
    if (resp && Array.isArray(resp.value)) {
      const valid = resp.value.filter(validateColumn);
      const merged = mergeBuiltinDefaults(dropUnknownColumns(valid));
      try {
        localStorage.setItem(LS_KEY, JSON.stringify(merged));
      } catch {
        /* ignore */
      }
      return merged;
    }
  } catch {
    // 404 / network error → fallback to localStorage
  }

  // 2) localStorage
  try {
    const raw = localStorage.getItem(LS_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        const valid = parsed.filter(validateColumn);
        if (valid.length > 0) {
          return mergeBuiltinDefaults(dropUnknownColumns(valid));
        }
      }
    }
  } catch {
    /* ignore parse error */
  }

  // 3) Builtin default
  return DEFAULT_COLUMN_CONFIG.map((c) => ({ ...c }));
}

// ─── Save (dual-write: localStorage + backend) ──────────────────────

/**
 * Save column config: write localStorage immediately + PUT to backend
 * (a failed PUT does not affect the local copy).
 */
export async function saveColumnConfig(next: ColumnConfig[]): Promise<void> {
  const safe = next.filter(validateColumn);
  try {
    localStorage.setItem(LS_KEY, JSON.stringify(safe));
  } catch {
    /* quota exceeded etc — ignore */
  }
  try {
    await api.put(`/settings/preferences/${encodeURIComponent(PREF_KEY)}`, {
      value: safe,
    });
  } catch (e) {
    // Backend failure does not affect local copy — the next load still works offline.
    console.warn('[watchlist-columns] save to server failed:', e);
  }
}

// ─── Helpers ────────────────────────────────────────────────────────

/** List visible ext columns and produce the `ext_columns` query parameter. */
export function listExtColumns(columns: ColumnConfig[]): string[] {
  const out: string[] = [];
  for (const c of columns) {
    if (!c.visible) continue;
    if (c.source.type !== 'ext') continue;
    if (c.source.configId && c.source.fieldName) {
      out.push(`${c.source.configId}.${c.source.fieldName}`);
    }
  }
  return out;
}
