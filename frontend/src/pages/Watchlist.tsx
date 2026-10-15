/**
 * Watchlist page container.
 *
 * Data flow:
 *   1. `useEnriched(selectedGroup, extColumns)` for row-level enriched data
 *   2. `useWatchlistGroups()` for groups + counts
 *   3. Children consume the data; container aggregates state/callbacks
 *
 * View modes: `table` / `card` / `groupCards` / `groupStats`
 *   - `table` / `card` are persisted to localStorage
 *   - `groupCards` / `groupStats` are session-only toggles
 *
 * Selected group: synced via `useSearchParams` to `?group=...` (deep-linkable).
 */

import { useEffect, useMemo, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';

import HeaderBar from '../components/HeaderBar';
import { useEnriched, useWatchlist, useWatchlistGroups } from '../lib/useSharedQueries';
import {
  useAdd,
  useClearGroup,
  useMoveToTop,
  usePatchItem,
  useRemoveItem,
} from '../lib/useSharedMutations';
import type { EnrichedRow } from '../api/watchlist';
import type { InstrumentHit } from '../api/instruments';

import { WatchlistGroupBar } from '../components/watchlist/WatchlistGroupBar';
import { WatchlistGroupStatsBar } from '../components/watchlist/WatchlistGroupStatsBar';
import { WatchlistGroupCards } from '../components/watchlist/WatchlistGroupCards';
import { WatchlistImportDialog } from '../components/watchlist/WatchlistImportDialog';
import { WatchlistGroupManagerDialog } from '../components/watchlist/WatchlistGroupManagerDialog';
import { ColumnCustomizer, type ColumnConfig } from '../components/watchlist/ColumnCustomizer';
import { StockDetailDialog } from '../components/watchlist/StockDetailDialog';
import { StockSearchBox } from '../components/watchlist/StockSearchBox';

import {
  BUILTIN_COLUMNS,
  loadColumnConfig,
} from '../lib/watchlist-columns';

import styles from './Watchlist.module.css';

const VIEW_KEY = 'watchlistViewMode';

type ViewMode = 'table' | 'card' | 'groupCards' | 'groupStats';

function loadViewMode(): ViewMode {
  try {
    const v = localStorage.getItem(VIEW_KEY);
    if (v === 'card' || v === 'table') return v;
  } catch {
    /* ignore */
  }
  return 'table';
}

function persistViewMode(m: ViewMode) {
  try {
    if (m === 'table' || m === 'card') {
      localStorage.setItem(VIEW_KEY, m);
    }
  } catch {
    /* ignore */
  }
}

export default function WatchlistPage() {
  const [searchParams, setSearchParams] = useSearchParams();
  const selectedGroup = searchParams.get('group') ?? 'all';

  const [viewMode, setViewMode] = useState<ViewMode>(loadViewMode);
  const [sortKey, setSortKey] = useState('rt_pct');
  const [sortDir, setSortDir] = useState<'asc' | 'desc'>('desc');

  const [columns, setColumns] = useState<ColumnConfig[]>(BUILTIN_COLUMNS);

  // Load column config on mount (backend → localStorage → BUILTIN fallback).
  useEffect(() => {
    let cancelled = false;
    loadColumnConfig()
      .then((cols) => {
        if (!cancelled) setColumns(cols);
      })
      .catch((e) => console.warn('[watchlist] loadColumnConfig failed:', e));
    return () => {
      cancelled = true;
    };
  }, []);
  const [customizerOpen, setCustomizerOpen] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [groupMgrOpen, setGroupMgrOpen] = useState(false);
  const [previewCode, setPreviewCode] = useState<string | null>(null);

  useEffect(() => {
    persistViewMode(viewMode);
  }, [viewMode]);

  // Data
  const enriched = useEnriched(selectedGroup);
  const groupsQuery = useWatchlistGroups();
  const watchlist = useWatchlist();
  const watchedCodes = useMemo(
    () => new Set((watchlist.data ?? []).map((it) => it.code)),
    [watchlist.data],
  );

  // Sort (purely local)
  const visibleRows = useMemo<EnrichedRow[]>(() => {
    const rows = enriched.data?.rows ?? [];
    const sorted = [...rows].sort((a, b) => {
      const av = (a as any)[sortKey] ?? 0;
      const bv = (b as any)[sortKey] ?? 0;
      if (typeof av === 'number' && typeof bv === 'number') {
        return sortDir === 'asc' ? av - bv : bv - av;
      }
      return sortDir === 'asc'
        ? String(av).localeCompare(String(bv))
        : String(bv).localeCompare(String(av));
    });
    return sorted;
  }, [enriched.data, sortKey, sortDir]);

  // Mutations
  const removeItem = useRemoveItem();
  const patchItem = usePatchItem();
  const moveToTop = useMoveToTop();
  const clearGroup = useClearGroup();
  const addItem = useAdd();

  const total = enriched.data?.rows.length ?? 0;
  const isLoading = enriched.isLoading;
  const isError = enriched.isError;

  function handleSelectGroup(id: string) {
    setSearchParams(id === 'all' ? {} : { group: id }, { replace: true });
  }

  function handleAddHit(hit: InstrumentHit) {
    addItem.mutate({ code: hit.code });
  }

  function handlePreviewHit(hit: InstrumentHit) {
    setPreviewCode(hit.code);
  }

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
            <div className={styles.heroSearch}>
              <StockSearchBox
                onPick={handlePreviewHit}
                onAdd={handleAddHit}
                watchedCodes={watchedCodes}
                placeholder="搜索代码 / 名称 / 拼音添加"
                testId="hero-stock-search"
              />
            </div>
            <button type="button" className={styles.btnGhost} onClick={() => setImportOpen(true)}>
              批量导入
            </button>
            <button type="button" className={styles.btnGhost} onClick={() => setGroupMgrOpen(true)}>
              管理分组
            </button>
          </div>
        </header>

        <WatchlistGroupBar
          groups={groupsQuery.data ?? []}
          selected={selectedGroup}
          onSelect={handleSelectGroup}
          onManage={() => setGroupMgrOpen(true)}
          onClear={(id) => clearGroup.mutate(id)}
          onReorder={() => {
            /* TODO: drag-reorder hook */
          }}
        />

        <div className={styles.toolbar}>
          <select
            value={`${sortKey}:${sortDir}`}
            onChange={(e) => {
              const [k, d] = e.target.value.split(':') as [string, 'asc' | 'desc'];
              setSortKey(k);
              setSortDir(d);
            }}
          >
            <option value="rt_pct:desc">涨跌幅 ↓</option>
            <option value="rt_pct:asc">涨跌幅 ↑</option>
            <option value="added_at:desc">加入时间 ↓</option>
            <option value="added_at:asc">加入时间 ↑</option>
          </select>

          <div className={styles.viewToggle}>
            {(['table', 'card', 'groupCards', 'groupStats'] as ViewMode[]).map((m) => (
              <button
                key={m}
                type="button"
                aria-pressed={viewMode === m}
                onClick={() => setViewMode(m)}
                title={m}
              >
                {m === 'table' && '▦'}
                {m === 'card' && '▤'}
                {m === 'groupCards' && '☰'}
                {m === 'groupStats' && '▮'}
              </button>
            ))}
          </div>

          <button type="button" onClick={() => setCustomizerOpen(true)}>
            列设置
          </button>
        </div>

        {/* Main view */}
        {viewMode === 'groupStats' && (
          <WatchlistGroupStatsBar
            groups={groupsQuery.data ?? []}
            rows={visibleRows}
          />
        )}

        {isLoading && <div className={styles.empty}>加载中…</div>}
        {isError && <div className={styles.empty}>加载失败,请稍后重试</div>}
        {!isLoading && total === 0 && (
          <div className={styles.empty}>
            暂无自选股,在右上角搜索框中输入股票代码/名称开始建仓
          </div>
        )}

        {viewMode === 'table' && !isLoading && total > 0 && (
          <TableView
            rows={visibleRows}
            onPreview={(r) => setPreviewCode(r.code)}
            onStar={(r) =>
              patchItem.mutate({ id: r.id, body: { starred: !r.starred } })
            }
            onRemove={(r) => removeItem.mutate(r.id)}
            onMoveTop={(r) => moveToTop.mutate(r.symbol)}
          />
        )}

        {viewMode === 'card' && !isLoading && total > 0 && (
          <CardGrid
            rows={visibleRows}
            onPreview={(r) => setPreviewCode(r.code)}
            onStar={(r) =>
              patchItem.mutate({ id: r.id, body: { starred: !r.starred } })
            }
            onRemove={(r) => removeItem.mutate(r.id)}
          />
        )}

        {viewMode === 'groupCards' && !isLoading && total > 0 && (
          <WatchlistGroupCards
            rows={visibleRows}
            groups={groupsQuery.data ?? []}
            onPreview={(r) => setPreviewCode(r.code)}
            onStar={(r: EnrichedRow) =>
              patchItem.mutate({ id: r.id, body: { starred: !r.starred } })
            }
            onRemove={(r) => removeItem.mutate(r.id)}
          />
        )}
      </main>

      {/* Dialogs */}
      <StockDetailDialog code={previewCode} onClose={() => setPreviewCode(null)} />
      {importOpen && (
        <WatchlistImportDialog
          open={importOpen}
          groups={groupsQuery.data ?? []}
          onClose={() => setImportOpen(false)}
          onSuccess={(msg) => console.info('[import]', msg)}
        />
      )}
      {groupMgrOpen && (
        <WatchlistGroupManagerDialog
          groups={groupsQuery.data ?? []}
          onClose={() => setGroupMgrOpen(false)}
          onReorder={() => groupsQuery.refetch()}
        />
      )}
      {customizerOpen && (
        <ColumnCustomizer
          open={customizerOpen}
          columns={columns}
          onClose={() => setCustomizerOpen(false)}
          onChange={(next) => {
            setColumns(next);
            // ColumnCustomizer already writes backend + localStorage.
            // Here we just mirror the change into local React state.
          }}
          onReset={() => setColumns(BUILTIN_COLUMNS)}
        />
      )}
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────
// Sub-views
// ────────────────────────────────────────────────────────────────────

function TableView({
  rows,
  onPreview,
  onStar,
  onRemove,
  onMoveTop,
}: {
  rows: EnrichedRow[];
  onPreview: (r: EnrichedRow) => void;
  onStar: (r: EnrichedRow) => void;
  onRemove: (r: EnrichedRow) => void;
  onMoveTop: (r: EnrichedRow) => void;
}) {
  return (
    <div className={styles.table} data-testid="watchlist-table">
      <div className={styles.tableHead}>
        <div className={styles.colCode}>代码</div>
        <div className={styles.colName}>名称</div>
        <div className={`${styles.colPrice} ${styles.alignRight}`}>最新价</div>
        <div className={`${styles.colPct} ${styles.alignRight}`}>涨跌幅</div>
        <div className={`${styles.colTurn} ${styles.alignRight}`}>换手率</div>
        <div className={styles.colNote}>备注</div>
        <div className={styles.colActions}>操作</div>
      </div>
      {rows.map((row) => (
        <TableRow
          key={row.id}
          row={row}
          onPreview={() => onPreview(row)}
          onStar={() => onStar(row)}
          onRemove={() => onRemove(row)}
          onMoveTop={() => onMoveTop(row)}
        />
      ))}
    </div>
  );
}

function TableRow({
  row,
  onPreview,
  onStar,
  onRemove,
  onMoveTop,
}: {
  row: EnrichedRow;
  onPreview: () => void;
  onStar: () => void;
  onRemove: () => void;
  onMoveTop: () => void;
}) {
  const price = row.rt_price ?? row.close ?? null;
  const pct = row.rt_pct ?? row.change_pct ?? null;
  const turnover = row.turnover_pct ?? null;
  const isUp = (pct ?? 0) >= 0;

  return (
    <div className={styles.tableRow} data-testid={`row-${row.code}`}>
      <div className={`${styles.colCode} ${styles.mono}`}>{row.code}</div>
      <div className={styles.colName}>
        <Link to={`/stocks/${row.code}`} className={styles.nameLink} onClick={onPreview}>
          {row.name}
        </Link>
      </div>
      <div className={`${styles.colPrice} ${styles.alignRight}`}>
        {price == null ? '—' : price.toFixed(2)}
      </div>
      <div className={`${styles.colPct} ${styles.alignRight}`}>
        <span
          className={`${styles.changeBadge} ${
            isUp ? styles.badgeUp : pct != null ? styles.badgeDown : ''
          }`}
        >
          {pct == null ? '—' : `${(pct * 100).toFixed(2)}%`}
        </span>
      </div>
      <div className={`${styles.colTurn} ${styles.alignRight} ${styles.muted}`}>
        {turnover == null ? '—' : `${turnover.toFixed(2)}%`}
      </div>
      <div className={`${styles.colNote} ${styles.muted}`}>{row.note || '—'}</div>
      <div className={styles.colActions}>
        <button type="button" onClick={onMoveTop} title="移到顶部" aria-label="移到顶部">
          ↑
        </button>
        <button
          type="button"
          onClick={onStar}
          aria-pressed={row.starred}
          title={row.starred ? '取消星标' : '加星标'}
        >
          {row.starred ? '★' : '☆'}
        </button>
        <button type="button" onClick={onRemove} aria-label="删除" title="删除">
          ✕
        </button>
      </div>
    </div>
  );
}

function CardGrid({
  rows,
  onPreview,
  onStar,
  onRemove,
}: {
  rows: EnrichedRow[];
  onPreview: (r: EnrichedRow) => void;
  onStar: (r: EnrichedRow) => void;
  onRemove: (r: EnrichedRow) => void;
}) {
  return (
    <div className={styles.cardGrid}>
      {rows.map((row) => {
        const price = row.rt_price ?? row.close ?? null;
        const pct = row.rt_pct ?? row.change_pct ?? null;
        const isUp = (pct ?? 0) >= 0;
        return (
          <div key={row.id} className={`${styles.cardItem} ${isUp ? styles.up : styles.down}`}>
            <Link to={`/stocks/${row.code}`} className={styles.cardLink} onClick={() => onPreview(row)}>
              <div className={styles.cardName}>{row.name}</div>
              <div className={styles.cardPrice}>{price == null ? '—' : price.toFixed(2)}</div>
              <div className={isUp ? styles.up : styles.down}>
                {pct == null ? '—' : `${(pct * 100).toFixed(2)}%`}
              </div>
            </Link>
            <div className={styles.cardActions}>
              <button type="button" onClick={() => onStar(row)} aria-pressed={row.starred}>
                {row.starred ? '★' : '☆'}
              </button>
              <button type="button" onClick={() => onRemove(row)} aria-label="删除">
                ✕
              </button>
            </div>
          </div>
        );
      })}
    </div>
  );
}
