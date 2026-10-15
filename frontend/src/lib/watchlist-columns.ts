/**
 * Column-customization config loader and saver.
 *
 * Three-tier fallback load:
 *   1) Backend `GET /api/v1/settings/preferences/watchlist.columns.v2`
 *   2) localStorage `watchlistColumns`
 *   3) `BUILTIN_COLUMNS` default
 *
 * Dual-write save: localStorage immediately + backend PUT (fire-and-forget;
 * a failed PUT does not block the local write).
 * Schema validation: missing builtin columns are auto-appended so an old
 * payload from the backend doesn't lose definitions.
 */

import { api } from '../api/client';

// ─── Types ──────────────────────────────────────────────────────────

export interface ColumnConfig {
  id: string;
  source: {
    type: 'builtin' | 'ext';
    field?: string;
    configId?: string;
    fieldName?: string;
  };
  visible: boolean;
  pinned?: 'left' | 'right' | null;
  candleConfig?: { days: number };
  intradayConfig?: { mode: 'ticks' };
}

// ─── Builtin columns (default) ─────────────────────────────────────

export const BUILTIN_COLUMNS: ColumnConfig[] = [
  { id: 'code', source: { type: 'builtin', field: 'code' }, visible: true, pinned: 'left' },
  { id: 'name', source: { type: 'builtin', field: 'name' }, visible: true, pinned: 'left' },
  { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
  { id: 'pct', source: { type: 'builtin', field: 'rt_pct' }, visible: true },
  { id: 'change', source: { type: 'builtin', field: 'change' }, visible: false },
  { id: 'speed', source: { type: 'builtin', field: 'change_speed' }, visible: false },
  { id: 'turnover', source: { type: 'builtin', field: 'turnover_pct' }, visible: true },
  { id: 'ratio', source: { type: 'builtin', field: 'volume_ratio' }, visible: false },
  { id: 'since_added', source: { type: 'builtin', field: 'pct_since_added' }, visible: false },
  { id: 'limit_ups', source: { type: 'builtin', field: 'consecutive_limit_ups' }, visible: false },
  { id: 'candle', source: { type: 'builtin', field: 'candle' }, visible: false, candleConfig: { days: 60 } },
  { id: 'intraday', source: { type: 'builtin', field: 'intraday' }, visible: false, intradayConfig: { mode: 'ticks' } },
  { id: 'note', source: { type: 'builtin', field: 'note' }, visible: true },
  { id: 'star', source: { type: 'builtin', field: 'starred' }, visible: true },
];

const PREF_KEY = 'watchlist.columns.v2';
const LS_KEY = 'watchlistColumns';

// ─── Schema validate + merge missing builtin ────────────────────────

/** Validate a single column schema entry. */
export function validateColumn(c: unknown): c is ColumnConfig {
  if (!c || typeof c !== 'object') return false;
  const o = c as Record<string, unknown>;
  if (typeof o.id !== 'string' || !o.id) return false;
  if (!o.source || typeof o.source !== 'object') return false;
  const s = o.source as Record<string, unknown>;
  if (s.type !== 'builtin' && s.type !== 'ext') return false;
  if (typeof o.visible !== 'boolean') return false;
  if (o.pinned != null && !['left', 'right'].includes(o.pinned as string)) return false;
  return true;
}

/** Merge builtin defaults: missing builtin columns from the user config are
 *  appended to the end, keeping backward compatibility. */
export function mergeBuiltinDefaults(user: ColumnConfig[]): ColumnConfig[] {
  const userIds = new Set(user.map((c) => c.id));
  const missing = BUILTIN_COLUMNS.filter((c) => !userIds.has(c.id));
  return [...user, ...missing];
}

// ─── Load (3-tier fallback) ────────────────────────────────────────

/**
 * Load column config: backend → localStorage → BUILTIN default.
 *
 * - Backend success: validate + merge builtin, return (also overwrite localStorage).
 * - Backend 404: fall back to localStorage.
 * - Backend error: fall back to localStorage.
 * - localStorage hit: merge builtin, return.
 * - Neither: return BUILTIN default.
 */
export async function loadColumnConfig(): Promise<ColumnConfig[]> {
  // 1) Try backend
  try {
    const resp = await api.get<{ key: string; value: ColumnConfig[] } | null>(
      `/settings/preferences/${encodeURIComponent(PREF_KEY)}`,
    );
    if (resp && Array.isArray(resp.value)) {
      const valid = resp.value.filter(validateColumn);
      const merged = mergeBuiltinDefaults(valid);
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
          return mergeBuiltinDefaults(valid);
        }
      }
    }
  } catch {
    /* ignore parse error */
  }

  // 3) BUILTIN default
  return BUILTIN_COLUMNS.map((c) => ({ ...c }));
}

// ─── Save (dual-write: localStorage + backend) ──────────────────────

/** Save column config: write localStorage immediately + PUT to backend
 *  (a failed PUT does not affect the local copy). */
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
