/**
 * Strategy results table — the rows a strategy matched.
 *
 * In the merged view the table also shows which strategies matched a
 * symbol, so the user can tell why a row is in the list.
 */

import type { StrategyRow } from '../../api/strategies';

import styles from './StrategyResultsTable.module.css';

export interface StrategyResultsTableProps {
  rows: StrategyRow[];
  /** Strategy names per symbol — only set in the merged view. */
  sources?: Record<string, string[]>;
  /** The strategy that produced the rows. */
  strategyName?: string;
  /** Add a symbol to the watchlist. */
  onAddToWatchlist?: (code: string) => void;
  /** The symbols already in the watchlist. */
  watchlisted?: Set<string>;
}

function fmtPrice(value: number | null): string {
  return value === null ? '—' : value.toFixed(2);
}

function fmtPct(value: number | null): string {
  if (value === null) return '—';
  return `${value >= 0 ? '+' : ''}${value.toFixed(2)}%`;
}

function fmtAmount(value: number | null): string {
  if (value === null) return '—';
  if (value >= 1e8) return `${(value / 1e8).toFixed(2)} 亿`;
  if (value >= 1e4) return `${(value / 1e4).toFixed(1)} 万`;
  return value.toFixed(0);
}

function fmtCap(value: number | null): string {
  if (value === null) return '—';
  if (value >= 1e8) return `${(value / 1e8).toFixed(1)} 亿`;
  return value.toFixed(0);
}

export default function StrategyResultsTable({
  rows,
  sources,
  strategyName,
  onAddToWatchlist,
  watchlisted,
}: StrategyResultsTableProps) {
  if (rows.length === 0) {
    return (
      <div className={styles.empty} data-testid="strategy-results-empty">
        没有符合条件的标的
      </div>
    );
  }

  return (
    <div className={styles.wrap}>
      <table className={styles.table} data-testid="strategy-results-table">
        <thead>
          <tr>
            <th className={styles.code}>代码</th>
            <th>名称</th>
            <th className={styles.num}>现价</th>
            <th className={styles.num}>涨跌幅</th>
            <th className={styles.num}>评分</th>
            <th className={styles.num}>成交额</th>
            <th className={styles.num}>换手率</th>
            <th className={styles.num}>总市值</th>
            {sources && <th>命中来源</th>}
            <th />
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const up = (row.change_pct ?? 0) >= 0;
            const added = watchlisted?.has(row.code);
            return (
              <tr key={row.code} data-testid={`strategy-row-${row.code}`}>
                <td className={styles.code}>{row.code}</td>
                <td title={row.reasons.join('；')}>{row.name}</td>
                <td className={styles.num}>{fmtPrice(row.price)}</td>
                <td className={`${styles.num} ${up ? styles.up : styles.down}`}>
                  {fmtPct(row.change_pct)}
                </td>
                <td className={`${styles.num} ${styles.score}`}>
                  {row.score.toFixed(1)}
                </td>
                <td className={styles.num}>{fmtAmount(row.amount)}</td>
                <td className={styles.num}>
                  {row.turnover_pct === null ? '—' : `${row.turnover_pct.toFixed(2)}%`}
                </td>
                <td className={styles.num}>{fmtCap(row.market_cap)}</td>
                {sources && (
                  <td className={styles.sources}>
                    {(sources[row.code] ?? []).join('、') || strategyName}
                  </td>
                )}
                <td className={styles.action}>
                  {onAddToWatchlist && (
                    <button
                      type="button"
                      className={styles.addButton}
                      disabled={added}
                      onClick={() => onAddToWatchlist(row.code)}
                      data-testid={`strategy-add-${row.code}`}
                    >
                      {added ? '已自选' : '+ 自选'}
                    </button>
                  )}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
