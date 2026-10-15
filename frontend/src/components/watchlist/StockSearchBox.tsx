/**
 * Search box, backed by `instrumentsApi.search` three-layer matching.
 *
 *   onPick(hit)        — fired when the user clicks the stock row
 *                        (opens the quote preview).
 *   onAdd(hit)         — fired when the user clicks the trailing `+`
 *                        button. Optional; when omitted the trailing
 *                        slot is hidden entirely.
 *   watchedCodes       — set of stock codes already in the user's
 *                        watchlist. When the hit's code is in this set
 *                        the trailing slot renders a non-interactive
 *                        `✓` (already-added indicator).
 *
 * Trailing action icons on every row:
 *   ↗ — opens the full /stocks/:code detail page (always shown).
 *   ＋ / ✓ — add / already-added (per onAdd + watchedCodes).
 */

import { useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';

import { instrumentsApi, type InstrumentHit } from '../../api/instruments';

export interface StockSearchBoxProps {
  onPick: (hit: InstrumentHit) => void;
  onAdd?: (hit: InstrumentHit) => void;
  watchedCodes?: Set<string>;
  assetTypes?: 'stock,etf,index' | 'stock,etf' | 'stock';
  placeholder?: string;
  testId?: string;
}

/**
 * `symbol` carries the market prefix (`SH600519` / `SZ000636` / `BJ830123`).
 * For display we want `600519.SH / 000636.SZ / 830123.BJ` so the suffix
 * is visible to the user.
 */
function formatSymbol(symbol: string): string {
  const m = symbol.match(/^(SH|SZ|BJ)(\d+)$/);
  if (m) return `${m[2]}.${m[1]}`;
  return symbol;
}

export function StockSearchBox({
  onPick,
  onAdd,
  watchedCodes,
  assetTypes = 'stock,etf,index',
  placeholder = '代码 / 名称 / 拼音',
  testId = 'stock-search',
}: StockSearchBoxProps) {
  const [q, setQ] = useState('');
  const navigate = useNavigate();
  const search = useQuery({
    queryKey: ['instrument-search', q, assetTypes],
    queryFn: () => instrumentsApi.search(q, 20, assetTypes),
    enabled: q.trim().length > 0,
    staleTime: 30_000,
  });

  return (
    <div className="stock-search-box" data-testid={testId}>
      <input
        type="search"
        placeholder={placeholder}
        value={q}
        onChange={(e) => setQ(e.target.value)}
      />
      {q.trim().length > 0 && (
        <ul className="stock-search-results">
          {(search.data?.results ?? []).map((hit) => {
            const inWatchlist = watchedCodes?.has(hit.code) ?? false;
            return (
              <li key={hit.code}>
                <button
                  type="button"
                  className="stock-search-row"
                  onClick={() => onPick(hit)}
                  data-testid={`stock-search-row-${hit.code}`}
                >
                  <span className="mono stock-search-code">
                    {formatSymbol(hit.symbol)}
                  </span>
                  <span className="stock-search-name">{hit.name}</span>
                </button>
                <button
                  type="button"
                  className="stock-search-open"
                  onClick={() => navigate(`/stocks/${hit.code}`)}
                  aria-label={`打开 ${hit.name} 完整详情页`}
                  title="查看完整详情"
                  data-testid={`stock-search-open-${hit.code}`}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M14 4h6v6" />
                    <path d="M10 14L20 4" />
                    <path d="M20 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1h5" />
                  </svg>
                </button>
                {(onAdd || inWatchlist) && (
                  inWatchlist ? (
                    <span
                      className="stock-search-added"
                      aria-label={`${hit.name} 已在自选`}
                      title="已在自选"
                      data-testid={`stock-search-added-${hit.code}`}
                    >
                      ✓
                    </span>
                  ) : (
                    <button
                      type="button"
                      className="stock-search-add"
                      onClick={() => onAdd!(hit)}
                      aria-label={`添加 ${hit.name} 到自选`}
                      title="添加到自选"
                      data-testid={`stock-search-add-${hit.code}`}
                    >
                      ＋
                    </button>
                  )
                )}
              </li>
            );
          })}
          {search.data?.results.length === 0 && (
            <li className="muted">无匹配</li>
          )}
        </ul>
      )}
    </div>
  );
}
