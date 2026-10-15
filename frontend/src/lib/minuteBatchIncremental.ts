/**
 * Minute-K incremental merge utility.
 *
 * As the card view scrolls, the set of visible symbols changes; after a
 * 300ms debounce, only the minute-K caches for the in-viewport symbols
 * are invalidated. When the backend lacks a `since`-style endpoint, the
 * frontend computes `since` from each symbol's latest cached timestamp
 * and merges the freshly fetched points into the existing series.
 */

import { api } from '../api/client';

export interface MinutePoint {
  ts: string;
  price: number;
  volume: number;
  avg_price: number;
}

export interface MinuteSeries {
  symbol: string;
  points: MinutePoint[];
}

export interface MinuteBatchResponse {
  data: Record<string, MinutePoint[]>;
}

/**
 * Incrementally fetch minute-K. Reads `base` (symbol → series), uses each
 * symbol's latest timestamp as `since`, and merges new points into `base`.
 *
 * The current backend (`/api/v1/stocks/:code/intraday`) only supports
 * full fetches (no `since`), so this version simply refetches the
 * in-viewport symbols and overwrites `base`. When a true incremental
 * endpoint lands, switch this to a real upsert.
 */
export async function fetchMinuteBatchIncremental(
  symbols: string[],
  _base: Record<string, MinutePoint[]>,
): Promise<Record<string, MinutePoint[]>> {
  if (symbols.length === 0) return {};

  // Simplified: parallel full fetches, return a patch map.
  const results = await Promise.all(
    symbols.map(async (sym) => {
      try {
        const resp = await api.get<{ points: MinutePoint[] }>(
          `/stocks/${encodeURIComponent(sym)}/intraday`,
        );
        return [sym, resp.points ?? []] as const;
      } catch {
        return [sym, []] as const;
      }
    }),
  );
  const patch: Record<string, MinutePoint[]> = {};
  for (const [sym, pts] of results) patch[sym] = [...pts];
  return patch;
}

/** Upsert patch into base (dedupe by (symbol, ts)), return the new base. */
export function mergeInto(
  base: Record<string, MinutePoint[]>,
  patch: Record<string, MinutePoint[]>,
): Record<string, MinutePoint[]> {
  const out = { ...base };
  for (const [sym, pts] of Object.entries(patch)) {
    const existing = out[sym] ?? [];
    const seen = new Set<string>();
    const merged: MinutePoint[] = [];
    for (const p of existing) {
      const k = `${sym}:${p.ts}`;
      if (!seen.has(k)) {
        seen.add(k);
        merged.push(p);
      }
    }
    for (const p of pts) {
      const k = `${sym}:${p.ts}`;
      if (!seen.has(k)) {
        seen.add(k);
        merged.push(p);
      }
    }
    // Sort by ts ascending
    merged.sort((a, b) => a.ts.localeCompare(b.ts));
    out[sym] = [...merged];
  }
  return out;
}

/** Compute the cache key (used for QK) for the in-viewport symbol set. */
export function minuteBatchKey(symbols: string[]): readonly unknown[] {
  return ['watchlist', 'minute-batch', symbols.slice().sort().join(',')] as const;
}
