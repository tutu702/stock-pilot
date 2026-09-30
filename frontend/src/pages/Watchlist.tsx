/**
 * Watchlist (P06) — Issue #21.
 *
 * Sections:
 *   - Toolbar: search (debounced) + group filter + sort dropdown + batch actions
 *   - Add modal: search-by-code-or-name, then POST /watchlist
 *   - Row: checkbox / code / name / price (live) / ★ toggle / delete
 *   - Footer: "导出 CSV" (UTF-8 BOM via the backend's export endpoint)
 *
 * Live prices: each row subscribes to `useQuote(code)` so updates from the
 * Issue #6 sampler propagate to every visible row in <200ms without
 * touching the network.
 */

import { useEffect, useMemo, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import {
  AddWatchlistRequest,
  exportWatchlistCsv,
  watchlistApi,
  WatchlistGroup,
  WatchlistItem,
} from '../api/watchlist';
import { stocksApi } from '../api/stocks';
import { QuoteNumber } from '../components/QuoteNumber';
import { useQuote } from '../hooks/useQuote';
import styles from './Watchlist.module.css';

type SortKey = 'code' | 'name' | 'change_pct' | 'added_at';

export default function WatchlistPage() {
  const queryClient = useQueryClient();
  const [search, setSearch] = useState('');
  const [debouncedSearch, setDebouncedSearch] = useState('');
  const [groupFilter, setGroupFilter] = useState<string>('all');
  const [sort, setSort] = useState<{ key: SortKey; dir: 'asc' | 'desc' }>({
    key: 'added_at',
    dir: 'desc',
  });
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [showAdd, setShowAdd] = useState(false);

  // Debounce search so we're not filtering on every keystroke.
  useEffect(() => {
    const t = setTimeout(() => setDebouncedSearch(search), 250);
    return () => clearTimeout(t);
  }, [search]);

  const list = useQuery({
    queryKey: ['watchlist'],
    queryFn: watchlistApi.list,
    // 8s — list membership doesn't move that fast, and per-row live
    // prices come from useQuote (Issue #21 AC) on a tighter cadence.
    refetchInterval: 8000,
  });
  const groups = useQuery({
    queryKey: ['watchlist', 'groups'],
    queryFn: watchlistApi.groups,
  });

  const remove = useMutation({
    mutationFn: (ids: string[]) => watchlistApi.batchDelete(ids),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['watchlist'] }),
  });
  const patch = useMutation({
    mutationFn: ({ id, body }: { id: string; body: { starred?: boolean; group_id?: string | null } }) =>
      watchlistApi.patch(id, body),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['watchlist'] }),
  });
  const move = useMutation({
    mutationFn: ({ ids, groupId }: { ids: string[]; groupId: string | null }) =>
      Promise.all(ids.map((id) => watchlistApi.patch(id, { group_id: groupId }))),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['watchlist'] }),
  });

  const visibleItems = useMemo(() => {
    return filterWatchlist(
      list.data?.items ?? [],
      debouncedSearch,
      groupFilter,
      sort.key,
      sort.dir,
    );
  }, [list.data, debouncedSearch, groupFilter, sort]);

  function toggleSelect(id: string) {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleSelectAll() {
    setSelected((prev) => {
      if (visibleItems.every((it) => prev.has(it.id))) {
        return new Set();
      }
      return new Set(visibleItems.map((it) => it.id));
    });
  }

  function batchDelete() {
    if (!selected.size) return;
    remove.mutate([...selected]);
    setSelected(new Set());
  }

  function batchMove(groupId: string | null) {
    if (!selected.size) return;
    move.mutate({ ids: [...selected], groupId });
  }

  async function exportCsv() {
    try {
      const url = await exportWatchlistCsv();
      const a = document.createElement('a');
      a.href = url;
      a.download = `watchlist-${new Date().toISOString().slice(0, 10)}.csv`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) {
      // Toast in real life; in tests this hits the catch path.
      console.error('csv export failed', e);
    }
  }

  return (
    <div className={styles.page}>
      <header className={styles.header}>
        <h1 className={styles.title}>自选股</h1>
        <div className={styles.headerActions}>
          <button type="button" onClick={exportCsv} className={styles.btnGhost}>
            导出 CSV
          </button>
          <button type="button" onClick={() => setShowAdd(true)} className={styles.btnPrimary}>
            + 添加
          </button>
        </div>
      </header>

      <div className={styles.toolbar}>
        <input
          type="search"
          className={styles.search}
          placeholder="搜索代码 / 名称"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          aria-label="搜索自选股"
        />
        <select
          className={styles.select}
          value={groupFilter}
          onChange={(e) => setGroupFilter(e.target.value)}
          aria-label="分组筛选"
        >
          <option value="all">全部分组</option>
          {(groups.data?.items ?? []).map((g) => (
            <option key={g.id} value={g.id}>{g.name}</option>
          ))}
        </select>
        <select
          className={styles.select}
          value={`${sort.key}:${sort.dir}`}
          onChange={(e) => {
            const [key, dir] = e.target.value.split(':') as [SortKey, 'asc' | 'desc'];
            setSort({ key, dir });
          }}
          aria-label="排序"
        >
          <option value="added_at:desc">最近添加 ↓</option>
          <option value="added_at:asc">最近添加 ↑</option>
          <option value="code:asc">代码 A→Z</option>
          <option value="name:asc">名称 A→Z</option>
          <option value="change_pct:desc">涨跌幅 ↓</option>
          <option value="change_pct:asc">涨跌幅 ↑</option>
        </select>
      </div>

      {selected.size > 0 && (
        <div className={styles.batchBar} role="region" aria-label="批量操作">
          <span>已选 {selected.size} 只</span>
          <button type="button" onClick={batchDelete} className={styles.btnDanger}>
            删除
          </button>
          <select
            onChange={(e) => {
              if (e.target.value) batchMove(e.target.value === '__null__' ? null : e.target.value);
              e.target.value = '';
            }}
            className={styles.select}
            defaultValue=""
            aria-label="移动到分组"
          >
            <option value="" disabled>移动到分组…</option>
            <option value="__null__">未分组</option>
            {(groups.data?.items ?? []).map((g) => (
              <option key={g.id} value={g.id}>{g.name}</option>
            ))}
          </select>
          <button type="button" onClick={() => setSelected(new Set())} className={styles.btnGhost}>
            取消
          </button>
        </div>
      )}

      <div className={styles.table} data-testid="watchlist-table">
        <div className={styles.tableHead}>
          <div>
            <input
              type="checkbox"
              checked={visibleItems.length > 0 && visibleItems.every((it) => selected.has(it.id))}
              onChange={toggleSelectAll}
              aria-label="全选"
            />
          </div>
          <div>代码</div>
          <div>名称</div>
          <div className={styles.alignRight}>现价</div>
          <div className={styles.alignRight}>涨跌幅</div>
          <div>分组</div>
          <div>★</div>
          <div></div>
        </div>
        {list.isLoading && (
          <div className={styles.tableEmpty}>加载中…</div>
        )}
        {list.isError && (
          <div className={styles.tableEmpty}>加载失败，请稍后重试</div>
        )}
        {!list.isLoading && visibleItems.length === 0 && (
          <div className={styles.tableEmpty}>暂无自选股，点击"添加"开始建仓</div>
        )}
        {visibleItems.map((item) => (
          <WatchlistRow
            key={item.id}
            item={item}
            groups={groups.data?.items ?? []}
            selected={selected.has(item.id)}
            onToggleSelect={() => toggleSelect(item.id)}
            onToggleStar={() =>
              patch.mutate({ id: item.id, body: { starred: !item.starred } })
            }
            onRemove={() => remove.mutate([item.id])}
          />
        ))}
      </div>

      {showAdd && (
        <AddModal
          groups={groups.data?.items ?? []}
          onClose={() => setShowAdd(false)}
          onAdded={() => {
            setShowAdd(false);
            queryClient.invalidateQueries({ queryKey: ['watchlist'] });
          }}
        />
      )}
    </div>
  );
}

