/**
 * Watchlist table view.
 *
 * Layout mirrors the reference design: a single `代码/名称` column that
 * carries the symbol, the name and the board tag, followed by the metric
 * columns the user enabled in the column customizer. Every header is a
 * sort button; the header row and the rows share one CSS grid so the
 * columns line up.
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
import {
  columnSortValue,
  columnValue,
  formatColumnValue,
  rowDirection,
} from '../../lib/watchlist-column-values';
import type { ColumnDef } from '../../lib/watchlist-column-defs';

import styles from './WatchlistTable.module.css';

export interface WatchlistTableProps {
  rows: EnrichedRow[];
  /** Daily metrics keyed by code. Missing entries render as `—`. */
  metrics: Record<string, DailyMetrics>;
  /** Ordered column defs — the symbol column comes first. */
  columns: ColumnDef[];
  onPreview: (row: EnrichedRow) => void;
  onRemove: (row: EnrichedRow) => void;
  onMoveTop: (row: EnrichedRow) => void;
  onToggleGroup?: (row: EnrichedRow) => void;
  /** Set when the row is a member of the currently selected group. */
  isInSelectedGroup?: (row: EnrichedRow) => boolean;
}

/** Sort direction cycle: desc → asc → none. */
type SortDir = 'asc' | 'desc' | null;

interface SortState {
  key: string | null;
  dir: SortDir;
}

