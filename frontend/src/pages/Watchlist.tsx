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
import { useQueryClient } from '@tanstack/react-query';

import HeaderBar from '../components/HeaderBar';
import { toast } from '../components/Toast';
import {
  useEnriched,
  useWatchlist,
  useWatchlistGroups,
  useWatchlistMetrics,
} from '../lib/useSharedQueries';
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
import { ColumnCustomizer } from '../components/watchlist/ColumnCustomizer';
import { StockDetailDialog } from '../components/watchlist/StockDetailDialog';
import { StockSearchBox } from '../components/watchlist/StockSearchBox';
import { WatchlistTable } from '../components/watchlist/WatchlistTable';

import {
  DEFAULT_COLUMN_CONFIG,
  listExtColumns,
  loadColumnConfig,
  saveColumnConfig,
  type ColumnConfig,
} from '../lib/watchlist-columns';
import { resolveVisibleColumns } from '../lib/watchlist-column-defs';
import {
  useGroupsInNavQuery,
  useSetGroupsInNav,
} from '../lib/watchlist-nav-pref';
import { QK } from '../lib/queryKeys';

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
  const qc = useQueryClient();
  const selectedGroup = searchParams.get('group') ?? 'all';

  const [viewMode, setViewMode] = useState<ViewMode>(loadViewMode);

  const [columns, setColumns] = useState<ColumnConfig[]>(DEFAULT_COLUMN_CONFIG);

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

  // 「显示在侧边栏」— 自选分组是否在左侧菜单展开成子菜单。
  const groupsInNav = useGroupsInNavQuery().data ?? false;
  const setGroupsInNav = useSetGroupsInNav();

  useEffect(() => {
    persistViewMode(viewMode);
  }, [viewMode]);

  // Data
  const extColumns = useMemo(() => listExtColumns(columns), [columns]);
  const enriched = useEnriched(selectedGroup, extColumns);
  const groupsQuery = useWatchlistGroups();
  const watchlist = useWatchlist();
  const watchedCodes = useMemo(
    () => new Set((watchlist.data ?? []).map((it) => it.code)),
    [watchlist.data],
  );

  // Daily-bar metrics for the visible rows (RSI14 / 60D momentum / 量比 / 信号).
  const visibleRows: EnrichedRow[] = enriched.data?.rows ?? [];
  const metricsQuery = useWatchlistMetrics(visibleRows.map((r) => r.code));
  const metrics = metricsQuery.data ?? {};

  // Per-tab count + average change for the group bar. Computed by the
  // backend over the unfiltered row set, so every tab has a figure.
  const tabStats = enriched.data?.tab_stats ?? {};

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
    // Already in the watchlist — the backend rejects this too, but
    // guarding here keeps the UI from firing a doomed request.
    if (watchedCodes.has(hit.code)) {
      toast.info(`${hit.name} 已在自选中`, '无需重复添加');
      return;
    }
    addItem.mutate({ code: hit.code });
  }

  // Pick a group from the search dropdown → add the stock straight into
  // that group (the backend `add` endpoint merges group_ids).
  function handleAddHitToGroup(hit: InstrumentHit, groupId: string) {
    if (watchedCodes.has(hit.code)) {
      toast.info(`${hit.name} 已在自选中`, '无需重复添加');
      return;
    }
    addItem.mutate({ code: hit.code, group_ids: [groupId] });
  }

  function handlePreviewHit(hit: InstrumentHit) {
    setPreviewCode(hit.code);
  }

  // Column config → the ordered column defs the table renders.
  const tableColumns = useMemo(
    () => resolveVisibleColumns(columns),
    [columns],
  );

  /** Apply a column-config change and persist it (localStorage + backend). */
  function handleColumnsChange(next: ColumnConfig[]) {
    setColumns(next);
    qc.setQueryData(QK.watchlistColumns(), next);
    void saveColumnConfig(next);
  }

  return (
    <div className={styles.page} data-testid="watchlist-page">
      <HeaderBar title="自选股" />

      <main className={styles.body}>
        <header className={styles.hero}>
          <div className={styles.heroLeft}>
            <h1 className={styles.heroTitle}>我的自选股</h1>
            <span className={styles.heroCount}>共 {total} 只</span>
            {enriched.data?.data_source === 'degraded' && (
              <span className={styles.staleBadge} data-testid="watchlist-stale-badge">
                数据滞后
              </span>
            )}
          </div>
          <div className={styles.heroActions}>
            <div className={styles.heroSearch}>
              <StockSearchBox
                onPick={handlePreviewHit}
                onAdd={handleAddHit}
                onAddToGroup={handleAddHitToGroup}
                watchedCodes={watchedCodes}
                groups={groupsQuery.data ?? []}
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
            <button type="button" className={styles.btnGhost} onClick={() => setCustomizerOpen(true)}>
              列设置
            </button>
          </div>
        </header>

        <WatchlistGroupBar
          groups={groupsQuery.data ?? []}
          selected={selectedGroup}
          onSelect={handleSelectGroup}
          onManage={() => setGroupMgrOpen(true)}
          onClear={(id) => clearGroup.mutate(id)}
          counts={Object.fromEntries(
            Object.entries(tabStats).map(([k, v]) => [k, v.count]),
          )}
          pcts={Object.fromEntries(
            Object.entries(tabStats).map(([k, v]) => [
              k,
              { sampled: v.sampled, pct: v.pct },
            ]),
          )}
        />

        <div className={styles.toolbar}>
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
          <WatchlistTable
            rows={visibleRows}
            metrics={metrics}
            columns={tableColumns}
            onPreview={(r) => setPreviewCode(r.code)}
            onRemove={(r) => removeItem.mutate(r.id)}
            onMoveTop={(r) => moveToTop.mutate(r.code)}
            onToggleGroup={() => setGroupMgrOpen(true)}
            isInSelectedGroup={(r) =>
              selectedGroup !== 'all' &&
              selectedGroup !== 'ungrouped' &&
              r.group_ids.includes(selectedGroup)
            }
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
          groupsInNav={groupsInNav}
          onToggleGroupsInNav={(next) => setGroupsInNav.mutate(next)}
          onClose={() => setGroupMgrOpen(false)}
        />
      )}
      {customizerOpen && (
        <ColumnCustomizer
          open={customizerOpen}
          columns={columns}
          onClose={() => setCustomizerOpen(false)}
          onChange={handleColumnsChange}
        />
      )}
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────
// Sub-views
// ────────────────────────────────────────────────────────────────────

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
