/**
 * Per-group pct statistics.
 * Multi-group coexistence: the same row's pct is counted into every group
 * it belongs to.
 *
 * GroupPctInfo { pct, median, max, min, up, down, flat, sampled }
 * computeGroupPcts(rows) → Record<'all'|'ungrouped'|gid, GroupPctInfo>
 *
 * Single source of truth: shared by WatchlistGroupStatsBar and
 * WatchlistGroupCards to avoid equal-weight-mean calculation drift.
 */

import type { EnrichedRow } from '../api/watchlist';

export interface GroupPctInfo {
  /** Equal-weight mean of rt_pct (decimal; frontend multiplies by 100 for display). */
  pct: number | null;
  median: number | null;
  max: number | null;
  min: number | null;
  up: number;
  down: number;
  flat: number;
  /** Number of valid samples (rows with non-null pct). */
  sampled: number;
}

function aggregate(pcts: number[]): GroupPctInfo {
  if (pcts.length === 0) {
    return {
      pct: null,
      median: null,
      max: null,
      min: null,
      up: 0,
      down: 0,
      flat: 0,
      sampled: 0,
    };
  }
  const sum = pcts.reduce((s, v) => s + v, 0);
  const avg = sum / pcts.length;
  const sorted = [...pcts].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  const median =
    sorted.length % 2 === 0
      ? (sorted[mid - 1] + sorted[mid]) / 2
      : sorted[mid];
  let up = 0, down = 0, flat = 0;
  for (const p of pcts) {
    if (p > 0) up += 1;
    else if (p < 0) down += 1;
    else flat += 1;
  }
  return {
    pct: avg,
    median,
    max: sorted[sorted.length - 1],
    min: sorted[0],
    up,
    down,
    flat,
    sampled: pcts.length,
  };
}

/** Compute GroupPctInfo for every group. */
export function computeGroupPcts(
  rows: EnrichedRow[],
): Record<string, GroupPctInfo> {
  const buckets = new Map<string, number[]>();
  buckets.set('all', []);
  buckets.set('ungrouped', []);

  for (const r of rows) {
    const pct = r.rt_pct ?? r.change_pct;
    if (pct == null) continue;
    buckets.get('all')!.push(pct);
    if (r.group_ids.length === 0) {
      buckets.get('ungrouped')!.push(pct);
    } else {
      for (const gid of r.group_ids) {
        if (!buckets.has(gid)) buckets.set(gid, []);
        buckets.get(gid)!.push(pct);
      }
    }
  }

  const out: Record<string, GroupPctInfo> = {};
  for (const [k, v] of buckets) out[k] = aggregate(v);
  return out;
}

/** Metric extractor — determines the bar magnitude. */
export function groupMetricValue(
  info: GroupPctInfo,
  metric: 'mean' | 'median' | 'max' | 'min' | 'up_ratio',
): number {
  if (metric === 'mean') return info.pct ?? 0;
  if (metric === 'median') return info.median ?? 0;
  if (metric === 'max') return info.max ?? 0;
  if (metric === 'min') return info.min ?? 0;
  if (metric === 'up_ratio') {
    const total = info.up + info.down + info.flat;
    return total === 0 ? 0 : info.up / total;
  }
  return 0;
}

/** Sort key — used for intra-group sorting in GroupCards view. */
export function groupSortValue(
  info: GroupPctInfo,
  sort: 'default' | 'desc' | 'asc',
): number {
  if (sort === 'desc') return info.pct ?? -Infinity;
  if (sort === 'asc') return -(info.pct ?? Infinity);
  return 0;
}
