/**
 * Dropdown menu to pick a target group (used when adding a stock).
 */

import type { WatchlistGroup } from '../../api/watchlist';

export interface WatchlistGroupMenuProps {
  groups: WatchlistGroup[];
  onPick: (gid: string | null) => void;
  onCreate: () => void;
}

export function WatchlistGroupMenu({ groups, onPick, onCreate }: WatchlistGroupMenuProps) {
  return (
    <div className="watchlist-group-menu" data-testid="watchlist-group-menu">
      <button type="button" onClick={() => onPick(null)}>
        不分组
      </button>
      {groups.map((g) => (
        <button
          key={g.id}
          type="button"
          onClick={() => onPick(g.id)}
          title={g.color ?? undefined}
        >
          {g.color && (
            <span
              className="watchlist-group-dot"
              style={{ background: g.color }}
              aria-hidden
            />
          )}
          {g.name}
        </button>
      ))}
      <button type="button" className="watchlist-group-menu-new" onClick={onCreate}>
        + 新建分组
      </button>
    </div>
  );
}
