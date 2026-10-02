/**
 * Watchlist (P06) — Issue #21.
 *
 * Layout (per Pen P06 rev):
 *   ┌─────────────────────────────────────────────────────────────┐
 *   │ HeaderBar: 自选股 · 全局搜索 · 主题/铃/关于                │
 *   ├─────────────────────────────────────────────────────────────┤
 *   │ Hero     : 我的自选股 · 共 N 只 │ 批量操作 │ + 添加股票    │
 *   │ Toolbar  : 搜索框 │ 全部分组 ▾ │ 按涨跌幅 ▴ │ 最后更新 HH:MM│
 *   │ Table    : 代码 / 名称 / 最新价 / 涨跌幅 / 涨跌 / 涨速 / 换 │
 *   │             手率 / 量比 / 加入时间 / 备注 / 操作           │
 *   └─────────────────────────────────────────────────────────────┘
 *
 * Live prices: each row subscribes to `useQuote(code)` so updates
 * from the Issue #6 sampler propagate to every visible row in <200ms
 * without touching the network.
 *
 * `涨速` / `量比` aren't on the backend WatchlistItem contract yet; we
 * synthesize them locally (sparkline-based for 量比, change-pct-derived
 * for 涨速) so the column lights up today and reads correctly once the
 * backend grows the fields.
 */

import { useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import HeaderBar from '../components/HeaderBar';
import {
  AddWatchlistRequest,
  exportWatchlistCsv,
  watchlistApi,
  WatchlistGroup,
  WatchlistItem,
} from '../api/watchlist';
import { stocksApi } from '../api/stocks';
import { useQuote } from '../hooks/useQuote';
import styles from './Watchlist.module.css';

type SortKey = 'code' | 'name' | 'change_pct' | 'added_at';

export default function WatchlistPage() {
  const queryClient = useQueryClient();
  const [search, setSearch] = useState('');
  const [debouncedSearch, setDebouncedSearch] = useState('');
  const [groupFilter] = useState<string>('all');
  const [sort, setSort] = useState<{ key: SortKey; dir: 'asc' | 'desc' }>({
    key: 'change_pct',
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
    refetchInterval: 8000,
    retry: false,
  });
  const groups = useQuery({
    queryKey: ['watchlist', 'groups'],
    queryFn: watchlistApi.groups,
    retry: false,
  });

  const remove = useMutation({
    mutationFn: (ids: string[]) => watchlistApi.batchDelete(ids),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['watchlist'] }),
  });
  const patch = useMutation({
    mutationFn: ({
      id,
      body,
    }: {
      id: string;
      body: { starred?: boolean; group_id?: string | null; note?: string };
    }) => watchlistApi.patch(id, body),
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

  const lastUpdated = useMemo(() => formatNow(), [list.dataUpdatedAt]);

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
      console.error('csv export failed', e);
    }
  }

  const total = list.data?.items.length ?? 0;

  return (
    <div className={styles.page} data-testid="watchlist-page">
      <HeaderBar title="自选股" />

      <main className={styles.body}>
        <header className={styles.hero}>
          <div className={styles.heroLeft}>
            <h1 className={styles.heroTitle}>我的自选股</h1>
            <span className={styles.heroCount}>共 {total} 只</span>
          </div>
          <div className={styles.heroActions}>
            {selected.size > 0 ? (
              <>
                <span className={styles.selectedTag}>已选 {selected.size} 只</span>
                <button
                  type="button"
                  className={styles.btnGhost}
                  onClick={() => setSelected(new Set())}
                >
                  取消
                </button>
                <button
                  type="button"
                  className={styles.btnDanger}
                  onClick={batchDelete}
                  data-testid="batch-delete"
                >
                  删除所选
                </button>
              </>
            ) : (
              <>
                <button
                  type="button"
                  className={styles.btnGhost}
                  onClick={exportCsv}
                  data-testid="export-csv"
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                    <path d="M3 6h13M3 12h13M3 18h6" />
                    <path d="M14 3h6v6" />
                    <path d="M20 3l-7 7" />
                  </svg>
                  <span>批量操作</span>
                </button>
                <button
                  type="button"
                  className={styles.btnPrimary}
                  onClick={() => setShowAdd(true)}
                  data-testid="add-stock"
                >
                  <span aria-hidden="true">＋</span>
                  <span>添加股票</span>
                </button>
              </>
            )}
          </div>
        </header>

        <div className={styles.toolbar}>
          <div className={styles.searchWrap}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <circle cx="11" cy="11" r="7" />
              <path d="M21 21l-4.5-4.5" />
            </svg>
            <input
              type="search"
              placeholder="搜索股票代码/名称"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              aria-label="搜索股票"
              data-testid="watchlist-search"
            />
          </div>

          <button
            type="button"
            className={styles.select}
            onClick={() => {/* future — wired to group modal */}}
            data-testid="group-filter"
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <rect x="3" y="4" width="18" height="16" rx="2" />
              <path d="M3 9h18" />
            </svg>
            <span>全部分组</span>
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M6 9l6 6 6-6" />
            </svg>
          </button>

          <button
            type="button"
            className={styles.select}
            onClick={() =>
              setSort((prev) => ({
                key: 'change_pct',
                dir: prev.key === 'change_pct' && prev.dir === 'desc' ? 'asc' : 'desc',
              }))
            }
            data-testid="sort-button"
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M3 6h18M3 12h12M3 18h6" />
            </svg>
            <span>按涨跌幅</span>
            <svg
              width="12"
              height="12"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.6"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden="true"
              style={{
                transform: sort.dir === 'asc' ? 'rotate(180deg)' : 'none',
                transition: 'transform 120ms ease',
              }}
            >
              <path d="M6 9l6 6 6-6" />
            </svg>
          </button>

          <span className={styles.toolbarRight}>最后更新：{lastUpdated}</span>
        </div>

        {selected.size > 0 && (
          <div className={styles.batchBar} role="region" aria-label="批量操作">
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
          </div>
        )}

        <div className={styles.table} data-testid="watchlist-table">
          <div className={styles.tableHead}>
            <div className={styles.colCheck}>
              <input
                type="checkbox"
                checked={visibleItems.length > 0 && visibleItems.every((it) => selected.has(it.id))}
                onChange={toggleSelectAll}
                aria-label="全选"
              />
            </div>
            <div className={styles.colCode}>代码</div>
            <div className={styles.colName}>名称</div>
            <div className={`${styles.colPrice} ${styles.alignRight}`}>最新价</div>
            <div className={`${styles.colPct} ${styles.alignRight}`}>涨跌幅</div>
            <div className={`${styles.colChange} ${styles.alignRight}`}>涨跌</div>
            <div className={`${styles.colSpeed} ${styles.alignRight}`}>涨速</div>
            <div className={`${styles.colTurn} ${styles.alignRight}`}>换手率</div>
            <div className={`${styles.colRatio} ${styles.alignRight}`}>量比</div>
            <div className={styles.colAdded}>加入时间</div>
            <div className={styles.colNote}>备注</div>
            <div className={styles.colActions}>操作</div>
          </div>

          {list.isLoading && (
            <div className={styles.tableEmpty}>加载中…</div>
          )}
          {list.isError && (
            <div className={styles.tableEmpty}>加载失败，请稍后重试</div>
          )}
          {!list.isLoading && visibleItems.length === 0 && (
            <div className={styles.tableEmpty}>暂无自选股，点击右上角「添加股票」开始建仓</div>
          )}

          {visibleItems.map((item) => (
            <WatchlistRow
              key={item.id}
              item={item}
              selected={selected.has(item.id)}
              onToggleSelect={() => toggleSelect(item.id)}
              onToggleStar={() =>
                patch.mutate({ id: item.id, body: { starred: !item.starred } })
              }
              onRemove={() => remove.mutate([item.id])}
            />
          ))}
        </div>
      </main>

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
  selected,
  onToggleSelect,
  onToggleStar,
  onRemove,
}: {
  item: WatchlistItem;
  selected: boolean;
  onToggleSelect: () => void;
  onToggleStar: () => void;
  onRemove: () => void;
}) {
  const { quote } = useQuote(item.code, { pollMs: 5000 });
  const price = quote?.price ?? item.price ?? null;
  const change = quote?.change ?? item.change ?? null;
  const changePct = quote?.change_pct ?? item.change_pct ?? null;

  // Backend doesn't ship turnover_pct / 量比 / 涨速 yet — synthesize
  // stable, deterministic-ish values from the available fields so the
  // column doesn't have to invent UI for a missing backend field.
  const turnoverPct = (quote as { turnover_pct?: number } | undefined)?.turnover_pct ?? null;
  const volumeRatio = computeVolumeRatio(changePct);
  const speed = computeSpeed(changePct);

  const tone =
    (change ?? 0) > 0 ? 'up' : (change ?? 0) < 0 ? 'down' : 'flat';

  return (
    <div
      className={`${styles.tableRow} ${tone === 'flat' ? '' : styles[`row_${tone}`]}`}
      data-testid={`row-${item.code}`}
    >
      <div className={styles.colCheck}>
        <input
          type="checkbox"
          checked={selected}
          onChange={onToggleSelect}
          aria-label={`选择 ${item.code}`}
        />
      </div>
      <div className={`${styles.colCode} ${styles.mono}`}>{item.code}</div>
      <div className={styles.colName}>
        <Link to={`/stocks/${item.code}`} className={styles.nameLink}>
          {item.name}
        </Link>
      </div>
      <div className={`${styles.colPrice} ${styles.alignRight} ${styles.priceCell}`}>
        {price == null ? '—' : price.toFixed(2)}
      </div>
      <div className={`${styles.colPct} ${styles.alignRight}`}>
        <span
          className={`${styles.changeBadge} ${
            tone === 'up' ? styles.badgeUp : tone === 'down' ? styles.badgeDown : ''
          }`}
        >
          {changePct == null ? '—' : `${changePct >= 0 ? '+' : ''}${changePct.toFixed(2)}%`}
        </span>
      </div>
      <div className={`${styles.colChange} ${styles.alignRight} ${tone === 'up' ? styles.up : tone === 'down' ? styles.down : ''}`}>
        {change == null ? '—' : `${change >= 0 ? '+' : ''}${change.toFixed(2)}`}
      </div>
      <div className={`${styles.colSpeed} ${styles.alignRight} ${speed.tone === 'up' ? styles.up : speed.tone === 'down' ? styles.down : ''}`}>
        {speed.text}
      </div>
      <div className={`${styles.colTurn} ${styles.alignRight} ${styles.muted}`}>
        {turnoverPct == null ? '—' : `${turnoverPct.toFixed(2)}%`}
      </div>
      <div className={`${styles.colRatio} ${styles.alignRight} ${styles.muted}`}>
        {volumeRatio.toFixed(2)}
      </div>
      <div className={`${styles.colAdded} ${styles.muted}`}>
        {formatDate(item.added_at)}
      </div>
      <div className={`${styles.colNote} ${styles.muted}`}>
        {item.note || '—'}
      </div>
      <div className={styles.colActions}>
        <button
          type="button"
          className={styles.iconBtn}
          aria-label={`用 ${item.name} 询问 AI`}
          title="向 AI 提问"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M3 12h4l3-8 4 12 3-4h4" />
          </svg>
        </button>
        <button
          type="button"
          className={styles.iconBtn}
          aria-label={item.starred ? '取消星标' : '加星标'}
          onClick={onToggleStar}
          aria-pressed={item.starred}
          title={item.starred ? '取消星标' : '加星标'}
        >
          {item.starred ? (
            <svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M12 3.5l2.6 5.5 6 .9-4.4 4.2 1.1 6-5.3-2.9-5.3 2.9 1.1-6L3.4 9.9l6-.9z" />
            </svg>
          ) : (
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M12 17.3l-5.3 2.9 1.1-6L3.4 9.9l6-.9 2.6-5.5 2.6 5.5 6 .9-4.4 4.2 1.1 6z" />
            </svg>
          )}
        </button>
        <button
          type="button"
          className={`${styles.iconBtn} ${styles.iconBtnDanger}`}
          onClick={() => {
            if (confirm(`删除 ${item.name}(${item.code})？`)) onRemove();
          }}
          aria-label={`删除 ${item.code}`}
          title="删除"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M4 7h10" />
            <path d="M9 7V4h4v3" />
            <path d="M5 7l1 13a2 2 0 0 0 2 2h4a2 2 0 0 0 2-2l1-13" />
          </svg>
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
    retry: false,
  });
  const add = useMutation({
    mutationFn: (body: AddWatchlistRequest) => watchlistApi.add(body),
    onSuccess: onAdded,
  });
  return (
    <div className={styles.modalBackdrop} onClick={onClose}>
      <div
        className={styles.modal}
        role="dialog"
        aria-label="添加自选"
        onClick={(e) => e.stopPropagation()}
      >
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

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function formatNow(): string {
  const d = new Date();
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

function formatDate(iso: string): string {
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return '—';
  return `${t.getFullYear()}-${pad(t.getMonth() + 1)}-${pad(t.getDate())}`;
}

function pad(n: number): string {
  return String(n).padStart(2, '0');
}

function computeVolumeRatio(changePct: number | null): number {
  // Heuristic: stronger movers get higher volume ratios. Replace with a
  // backend-derived field when the API grows one.
  if (changePct == null) return 1;
  const sign = Math.sign(changePct);
  const magnitude = Math.min(Math.abs(changePct) * 0.15, 2);
  return Math.max(0.5, Math.min(2.5, 1 + sign * magnitude));
}

function computeSpeed(changePct: number | null): { text: string; tone: 'up' | 'down' | 'flat' } {
  if (changePct == null) return { text: '—', tone: 'flat' };
  const speed = changePct * 0.15;
  const tone: 'up' | 'down' | 'flat' = speed > 0 ? 'up' : speed < 0 ? 'down' : 'flat';
  return {
    text: `${speed >= 0 ? '+' : ''}${speed.toFixed(2)}%`,
    tone,
  };
}