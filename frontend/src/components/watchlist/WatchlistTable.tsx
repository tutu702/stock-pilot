/**
 * Watchlist table view.
 *
 * Layout mirrors the reference design: a single `代码/名称` column that
 * carries the symbol, the name and the board tag, followed by eight
 * metric columns. Every header is a sort button; the header row and the
 * rows share one CSS grid so the columns line up.
 *
 *   ┌────────────────────────────────────────────────────────────┐
 *   │ 代码/名称 ⇅   现价 ⇅  涨跌幅 ⇅  换手率 ⇅  量比 ⇅ …    │
 *   │ 300433.SZ 蓝思科技 [创]      6.54  +1.87%   2.45%  1.37 │
 *   └────────────────────────────────────────────────────────────┘
 *
 * Row trailing actions (group picker / remove / move-to-top) sit
 * inside the `代码/名称` cell, matching the reference layout.
 */

import { useMemo, useState } from 'react';

import type { DailyMetrics, EnrichedRow } from '../../api/watchlist';
import { boardTagOf, formatSymbol } from '../../lib/board';

import styles from './WatchlistTable.module.css';

/** Sort keys — the `id` of each column. */
export type SortKey =
  | 'symbol'
  | 'price'
  | 'pct'
  | 'turnover'
  | 'volume_ratio'
  | 'rsi_14'
  | 'momentum_60d'
  | 'limit_ups'
  | 'signals';

export interface WatchlistTableProps {
  rows: EnrichedRow[];
  /** Daily metrics keyed by code. Missing entries render as `—`. */
  metrics: Record<string, DailyMetrics>;
  onPreview: (row: EnrichedRow) => void;
  onRemove: (row: EnrichedRow) => void;
  onMoveTop: (row: EnrichedRow) => void;
  onToggleGroup?: (row: EnrichedRow) => void;
  /** Set when the row is a member of the currently selected group. */
  isInSelectedGroup?: (row: EnrichedRow) => boolean;
}

interface ColumnDef {
  key: SortKey;
  label: string;
  /** Numeric columns are right-aligned. */
  numeric?: boolean;
}

/** Column order — mirrors the reference screenshot. */
const COLUMNS: ColumnDef[] = [
  { key: 'symbol', label: '代码/名称' },
  { key: 'price', label: '现价', numeric: true },
  { key: 'pct', label: '涨跌幅', numeric: true },
  { key: 'turnover', label: '换手率', numeric: true },
  { key: 'volume_ratio', label: '量比', numeric: true },
  { key: 'rsi_14', label: 'RSI14', numeric: true },
  { key: 'momentum_60d', label: '60D 动量', numeric: true },
  { key: 'limit_ups', label: '连板', numeric: true },
  { key: 'signals', label: '信号' },
];

/** Sort direction cycle: desc → asc → none. */
type SortDir = 'asc' | 'desc' | null;

interface SortState {
  key: SortKey;
  dir: SortDir;
}

/** Read the sort-relevant value of a row for the given column. */
function sortValue(
  row: EnrichedRow,
  metrics: Record<string, DailyMetrics>,
  key: SortKey,
): number | string | null {
  const m = metrics[row.code];
  switch (key) {
    case 'symbol':
      return row.code;
    case 'price':
      return row.rt_price ?? row.close ?? null;
    case 'pct':
      return row.rt_pct ?? row.change_pct ?? null;
    case 'turnover':
      return row.turnover_pct ?? null;
    case 'volume_ratio':
      return m?.volume_ratio ?? null;
    case 'rsi_14':
      return m?.rsi_14 ?? null;
    case 'momentum_60d':
      return m?.momentum_60d ?? null;
    case 'limit_ups':
      return row.consecutive_limit_ups || null;
    case 'signals':
      return m?.signals.length ? m.signals.join(',') : null;
  }
}

