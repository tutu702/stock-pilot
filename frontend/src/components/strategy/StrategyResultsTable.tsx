/**
 * Strategy results table — the rows a strategy matched.
 *
 * ★ The shape follows the reference (TSP's screener):
 *
 *   标的 | 策略 | 权重 | 现价 | 涨跌幅 | 成交额 | 量比 | <因子列> | 连板 | 信号
 *
 *   - **标的** — code + name on one line, with the watchlist button next to it;
 *   - **策略** — the strategies that matched (chips) — the merged view can
 *     list several, a single-strategy run lists one;
 *   - **权重** — the strategy's score for that symbol (the ranking key);
 *   - **<因子列>** — the strategy's **own scoring factors** (RSI14 /
 *     60D 动量 …). They are *not* a second set of numbers: the backend
 *     sends the values it scored with (`row.factors`), so the table and
 *     the ordering can never disagree;
 *   - **连板 / 量比** — from `daily_metrics` (the same day as the price);
 *   - **信号** — the entry signals that fired for that symbol.
 *
 * ★ A missing value shows **—**, never a zero: 量比 / 连板 / 因子值都
 *   可能真的算不出来（预热不足、日更还没跑），写成 0 就是**撒谎**。
 */

import { useMemo } from 'react';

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

/** 因子列最多显示这么多列 —— 再多表格就挤不下了。 */
const MAX_FACTOR_COLUMNS = 6;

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

function fmtNumber(value: number | null, digits = 2): string {
  return value === null ? '—' : value.toFixed(digits);
}

export default function StrategyResultsTable({
  rows,
  sources,
  strategyName,
  onAddToWatchlist,
  watchlisted,
}: StrategyResultsTableProps) {
  // ★ 因子列 = 全部行里出现过的因子 id（按首次出现的顺序）。
  //   行里的 `factors` 是**策略自己的评分因子** —— 表里显示的就是它们，
  //   不另算一套口径。
  const factorIds = useMemo(() => {
    const seen: string[] = [];
    for (const row of rows) {
      for (const id of Object.keys(row.factors ?? {})) {
        if (!seen.includes(id)) seen.push(id);
      }
    }
    return seen.slice(0, MAX_FACTOR_COLUMNS);
  }, [rows]);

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
            <th className={styles.code}>标的</th>
            <th>策略</th>
            <th className={styles.num}>权重</th>
            <th className={styles.num}>现价</th>
            <th className={styles.num}>涨跌幅</th>
            <th className={styles.num}>成交额</th>
            <th className={styles.num}>量比</th>
            {factorIds.map((id) => (
              <th key={id} className={styles.num} title={id}>
                {id.toUpperCase()}
              </th>
            ))}
            <th className={styles.num}>连板</th>
            <th>信号</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const up = (row.change_pct ?? 0) >= 0;
            const added = watchlisted?.has(row.code);
            const names = sources?.[row.code] ?? (strategyName ? [strategyName] : []);
            return (
              <tr key={row.code} data-testid={`strategy-row-${row.code}`}>
                <td className={styles.code}>
                  <span className={styles.symbolCode}>{row.code}</span>
                  <span className={styles.symbolName} title={row.reasons.join('；')}>
                    {row.name}
                  </span>
                  {onAddToWatchlist && (
                    <button
                      type="button"
                      className={styles.addButton}
                      disabled={added}
                      onClick={() => onAddToWatchlist(row.code)}
                      aria-label={added ? '已在自选' : '加入自选'}
                      data-testid={`strategy-add-${row.code}`}
                    >
                      +
                    </button>
                  )}
                </td>
                <td className={styles.sources}>
                  {names.map((name) => (
                    <span key={name} className={styles.tag}>
                      {name}
                    </span>
                  ))}
                </td>
                <td className={`${styles.num} ${styles.score}`}>
                  {row.score.toFixed(1)}
                </td>
                <td className={styles.num}>{fmtPrice(row.price)}</td>
                <td className={`${styles.num} ${up ? styles.up : styles.down}`}>
                  {fmtPct(row.change_pct)}
                </td>
                <td className={styles.num}>{fmtAmount(row.amount)}</td>
                <td className={styles.num}>{fmtNumber(row.vol_ratio ?? null)}</td>
                {factorIds.map((id) => {
                  const value = row.factors?.[id] ?? null;
                  return (
                    <td
                      key={id}
                      className={
                        styles.num + (value === null || value === undefined ? '' : ' ' + styles.factor)
                      }
                    >
                      {value === null || value === undefined ? '—' : value.toFixed(2)}
                    </td>
                  );
                })}
                <td className={styles.num}>
                  {row.limit_ups === null || row.limit_ups === undefined ? (
                    '—'
                  ) : row.limit_ups > 0 ? (
                    <span className={styles.limitUp}>{row.limit_ups}</span>
                  ) : (
                    '0'
                  )}
                </td>
                <td className={styles.signals}>
                  {(row.signals ?? []).map((signal) => (
                    <span key={signal} className={styles.signalTag}>
                      {signal}
                    </span>
                  ))}
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
