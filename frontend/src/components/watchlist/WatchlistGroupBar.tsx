/**
 * Top tab bar (All / Ungrouped / custom groups) + drag reorder hook + manage button + clear.
 */

import type { WatchlistGroup } from '../../api/watchlist';

export interface WatchlistGroupBarProps {
  groups: WatchlistGroup[];
  selected: string; // 'all' | 'ungrouped' | groupId
  onSelect: (id: string) => void;
  onManage: () => void;
  onClear: (id: string) => void;
  onReorder: (orderedIds: string[]) => void;
}

export function WatchlistGroupBar(props: WatchlistGroupBarProps) {
  return (
    <div className="watchlist-group-bar" role="tablist" data-testid="watchlist-group-bar">
      <button
        role="tab"
        aria-selected={props.selected === 'all'}
        onClick={() => props.onSelect('all')}
      >
        全部
      </button>
      <button
        role="tab"
        aria-selected={props.selected === 'ungrouped'}
        onClick={() => props.onSelect('ungrouped')}
      >
        未分组
      </button>
      {props.groups.map((g) => (
        <button
          key={g.id}
          role="tab"
          aria-selected={props.selected === g.id}
          onClick={() => props.onSelect(g.id)}
          title={`${g.name} (${g.count} 只)`}
        >
          {g.color && (
            <span
              className="watchlist-group-dot"
              style={{ background: g.color }}
              aria-hidden
            />
          )}
          {g.name}
          <span className="watchlist-group-count">{g.count}</span>
        </button>
      ))}
      <button type="button" onClick={props.onManage}>
        管理
      </button>
    </div>
  );
}