export function WatchlistTable({
  rows,
  metrics,
  columns,
  onPreview,
  onRemove,
  onMoveTop,
  onToggleGroup,
  isInSelectedGroup,
}: WatchlistTableProps) {
  const [sort, setSort] = useState<SortState>({ key: 'pct', dir: 'desc' });
  // The row waiting for the delete confirmation — its code, or null.
  const [confirmRemove, setConfirmRemove] = useState<string | null>(null);

  /** The sortable column def matching the current sort key. */
  const sortColumn = useMemo(
    () => columns.find((c) => c.sortKey === sort.key) ?? null,
    [columns, sort.key],
  );

  function toggleSort(key: string) {
    setSort((prev) => {
      if (prev.key !== key) return { key, dir: 'desc' };
      if (prev.dir === 'desc') return { key, dir: 'asc' };
      if (prev.dir === 'asc') return { key, dir: null };
      return { key, dir: 'desc' };
    });
  }

  /**
   * Move a row to the top of the watchlist.
   *
   * The server bumps `added_at`, but the table sorts by the change
   * percentage by default — the row would not appear to move. Switching
   * the sort back to the watchlist order makes the move visible.
   */
  function handleMoveTop(row: EnrichedRow) {
    setSort({ key: null, dir: null });
    onMoveTop(row);
  }

  const sortedRows = useMemo(() => {
    if (!sort.dir || !sortColumn) return rows;
    const dir = sort.dir === 'asc' ? 1 : -1;
    return [...rows].sort((a, b) => {
      const av = columnSortValue(sortColumn, a, metrics);
      const bv = columnSortValue(sortColumn, b, metrics);
      if (av == null && bv == null) return 0;
      if (av == null) return 1; // nulls last
      if (bv == null) return -1;
      if (typeof av === 'number' && typeof bv === 'number') {
        return (av - bv) * dir;
      }
      return String(av).localeCompare(String(bv)) * dir;
    });
  }, [rows, metrics, sort, sortColumn]);

  /** Grid track list — the symbol column is wider than the metrics. */
  const gridTemplate = useMemo(() => {
    const tracks = columns.map((c) =>
      c.fixed ? 'minmax(220px, 2.2fr)' : (c.width ?? 'minmax(72px, 0.7fr)'),
    );
    return tracks.join(' ');
  }, [columns]);

  return (
    <div className={styles.table} data-testid="watchlist-table">
      <div
        className={styles.head}
        role="row"
        style={{ gridTemplateColumns: gridTemplate }}
      >
        {columns.map((col) => {
          const active = sort.key === col.sortKey && sort.dir != null;
          return (
            <button
              key={col.id}
              type="button"
              role="columnheader"
              data-column={col.id}
              aria-sort={
                active
                  ? sort.dir === 'asc'
                    ? 'ascending'
                    : 'descending'
                  : 'none'
              }
              className={`${styles.headCell} ${col.numeric ? styles.alignRight : ''}`}
              onClick={() => col.sortKey && toggleSort(col.sortKey)}
              data-testid={`sort-${col.id}`}
            >
              <span>{col.label}</span>
              {col.sortKey && (
                <span className={styles.sortIcon} aria-hidden="true">
                  {active ? (sort.dir === 'asc' ? '▲' : '▼') : '⇅'}
                </span>
              )}
            </button>
          );
        })}
      </div>

      {sortedRows.map((row) => {
        const tag = boardTagOf(row.code);
        const dir = rowDirection(row);

        return (
          <div
            key={row.id}
            className={styles.row}
            role="row"
            style={{ gridTemplateColumns: gridTemplate }}
            data-testid={`row-${row.code}`}
          >
            {columns.map((col) => {
              // The symbol column carries the row actions.
              if (col.fixed) {
                return (
                  <div key={col.id} className={styles.symbolCell}>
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
                      {confirmRemove === row.code ? (
                        <button
                          type="button"
                          className={`${styles.rowAction} ${styles.rowActionConfirm}`}
                          onClick={() => {
                            setConfirmRemove(null);
                            onRemove(row);
                          }}
                          onMouseLeave={() => setConfirmRemove(null)}
                          aria-label={`确认将 ${row.name} 移出自选`}
                          title="确认移出自选"
                          data-testid={`remove-confirm-${row.code}`}
                        >
                          确认
                        </button>
                      ) : (
                        <button
                          type="button"
                          className={styles.rowAction}
                          onClick={() => setConfirmRemove(row.code)}
                          aria-label={`将 ${row.name} 移出自选`}
                          title="移出自选"
                          data-testid={`remove-${row.code}`}
                        >
                          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                            <path d="M5 12h14" />
                          </svg>
                        </button>
                      )}
                      <button
                        type="button"
                        className={styles.rowAction}
                        onClick={() => handleMoveTop(row)}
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
                );
              }

              const value = columnValue(col, row, metrics);

              // Signal column — a row of pills.
              if (Array.isArray(value)) {
                return (
                  <div key={col.id} className={`${styles.cell} ${styles.signalCell}`}>
                    <span className={styles.signalList}>
                      {value.map((s) => (
                        <span
                          key={s}
                          className={`${styles.signal} ${
                            s.includes('新高') ? styles.signalUp : styles.signalDown
                          }`}
                        >
                          {s}
                        </span>
                      ))}
                    </span>
                  </div>
                );
              }

              // Limit-up count — a badge rather than a plain number.
              if (col.fmt === 'limit') {
                return (
                  <div key={col.id} className={`${styles.cell} ${styles.alignRight}`}>
                    {value == null ? (
                      <span className={styles.mutedValue}>—</span>
                    ) : (
                      <span className={styles.limitUp}>{formatColumnValue(col, value)}</span>
                    )}
                  </div>
                );
              }

              // RSI — tinted when overbought / oversold.
              if (col.fmt === 'rsi') {
                return (
                  <div key={col.id} className={`${styles.cell} ${styles.alignRight}`}>
                    {value == null ? (
                      <span className={styles.mutedValue}>—</span>
                    ) : (
                      <span
                        className={
                          (value as number) >= 70
                            ? styles.overbought
                            : (value as number) <= 30
                              ? styles.oversold
                              : undefined
                        }
                      >
                        {formatColumnValue(col, value)}
                      </span>
                    )}
                  </div>
                );
              }

              // Momentum / pct-since-added — colored by direction.
              if (col.fmt === 'pct' && col.id === 'momentum_60d') {
                return (
                  <div key={col.id} className={`${styles.cell} ${styles.alignRight}`}>
                    {value == null ? (
                      <span className={styles.mutedValue}>—</span>
                    ) : (
                      <span
                        className={
                          (value as number) > 0
                            ? styles.up
                            : (value as number) < 0
                              ? styles.down
                              : styles.mutedValue
                        }
                      >
                        {formatColumnValue(col, value)}
                      </span>
                    )}
                  </div>
                );
              }

              // Generic numeric cell — the price / pct columns follow the
              // row's overall direction; the rest stay neutral.
              const followsDirection =
                col.fmt === 'pct' || col.fmt === 'pct100' || col.fmt === 'change';

              return (
                <div key={col.id} className={`${styles.cell} ${styles.alignRight}`}>
                  {value == null ? (
                    <span className={styles.mutedValue}>—</span>
                  ) : (
                    <span
                      className={
                        followsDirection
                          ? dir > 0
                            ? styles.up
                            : dir < 0
                              ? styles.down
                              : styles.mutedValue
                          : undefined
                      }
                    >
                      {formatColumnValue(col, value)}
                    </span>
                  )}
                </div>
              );
            })}
          </div>
        );
      })}
    </div>
  );
}
