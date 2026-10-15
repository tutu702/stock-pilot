/**
 * Full-page grouped-cards view: bucket by `group_ids`, sort each bucket by
 * pct descending. With multi-group coexistence, the same row appears in
 * every group bucket it belongs to.
 */

import type { EnrichedRow, WatchlistGroup } from '../../api/watchlist';
import { computeGroupPcts } from '../../lib/watchlistGroupStats';
import { StockCard } from './StockCard';

export interface WatchlistGroupCardsProps {
  rows: EnrichedRow[];
  groups: WatchlistGroup[];
  onPreview: (r: EnrichedRow) => void;
  onStar: (r: EnrichedRow) => void;
  onRemove: (r: EnrichedRow) => void;
}

export function WatchlistGroupCards({
  rows,
  groups,
  onPreview,
  onStar,
  onRemove,
}: WatchlistGroupCardsProps) {
  const stats = computeGroupPcts(rows);

  return (
    <div className="watchlist-group-cards" data-testid="watchlist-group-cards">
      {groups.length === 0 && (
        <div className="muted watchlist-group-empty">暂无分组</div>
      )}
      {groups.map((g) => {
        const bucket = rows
          .filter((r) => r.group_ids.includes(g.id))
          .sort((a, b) => (b.rt_pct ?? 0) - (a.rt_pct ?? 0));
        const info = stats[g.id];
        return (
          <section key={g.id} className="watchlist-group-section">
            <header className="watchlist-group-section-header">
              <h3 className="watchlist-group-section-title">
                {g.color && (
                  <span
                    className="watchlist-group-dot"
                    style={{ background: g.color }}
                    aria-hidden
                  />
                )}
                {g.name}{' '}
                <span className="muted">({bucket.length})</span>
              </h3>
              {info && info.sampled > 0 && (
                <span
                  className={`watchlist-group-section-avg ${
                    (info.pct ?? 0) >= 0 ? 'up' : 'down'
                  }`}
                >
                  等权 {(info.pct ?? 0) * 100 >= 0 ? '+' : ''}
                  {((info.pct ?? 0) * 100).toFixed(2)}%
                </span>
              )}
            </header>
            {bucket.length === 0 ? (
              <div className="muted watchlist-group-empty">该分组暂无标的</div>
            ) : (
              <div className="watchlist-group-card-grid">
                {bucket.map((row) => (
                  <StockCard
                    key={row.id}
                    row={row}
                    onPreview={() => onPreview(row)}
                    onToggleStar={() => onStar(row)}
                    onRemove={() => onRemove(row)}
                  />
                ))}
              </div>
            )}
          </section>
        );
      })}
    </div>
  );
}
