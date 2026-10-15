/**
 * Single-stock add dialog: search + target group selection.
 */

import { useState } from 'react';

import { instrumentsApi } from '../../api/instruments';
import { useQuery } from '@tanstack/react-query';

import type { WatchlistGroup } from '../../api/watchlist';
import { useAdd } from '../../lib/useSharedMutations';

export interface WatchlistAddDialogProps {
  groups: WatchlistGroup[];
  onClose: () => void;
  onAdded: () => void;
}

export function WatchlistAddDialog({ groups, onClose, onAdded }: WatchlistAddDialogProps) {
  const [q, setQ] = useState('');
  const [groupIds, setGroupIds] = useState<string[]>([]);
  const search = useQuery({
    queryKey: ['instrument-search', q, 'stock,etf,index'],
    queryFn: () => instrumentsApi.search(q, 20, 'stock,etf,index'),
    enabled: q.length > 0,
    staleTime: 30_000,
  });
  const add = useAdd();

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" role="dialog" aria-label="添加自选" onClick={(e) => e.stopPropagation()}>
        <header className="modal-header">
          <h3>添加自选</h3>
          <button type="button" onClick={onClose} aria-label="关闭">✕</button>
        </header>

        <input
          type="search"
          autoFocus
          placeholder="代码 / 名称 / 拼音"
          value={q}
          onChange={(e) => setQ(e.target.value)}
        />

        <select
          multiple
          value={groupIds}
          onChange={(e) => {
            const opts = Array.from(e.target.selectedOptions).map((o) => o.value);
            setGroupIds(opts);
          }}
          aria-label="选择分组(可多选)"
        >
          {groups.map((g) => (
            <option key={g.id} value={g.id}>{g.name}</option>
          ))}
        </select>

        <ul className="search-results">
          {(search.data?.results ?? []).map((hit) => (
            <li key={hit.code}>
              <button
                type="button"
                onClick={() =>
                  add.mutate(
                    { code: hit.code, group_ids: groupIds.length ? groupIds : undefined },
                    { onSuccess: onAdded },
                  )
                }
                disabled={add.isPending}
              >
                <span className="mono">{hit.code}</span>
                <span>{hit.name}</span>
                <span className="muted">{hit.symbol}</span>
              </button>
            </li>
          ))}
          {q.length > 0 && (search.data?.results ?? []).length === 0 && !search.isLoading && (
            <li className="muted">无匹配结果</li>
          )}
        </ul>
      </div>
    </div>
  );
}
