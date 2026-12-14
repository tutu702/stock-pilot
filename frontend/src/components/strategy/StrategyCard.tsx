/**
 * Strategy card — one strategy on the strategy page.
 *
 * Shows the strategy name, the number of matches and the actions the
 * user can take. Before the first run the count is unknown, so the card
 * shows a 「待计算」 hint instead of a misleading zero.
 */

import styles from './StrategyCard.module.css';

export interface StrategyCardProps {
  id: string;
  name: string;
  description?: string;
  /** The number of matches — `null` when the strategy has not run yet. */
  total: number | null;
  /**
   * The trading day that count was computed on.
   *
   * ★ 每个策略**各自最近一次**的日期可能不同（摘要按策略取最新，
   *   不是全体最新的一天）—— 不标出来就分不清「239 只是哪天的」。
   */
  tradeDate?: string | null;
  /** The strategy is currently being computed. */
  running?: boolean;
  /** The card is the selected one. */
  active?: boolean;
  onSelect: (id: string) => void;
  onSettings: (id: string) => void;
}

export default function StrategyCard({
  id,
  name,
  description,
  total,
  tradeDate = null,
  running = false,
  active = false,
  onSelect,
  onSettings,
}: StrategyCardProps) {
  return (
    <article
      className={`${styles.card}${active ? ` ${styles.active}` : ''}`}
      data-testid={`strategy-card-${id}`}
    >
      <button
        type="button"
        className={styles.main}
        onClick={() => onSelect(id)}
        data-testid={`strategy-select-${id}`}
      >
        <h3 className={styles.name}>{name}</h3>
        {description && <p className={styles.desc}>{description}</p>}
        <div className={styles.count}>
          {running ? (
            <span className={styles.pending} data-testid={`strategy-running-${id}`}>
              计算中…
            </span>
          ) : total === null ? (
            <span className={styles.pending} data-testid={`strategy-awaiting-${id}`}>
              待计算
            </span>
          ) : (
            <>
              <span className={styles.total} data-testid={`strategy-total-${id}`}>
                {total} 只
              </span>
              {tradeDate && (
                <span className={styles.date} data-testid={`strategy-date-${id}`}>
                  {tradeDate}
                </span>
              )}
            </>
          )}
        </div>
      </button>
      <button
        type="button"
        className={styles.settings}
        onClick={() => onSettings(id)}
        data-testid={`strategy-settings-${id}`}
        aria-label={`设置 ${name}`}
      >
        设置
      </button>
    </article>
  );
}
