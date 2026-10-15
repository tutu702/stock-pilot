/**
 * Card grid + viewport-aware virtualization:
 *   - `cardColumns` adapts to viewport width: 2-6 columns.
 *   - `useVirtualRows` returns the currently visible row indices.
 *   - 300ms debounce → `qc.invalidateQueries(['watchlist', 'minute-batch', visibleSymbols])`.
 *   - Indices (`asset_type==='index'`) are filtered out to avoid pointless minute-batch requests.
 *
 * Does not depend on `@tanstack/react-virtual`; the scroll-based virtualization
 * is implemented in `lib/useVirtualRows.ts`.
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import { useQueryClient } from '@tanstack/react-query';

import type { EnrichedRow } from '../../api/watchlist';
import { QK } from '../../lib/queryKeys';
import { useVirtualRows } from '../../lib/useVirtualRows';
import { StockCard } from './StockCard';

export interface StockCardGridProps {
  rows: EnrichedRow[];
  cardSize?: number;
  onPreview: (r: EnrichedRow) => void;
  onStar: (r: EnrichedRow) => void;
  onRemove: (r: EnrichedRow) => void;
}

function getCardColumns(viewportWidth: number): number {
  if (viewportWidth < 480) return 2;
  if (viewportWidth < 768) return 3;
  if (viewportWidth < 1024) return 4;
  if (viewportWidth < 1440) return 5;
  return 6;
}

export function StockCardGrid({
  rows,
  cardSize = 180,
  onPreview,
  onStar,
  onRemove,
}: StockCardGridProps) {
  const qc = useQueryClient();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const innerRef = useRef<HTMLDivElement | null>(null);

  // Viewport width → column count
  const cardColumns = useCardColumns(containerRef);

  // Filter out indices (no local minute-K data)
  const eligibleRows = useMemo(
    () => rows.filter((r) => r.asset_type !== 'index'),
    [rows],
  );

  const rowCount = Math.ceil(eligibleRows.length / cardColumns);
  const visibleRowIndices = useVirtualRows({
    ref: containerRef,
    count: rowCount,
    rowHeight: cardSize,
    overscan: 5,
  });

  // Viewport awareness: visible symbols → debounce → invalidate minute batch
  const lastKeyRef = useRef<string>('');
  useEffect(() => {
    if (visibleRowIndices.length === 0) return;
    const visibleSymbols: string[] = [];
    for (const rowIdx of visibleRowIndices) {
      const start = rowIdx * cardColumns;
      const end = Math.min(start + cardColumns, eligibleRows.length);
      for (let i = start; i < end; i++) {
        const r = eligibleRows[i];
        if (r && r.asset_type !== 'index') visibleSymbols.push(r.symbol);
      }
    }
    const key = visibleSymbols.slice().sort().join(',');
    if (key === lastKeyRef.current) return;
    lastKeyRef.current = key;

    const timer = setTimeout(() => {
      qc.invalidateQueries({
        queryKey: QK.minuteBatch(visibleSymbols),
        exact: false,
      });
    }, 300);
    return () => clearTimeout(timer);
  }, [visibleRowIndices, eligibleRows, cardColumns, qc]);

  return (
    <div
      ref={containerRef}
      className="stock-card-grid-virtual"
      style={{
        height: '70vh',
        overflowY: 'auto',
      }}
      data-testid="stock-card-grid"
    >
      <div
        ref={innerRef}
        style={{
          position: 'relative',
          height: `${rowCount * cardSize}px`,
        }}
      >
        {visibleRowIndices.map((rowIdx) => {
          const start = rowIdx * cardColumns;
          const end = Math.min(start + cardColumns, eligibleRows.length);
          const rowCards = eligibleRows.slice(start, end);
          return (
            <div
              key={rowIdx}
              style={{
                position: 'absolute',
                top: `${rowIdx * cardSize}px`,
                left: 0,
                right: 0,
                height: `${cardSize}px`,
                display: 'grid',
                gridTemplateColumns: `repeat(${cardColumns}, 1fr)`,
                gap: 'var(--space-3)',
                padding: '0 var(--space-3)',
              }}
            >
              {rowCards.map((row) => (
                <StockCard
                  key={row.id}
                  row={row}
                  onPreview={() => onPreview(row)}
                  onToggleStar={() => onStar(row)}
                  onRemove={() => onRemove(row)}
                />
              ))}
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** Viewport width → column count (uses container clientWidth, fallback 1024). */
function useCardColumns(
  ref: React.RefObject<HTMLElement | null>,
): number {
  const fallback = getCardColumns(typeof window === 'undefined' ? 1024 : window.innerWidth);
  const [cols, setCols] = useState(fallback);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    function read() {
      setCols(getCardColumns(window.innerWidth));
    }
    read();
    window.addEventListener('resize', read);
    return () => window.removeEventListener('resize', read);
  }, [ref]);
  return cols;
}
