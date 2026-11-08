/**
 * Column value resolution for the watchlist table.
 *
 * Each column def names a source field; this module reads that field off
 * the enriched row (falling back to the daily-metrics payload) and formats
 * it for display.
 *
 * Unit notes (easy to get wrong):
 *   - `rt_pct` / `change_pct` / `pct_since_added` are decimal fractions
 *     (0.0424 = +4.24%) and are scaled by 100 at display time.
 *   - `turnover_pct` is already a percentage number (5.74 = 5.74%).
 *   - `momentum_60d` is already a percentage number too.
 */

import type { DailyMetrics, EnrichedRow } from '../api/watchlist';
import type { ColumnDef } from './watchlist-column-defs';

/** A resolved cell value — a number, a string or a list of signal labels. */
export type ColumnValue = number | string | string[] | null;

/** Read the raw value of a column for one row. */
export function columnValue(
  def: ColumnDef,
  row: EnrichedRow,
  metrics: Record<string, DailyMetrics> | undefined,
): ColumnValue {
  const m = metrics?.[row.code];

  if (def.source.type === 'ext') {
    const key = `ext__${def.source.configId}__${def.source.fieldName}` as const;
    const v = row[key];
    return typeof v === 'number' || typeof v === 'string' ? v : null;
  }

  const field = def.source.field;

  switch (field) {
    case 'rt_price':
      return row.rt_price ?? row.close ?? null;
    case 'rt_pct':
      return row.rt_pct ?? row.change_pct ?? null;
    case 'change':
      return row.change ?? null;
    case 'close':
      return row.close ?? null;
    case 'turnover_pct':
      return row.turnover_pct ?? null;
    case 'volume_ratio':
      return row.volume_ratio ?? m?.volume_ratio ?? null;
    case 'rsi_14':
      return m?.rsi_14 ?? null;
    case 'momentum_60d':
      return m?.momentum_60d ?? null;
    case 'consecutive_limit_ups':
      return row.consecutive_limit_ups || null;
    case 'limit_up_price':
      return row.limit_up_price ?? null;
    case 'signals':
      return m?.signals?.length ? m.signals : null;
    case 'pct_since_added':
      return row.pct_since_added ?? null;
    case 'added_at':
      return row.added_at ? row.added_at.slice(0, 10) : null;
    default:
      return null;
  }
}

/** Sort-relevant numeric value of a column — nulls sort last. */
export function columnSortValue(
  def: ColumnDef,
  row: EnrichedRow,
  metrics: Record<string, DailyMetrics> | undefined,
): number | string | null {
  const v = columnValue(def, row, metrics);
  if (v == null) return null;
  if (Array.isArray(v)) return v.join(',');
  if (typeof v === 'string') return v;
  return v;
}

/** Direction of a price move — 1 up, -1 down, 0 flat. */
export function rowDirection(row: EnrichedRow): 1 | -1 | 0 {
  const pct = row.rt_pct ?? row.change_pct ?? 0;
  if (pct > 0) return 1;
  if (pct < 0) return -1;
  return 0;
}

/** Format a value for display according to the column's `fmt`. */
export function formatColumnValue(def: ColumnDef, value: ColumnValue): string {
  if (value == null) return '—';
  if (Array.isArray(value)) return value.join(' ');

  // Non-numeric values (dates, ext text fields) are shown as-is.
  if (typeof value === 'string') return value;
  const n = value;

  switch (def.fmt) {
    case 'pct': {
      // Decimal fraction → percentage.
      const v = n * 100;
      return `${v > 0 ? '+' : ''}${v.toFixed(2)}%`;
    }
    case 'pct100': {
      // Already a percentage number.
      return `${n > 0 ? '+' : ''}${n.toFixed(2)}%`;
    }
    case 'change': {
      return `${n > 0 ? '+' : ''}${n.toFixed(2)}`;
    }
    case 'price':
      return n.toFixed(2);
    case 'ratio':
      return n.toFixed(2);
    case 'rsi':
      return n.toFixed(1);
    case 'limit':
      return `${n}连`;
    case 'date':
    default:
      return String(n);
  }
}
