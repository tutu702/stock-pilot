/**
 * Top tab bar (All / Ungrouped / custom groups).
 *
 * Each tab shows its member count and — for the groups that have one —
 * the equal-weight average change of their members. `全部` / `未分组`
 * carry the same figures computed over their respective membership.
 */

import type { WatchlistGroup } from '../../api/watchlist';

import styles from './WatchlistGroupBar.module.css';

export interface GroupPct {
  /** Number of rows the average was computed over. */
  sampled: number;
  /** Equal-weight average change, as a fraction (0.012 = +1.2%). */
  pct: number | null;
}

export interface WatchlistGroupBarProps {
  groups: WatchlistGroup[];
  selected: string; // 'all' | 'ungrouped' | groupId
  onSelect: (id: string) => void;
  onManage: () => void;
  onClear: (id: string) => void;
  onReorder: (orderedIds: string[]) => void;
  /** Per-tab counts, keyed by 'all' | 'ungrouped' | groupId. */
  counts?: Record<string, number>;
  /** Per-tab average change, keyed by 'all' | 'ungrouped' | groupId. */
  pcts?: Record<string, GroupPct>;
}

/** Format a fraction as a signed percentage. */
function fmtPct(pct: number | null): string {
  if (pct == null) return '';
  const v = pct * 100;
  return `${v > 0 ? '+' : ''}${v.toFixed(2)}%`;
}

export function WatchlistGroupBar(props: WatchlistGroupBarProps) {
  const { counts = {}, pcts = {} } = props;

  /** Render the count + average-change suffix of one tab. */
  function suffix(key: string) {
    const count = counts[key];
    const info = pcts[key];
    return (
      <>
        {count != null && <span className={styles.count}>{count}</span>}
        {info && info.sampled > 0 && info.pct != null && (
          <span
            className={`${styles.pct} ${
              info.pct > 0 ? styles.isUp : info.pct < 0 ? styles.isDown : ''
            }`}
          >
            {fmtPct(info.pct)}
          </span>
        )}
      </>
    );
  }

  return (
    <div className={styles.bar} role="tablist" data-testid="watchlist-group-bar">
      <button
        role="tab"
        className={styles.tab}
        aria-selected={props.selected === 'all'}
        onClick={() => props.onSelect('all')}
      >
        全部
        {suffix('all')}
      </button>
      <button
        role="tab"
        className={styles.tab}
        aria-selected={props.selected === 'ungrouped'}
        onClick={() => props.onSelect('ungrouped')}
      >
        未分组
        {suffix('ungrouped')}
      </button>
      {props.groups.map((g) => (
        <button
          key={g.id}
          role="tab"
          className={styles.tab}
          aria-selected={props.selected === g.id}
          onClick={() => props.onSelect(g.id)}
          title={`${g.name} (${g.count} 只)`}
        >
          {g.color && (
            <span
              className={styles.dot}
              style={{ background: g.color }}
              aria-hidden
            />
          )}
          {g.name}
          {suffix(g.id)}
        </button>
      ))}
      <button
        type="button"
        className={styles.manage}
        onClick={props.onManage}
        aria-label="管理分组"
        title="管理分组"
        data-testid="group-bar-manage"
      >
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
          <path d="M12 11v6" />
          <path d="M9 14h6" />
        </svg>
      </button>
    </div>
  );
}
