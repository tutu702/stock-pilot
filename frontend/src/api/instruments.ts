/**
 * Instrument three-layer matching search API typed wrappers.
 *
 *   GET /instruments/search?q=&limit=&asset_types=stock,etf,index
 *     → { results: { symbol, name, code, asset_type }[] }
 *
 * Three matching layers: ① code/symbol prefix → ② pinyin first-letter (only
 * triggered for pure ASCII input) → ③ contains.
 */

import { api } from './client';

export interface InstrumentHit {
  symbol: string;
  name: string;
  code: string;
  asset_type?: string;
}

export const instrumentsApi = {
  search: (
    q: string,
    limit = 20,
    assetTypes?: 'stock,etf,index' | 'stock,etf' | 'stock' | string,
  ) => {
    const params = new URLSearchParams({ q, limit: String(limit) });
    if (assetTypes) params.set('asset_types', assetTypes);
    return api.get<{ results: InstrumentHit[] }>(
      `/instruments/search?${params.toString()}`,
    );
  },
};