function sortValue(item: WatchlistItem, key: SortKey): string | number {
  switch (key) {
    case 'code': return item.code;
    case 'name': return item.name;
    case 'change_pct': return item.change_pct ?? 0;
    case 'added_at': return item.added_at;
  }
}

/** Pure filter + sort for the watchlist. Exported so the unit tests in
 *  `test/useQuote.test.ts` (and the e2e suite, eventually) can exercise
 *  it without booting the full page. */
export function filterWatchlist(
  items: WatchlistItem[],
  search: string,
  groupFilter: string,
  sortKey: SortKey,
  sortDir: 'asc' | 'desc',
): WatchlistItem[] {
  const filtered = items.filter((it) => {
    if (groupFilter !== 'all' && it.group_id !== groupFilter) return false;
    if (search) {
      const q = search.toLowerCase();
      if (!it.code.toLowerCase().includes(q) && !it.name.toLowerCase().includes(q)) {
        return false;
      }
    }
    return true;
  });
  const dir = sortDir === 'asc' ? 1 : -1;
  filtered.sort((a, b) => {
    const av = sortValue(a, sortKey);
    const bv = sortValue(b, sortKey);
    if (av < bv) return -1 * dir;
    if (av > bv) return 1 * dir;
    return 0;
  });
  return filtered;
}

