/**
 * Key price level groups — metadata and pure helpers.
 *
 * The backend returns the levels grouped by type (`sr`, `pivot`, …). The
 * frontend turns each group into a toggle in the toolbar, a colour for the
 * horizontal line on the chart, and a section in the overview panel.
 *
 * The group list is the single source of truth: adding a group on the
 * backend means adding it here too.
 */

import type { LevelType, PriceLevel } from '../api/stocks';

export interface LevelGroup {
  key: LevelType;
  label: string;
  /** Line / dot colour — readable on the light surface. */
  color: string;
}

export const LEVEL_GROUPS: LevelGroup[] = [
  { key: 'sr', label: '成交密集区', color: 'var(--level-sr)' },
  { key: 'pivot', label: '枢轴点', color: 'var(--level-pivot)' },
  { key: 'extreme', label: '前高前低', color: 'var(--level-extreme)' },
  { key: 'boll', label: '布林带', color: 'var(--level-boll)' },
  { key: 'keltner_s', label: 'Keltner短期', color: 'var(--level-keltner-s)' },
  { key: 'keltner_m', label: 'Keltner中期', color: 'var(--level-keltner-m)' },
  { key: 'keltner_l', label: 'Keltner长期', color: 'var(--level-keltner-l)' },
  { key: 'atr_stop', label: 'ATR通道', color: 'var(--level-atr-stop)' },
  { key: 'gap', label: '缺口位', color: 'var(--level-gap)' },
  { key: 'fib', label: '斐波那契', color: 'var(--level-fib)' },
  { key: 'round', label: '整数关口', color: 'var(--level-round)' },
];

/** Groups that are on when the panel first opens. */
export const DEFAULT_LEVEL_TYPES: LevelType[] = ['sr', 'pivot', 'keltner_s'];

/** How many pivot tiers are shown — 1 = P + R1/S1, 3 = the full set. */
export type PivotRank = 1 | 2 | 3;

export function levelGroup(type: LevelType): LevelGroup | undefined {
  return LEVEL_GROUPS.find((g) => g.key === type);
}

/** Identity of a level — same type and price means the same level. */
export function levelKey(level: PriceLevel): string {
  return `${level.type}-${level.value.toFixed(2)}`;
}

/**
 * The levels the chart and the overview panel show.
 *
 * The pivot group is filtered by the tier selector; every other group is
 * taken as is.
 */
export function visibleLevels(
  levels: Partial<Record<LevelType, PriceLevel[]>>,
  active: Set<LevelType>,
  pivotRank: PivotRank,
): PriceLevel[] {
  const out: PriceLevel[] = [];
  for (const group of LEVEL_GROUPS) {
    if (!active.has(group.key)) continue;
    for (const level of levels[group.key] ?? []) {
      if (level.type === 'pivot' && level.rank !== undefined && level.rank > pivotRank) continue;
      out.push(level);
    }
  }
  return out;
}

/**
 * The levels of one group, filtered by the pivot tier.
 *
 * The toolbar shows the count of the levels that are actually on screen.
 */
export function groupCount(
  levels: Partial<Record<LevelType, PriceLevel[]>>,
  type: LevelType,
  pivotRank: PivotRank,
): number {
  const group = levels[type] ?? [];
  if (type === 'pivot') {
    return group.filter((l) => l.rank === undefined || l.rank <= pivotRank).length;
  }
  return group.length;
}

export interface SplitLevels {
  /** Above the current price, nearest first. */
  resistances: PriceLevel[];
  /** Below the current price, nearest first. */
  supports: PriceLevel[];
  /** On top of the current price (the pivot point P). */
  neutrals: PriceLevel[];
}

/** Split the visible levels by their side — the backend already labels it. */
export function splitBySide(levels: PriceLevel[]): SplitLevels {
  const resistances = levels
    .filter((l) => l.side === 'resistance')
    .sort((a, b) => a.value - b.value);
  const supports = levels
    .filter((l) => l.side === 'support')
    .sort((a, b) => b.value - a.value);
  const neutrals = levels.filter((l) => l.side === 'neutral');
  return { resistances, supports, neutrals };
}

/** Signed distance from the current price, e.g. `+5.6%`. */
export function fmtDistance(value: number, close: number): string {
  if (!close) return '';
  const pct = ((value - close) / close) * 100;
  const sign = pct >= 0 ? '+' : '';
  return `${sign}${pct.toFixed(1)}%`;
}

/** Line colour of a level — weaker levels fade out. */
export function strengthColor(strength: PriceLevel['strength'], base: string): string {
  if (strength === 'weak') return `${base}8C`;
  if (strength === 'medium') return `${base}D9`;
  return base;
}

/**
 * Resolve a colour token (`var(--level-sr)`) to its computed value.
 *
 * The DOM can use the token directly, but the canvas needs a concrete
 * colour — this reads it off the document.
 */
export function resolveColor(color: string): string {
  if (!color.startsWith('var(')) return color;
  const name = color.slice(4, -1).trim();
  if (typeof window === 'undefined') return '#000000';
  const value = getComputedStyle(document.documentElement)
    .getPropertyValue(name)
    .trim();
  return value || '#000000';
}