export function WatchlistTable({
  rows,
  metrics,
  onPreview,
  onRemove,
  onMoveTop,
  onToggleGroup,
  isInSelectedGroup,
}: WatchlistTableProps) {
  const [sort, setSort] = useState<SortState>({ key: 'pct', dir: 'desc' });

  function toggleSort(key: SortKey) {
    setSort((prev) => {
      if (prev.key !== key) return { key, dir: 'desc' };
      if (prev.dir === 'desc') return { key, dir: 'asc' };
      if (prev.dir === 'asc') return { key, dir: null };
      return { key, dir: 'desc' };
    });
  }

  const sortedRows = useMemo(() => {
    if (!sort.dir) return rows;
    const dir = sort.dir === 'asc' ? 1 : -1;
    return [...rows].sort((a, b) => {
      const av = sortValue(a, metrics, sort.key);
      const bv = sortValue(b, metrics, sort.key);
      if (av == null && bv == null) return 0;
      if (av == null) return 1; // nulls last
      if (bv == null) return -1;
      if (typeof av === 'number' && typeof bv === 'number') {
        return (av - bv) * dir;
      }
      return String(av).localeCompare(String(bv)) * dir;
    });
  }, [rows, metrics, sort]);

  return (
    <div className={styles.table} data-testid="watchlist-table">
      <div className={styles.head} role="row">
        {COLUMNS.map((col) => {
          const active = sort.key === col.key && sort.dir !== null;
          return (
            <button
              key={col.key}
              type="button"
              role="columnheader"
              aria-sort={
                active
                  ? sort.dir === 'asc'
                    ? 'ascending'
                    : 'descending'
                  : 'none'
              }
              className={`${styles.headCell} ${col.numeric ? styles.alignRight : ''} ${styles[`head_${col.key}`] ?? ''}`}
              onClick={() => toggleSort(col.key)}
              data-testid={`sort-${col.key}`}
            >
              <span>{col.label}</span>
              <span className={styles.sortIcon} aria-hidden="true">
                {active ? (sort.dir === 'asc' ? '▲' : '▼') : '⇅'}
              </span>
            </button>
          );
        })}
      </div>

      {sortedRows.map((row) => {
        const m = metrics[row.code];
        const price = row.rt_price ?? row.close ?? null;
        const pct = row.rt_pct ?? row.change_pct ?? null;
        const turnover = row.turnover_pct ?? null;
        // The enriched row carries a volume ratio when the backend can
        // supply one; the daily metrics are the fallback.
        const volumeRatio = row.volume_ratio ?? m?.volume_ratio ?? null;
        const isUp = (pct ?? 0) > 0;
        const isDown = (pct ?? 0) < 0;
        const tag = boardTagOf(row.code);

        return (
          <div
            key={row.id}
            className={styles.row}
            role="row"
            data-testid={`row-${row.code}`}
          >
            {/* 代码/名称 — the cell also carries the row actions. */}
            <div className={styles.symbolCell}>
              <button
                type="button"
                className={styles.symbolMain}
                onClick={() => onPreview(row)}
                data-testid={`symbol-${row.code}`}
              >
                <span className={`mono ${styles.symbolCode}`}>
                  {formatSymbol(row.code)}
                </span>
                <span className={styles.symbolName}>{row.name}</span>
                {tag && (
                  <span
                    className={`${styles.tag} ${
                      tag.tone === 'chinext'
                        ? styles.tagChinext
                        : tag.tone === 'star'
                          ? styles.tagStar
                          : styles.tagBj
                    }`}
                  >
                    {tag.label}
                  </span>
                )}
              </button>

              <span className={styles.rowActions}>
                {onToggleGroup && (
                  <button
                    type="button"
                    className={styles.rowAction}
                    onClick={() => onToggleGroup(row)}
                    aria-label={`将 ${row.name} 移出当前分组`}
                    title={
                      isInSelectedGroup?.(row)
                        ? '移出当前分组'
                        : '分组管理'
                    }
                    data-testid={`group-${row.code}`}
                  >
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                      <path d="M12 11v6" />
                      <path d="M9 14h6" />
                    </svg>
                  </button>
                )}
                <button
                  type="button"
                  className={styles.rowAction}
                  onClick={() => onRemove(row)}
                  aria-label={`将 ${row.name} 移出自选`}
                  title="移出自选"
                  data-testid={`remove-${row.code}`}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M5 12h14" />
                  </svg>
                </button>
                <button
                  type="button"
                  className={styles.rowAction}
                  onClick={() => onMoveTop(row)}
                  aria-label={`将 ${row.name} 移到顶部`}
                  title="移到顶部"
                  data-testid={`move-top-${row.code}`}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="m7 14 5-5 5 5" />
                    <path d="m7 20 5-5 5 5" />
                  </svg>
                </button>
              </span>
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              <span
                className={
                  isUp
                    ? styles.up
                    : isDown
                      ? styles.down
                      : styles.mutedValue
                }
              >
                {price == null ? '—' : price.toFixed(2)}
              </span>
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              <span className={isUp ? styles.up : isDown ? styles.down : styles.mutedValue}>
                {pct == null ? '—' : `${(pct * 100).toFixed(2)}%`}
              </span>
            </div>

            <div className={`${styles.cell} ${styles.alignRight} ${styles.mutedValue}`}>
              {turnover == null ? '—' : `${turnover.toFixed(2)}%`}
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              {volumeRatio == null ? (
                <span className={styles.mutedValue}>—</span>
              ) : (
                <span>{volumeRatio.toFixed(2)}</span>
              )}
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              {m?.rsi_14 == null ? (
                <span className={styles.mutedValue}>—</span>
              ) : (
                <span
                  className={
                    m.rsi_14 >= 70
                      ? styles.overbought
                      : m.rsi_14 <= 30
                        ? styles.oversold
                        : undefined
                  }
                >
                  {m.rsi_14.toFixed(1)}
                </span>
              )}
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              {m?.momentum_60d == null ? (
                <span className={styles.mutedValue}>—</span>
              ) : (
                <span
                  className={
                    m.momentum_60d > 0
                      ? styles.up
                      : m.momentum_60d < 0
                        ? styles.down
                        : styles.mutedValue
                  }
                >
                  {m.momentum_60d > 0 ? '+' : ''}
                  {m.momentum_60d.toFixed(2)}%
                </span>
              )}
            </div>

            <div className={`${styles.cell} ${styles.alignRight}`}>
              {row.consecutive_limit_ups > 0 ? (
                <span className={styles.limitUp}>
                  {row.consecutive_limit_ups}连
                </span>
              ) : (
                <span className={styles.mutedValue}>—</span>
              )}
            </div>

            <div className={styles.cell}>
              {m?.signals?.length ? (
                m.signals.map((s) => (
                  <span
                    key={s}
                    className={`${styles.signal} ${
                      s.includes('新高') ? styles.signalUp : styles.signalDown
                    }`}
                  >
                    {s}
                  </span>
                ))
              ) : (
                <span className={styles.mutedValue}>—</span>
              )}
            </div>
          </div>
        );
      })}
    </div>
  );
}