// ---------------------------------------------------------------------------
// Row — keeps each row's live quote in its own subscription.
// ---------------------------------------------------------------------------

function WatchlistRow({
  item,
  groups,
  selected,
  onToggleSelect,
  onToggleStar,
  onRemove,
}: {
  item: WatchlistItem;
  groups: WatchlistGroup[];
  selected: boolean;
  onToggleSelect: () => void;
  onToggleStar: () => void;
  onRemove: () => void;
}) {
  const navigate = useNavigate();
  const { quote } = useQuote(item.code, { pollMs: 5000 });
  const price = quote?.price ?? item.price ?? null;
  const change = quote?.change ?? item.change ?? null;
  const changePct = quote?.change_pct ?? item.change_pct ?? null;
  const groupName = groups.find((g) => g.id === item.group_id)?.name ?? '—';
  return (
    <div className={styles.tableRow} data-testid={`row-${item.code}`}>
      <div>
        <input
          type="checkbox"
          checked={selected}
          onChange={onToggleSelect}
          aria-label={`选择 ${item.code}`}
        />
      </div>
      <div className={styles.mono}>{item.code}</div>
      <div>
        <Link to={`/stocks/${item.code}`} className={styles.nameLink}>
          {item.name}
        </Link>
      </div>
      <div className={`${styles.alignRight} ${styles.priceCell}`}>
        <QuoteNumber value={price} change={change} mode="price" precision={2} />
      </div>
      <div className={`${styles.alignRight} ${styles.changeCell}`}>
        <QuoteNumber value={changePct} mode="change-pct" precision={2} />
      </div>
      <div className={styles.muted}>{groupName}</div>
      <div>
        <button
          type="button"
          onClick={onToggleStar}
          className={item.starred ? styles.starOn : styles.starOff}
          aria-label={item.starred ? '取消星标' : '加星标'}
          aria-pressed={item.starred}
        >
          {item.starred ? '★' : '☆'}
        </button>
      </div>
      <div>
        <button
          type="button"
          onClick={() => {
            if (confirm(`删除 ${item.name}(${item.code}) ?`)) onRemove();
          }}
          className={styles.btnGhost}
          aria-label={`删除 ${item.code}`}
        >
          ✕
        </button>
        <button
          type="button"
          onClick={() => navigate(`/home?attach=${encodeURIComponent(JSON.stringify({ type: 'stock', code: item.code }))}`)}
          className={styles.btnGhost}
          aria-label={`用 ${item.code} 提问 AI`}
          title="向 AI 提问"
        >
          🔍
        </button>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Add modal — search by code or name, then POST.
// ---------------------------------------------------------------------------

function AddModal({
  groups,
  onClose,
  onAdded,
}: {
  groups: WatchlistGroup[];
  onClose: () => void;
  onAdded: () => void;
}) {
  const [q, setQ] = useState('');
  const [groupId, setGroupId] = useState<string>('');
  const search = useQuery({
    queryKey: ['stocks', 'search', q],
    queryFn: () => stocksApi.search(q),
    enabled: q.length > 0,
    staleTime: 30_000,
  });
  const add = useMutation({
    mutationFn: (body: AddWatchlistRequest) => watchlistApi.add(body),
    onSuccess: onAdded,
  });
  return (
    <div className={styles.modalBackdrop} onClick={onClose}>
      <div className={styles.modal} role="dialog" aria-label="添加自选" onClick={(e) => e.stopPropagation()}>
        <header className={styles.modalHeader}>
          <h3 className={styles.modalTitle}>添加自选股</h3>
          <button type="button" onClick={onClose} className={styles.btnGhost}>✕</button>
        </header>
        <input
          type="search"
          autoFocus
          placeholder="输入代码或名称"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          className={styles.search}
        />
        <select
          className={styles.select}
          value={groupId}
          onChange={(e) => setGroupId(e.target.value)}
          aria-label="选择分组"
        >
          <option value="">不分组</option>
          {groups.map((g) => (
            <option key={g.id} value={g.id}>{g.name}</option>
          ))}
        </select>
        <ul className={styles.searchResults}>
          {(search.data?.items ?? []).map((hit) => (
            <li key={hit.code}>
              <button
                type="button"
                className={styles.searchHit}
                onClick={() =>
                  add.mutate({ code: hit.code, group_id: groupId || undefined })
                }
              >
                <span className={styles.mono}>{hit.code}</span>
                <span>{hit.name}</span>
                <span className={styles.muted}>{hit.market}</span>
              </button>
            </li>
          ))}
          {q.length > 0 && (search.data?.items ?? []).length === 0 && !search.isLoading && (
            <li className={styles.muted}>无匹配结果</li>
          )}
        </ul>
      </div>
    </div>
  );
}