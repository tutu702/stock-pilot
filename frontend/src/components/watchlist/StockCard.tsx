/**
 * Card view cell: name/price/pct (applies the A-share red-up / green-down convention).
 */

import type { EnrichedRow } from '../../api/watchlist';
import { RealtimeDot } from './RealtimeDot';

export interface StockCardProps {
  row: EnrichedRow;
  onPreview: () => void;
  onToggleStar: () => void;
  onRemove: () => void;
}

export function StockCard({ row, onPreview, onToggleStar, onRemove }: StockCardProps) {
  const price = row.rt_price ?? row.close ?? null;
  const pct = row.rt_pct ?? row.change_pct ?? null;
  const isUp = (pct ?? 0) >= 0;

  return (
    <div className={`stock-card ${isUp ? 'up' : 'down'}`} data-testid={`stock-card-${row.code}`}>
      <div className="stock-card-header">
        <div>
          <div className="stock-card-name">{row.name}</div>
          <div className="muted stock-card-code">{row.code}</div>
        </div>
        <RealtimeDot active={row.starred} />
      </div>
      <button type="button" className="stock-card-body" onClick={onPreview}>
        <div className="stock-card-price">
          {price == null ? '—' : price.toFixed(2)}
        </div>
        <div className={`stock-card-pct ${isUp ? 'up' : 'down'}`}>
          {pct == null ? '—' : `${(pct * 100).toFixed(2)}%`}
        </div>
      </button>
      <div className="stock-card-actions">
        <button type="button" onClick={onToggleStar} aria-pressed={row.starred}>
          {row.starred ? '★' : '☆'}
        </button>
        <button type="button" onClick={onRemove} aria-label="移除">
          ✕
        </button>
      </div>
    </div>
  );
}
