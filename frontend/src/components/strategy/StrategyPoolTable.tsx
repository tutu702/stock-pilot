/**
 * The strategy pool table (P08).
 *
 * One row per strategy: name, kind, tags, author, stars, when it last ran
 * and the actions the user may take on it.
 */

import { useNavigate } from 'react-router-dom';

import type { PoolStrategy } from '../../api/strategies';

import styles from './StrategyPoolTable.module.css';

export interface StrategyPoolTableProps {
  strategies: PoolStrategy[];
  /** Run the strategy and show its hits. */
  onRun: (id: string) => void;
  /** Star / unstar the strategy. */
  onToggleStar: (strategy: PoolStrategy) => void;
  /** Copy the strategy into a new one. */
  onDuplicate: (id: string) => void;
  /** Delete a strategy the user owns. */
  onDelete: (strategy: PoolStrategy) => void;
}

function formatTime(iso: string | null): string {
  if (!iso) return '从未运行';
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return '—';
  const diff = Date.now() - t;
  const min = Math.round(diff / 60_000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  const hr = Math.round(min / 60);
  if (hr < 24) return `${hr} 小时前`;
  const day = Math.round(hr / 24);
  if (day < 30) return `${day} 天前`;
  return new Date(iso).toLocaleDateString('zh-CN');
}

export default function StrategyPoolTable({
  strategies,
  onRun,
  onToggleStar,
  onDuplicate,
  onDelete,
}: StrategyPoolTableProps) {
  const navigate = useNavigate();

  if (strategies.length === 0) {
    return (
      <div className={styles.empty} data-testid="strategy-pool-empty">
        没有符合条件的策略
      </div>
    );
  }

  return (
    <div className={styles.wrap}>
      <table className={styles.table} data-testid="strategy-pool-table">
        <thead>
          <tr>
            <th>策略名</th>
            <th>类型</th>
            <th>标签</th>
            <th>作者</th>
            <th className={styles.num}>收藏</th>
            <th>最近运行</th>
            <th className={styles.actions}>操作</th>
          </tr>
        </thead>
        <tbody>
          {strategies.map((strategy) => (
            <tr key={strategy.id} data-testid={`strategy-pool-row-${strategy.id}`}>
              <td>
                <button
                  type="button"
                  className={styles.name}
                  onClick={() => navigate(`/strategies/${strategy.id}`)}
                  data-testid={`strategy-pool-name-${strategy.id}`}
                >
                  {strategy.name}
                </button>
                {strategy.description && (
                  <p className={styles.desc}>{strategy.description}</p>
                )}
              </td>
              <td>
                <span className={styles.category}>{strategy.category_label}</span>
              </td>
              <td>
                {strategy.tags.length === 0 ? (
                  <span className={styles.muted}>—</span>
                ) : (
                  <span className={styles.tags}>
                    {strategy.tags.map((tag) => (
                      <span key={tag} className={styles.tag}>
                        {tag}
                      </span>
                    ))}
                  </span>
                )}
              </td>
              <td className={styles.muted}>{strategy.author}</td>
              <td className={styles.num}>
                <button
                  type="button"
                  className={`${styles.star}${strategy.starred ? ` ${styles.starred}` : ''}`}
                  onClick={() => onToggleStar(strategy)}
                  aria-label={strategy.starred ? '取消收藏' : '收藏'}
                  data-testid={`strategy-star-${strategy.id}`}
                >
                  ★ {strategy.star_count}
                </button>
              </td>
              <td className={styles.muted}>{formatTime(strategy.last_run_at)}</td>
              <td className={styles.actions}>
                <button
                  type="button"
                  className={styles.action}
                  onClick={() => onRun(strategy.id)}
                  data-testid={`strategy-run-${strategy.id}`}
                >
                  选股
                </button>
                <button
                  type="button"
                  className={styles.action}
                  onClick={() => navigate(`/strategies/${strategy.id}`)}
                  data-testid={`strategy-view-${strategy.id}`}
                >
                  查看
                </button>
                {strategy.can_edit && (
                  <button
                    type="button"
                    className={styles.action}
                    onClick={() => navigate(`/strategies/${strategy.id}?mode=edit`)}
                    data-testid={`strategy-edit-${strategy.id}`}
                  >
                    编辑
                  </button>
                )}
                <button
                  type="button"
                  className={styles.action}
                  onClick={() => navigate(`/backtest?strategy=${strategy.id}`)}
                  data-testid={`strategy-backtest-${strategy.id}`}
                >
                  回测
                </button>
                <button
                  type="button"
                  className={styles.action}
                  onClick={() => onDuplicate(strategy.id)}
                  data-testid={`strategy-duplicate-${strategy.id}`}
                >
                  复制
                </button>
                {strategy.can_edit && (
                  <button
                    type="button"
                    className={`${styles.action} ${styles.danger}`}
                    onClick={() => onDelete(strategy)}
                    data-testid={`strategy-delete-${strategy.id}`}
                  >
                    删除
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
