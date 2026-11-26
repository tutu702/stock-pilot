/**
 * Strategy page (P08) — the strategy pool and the selection engine.
 *
 * Two views on the same list:
 *
 *   策略池 — every strategy with its kind, tags, author, stars and the
 *            actions the user may take (PRD §5.6).
 *   选股   — the card grid and the hits of the strategy that was run.
 *
 * The list comes from one query — the pool is small, so the filters run
 * on the client.
 */

import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  AssetType,
  CATEGORY_OPTIONS,
  emptyDocument,
  PoolStrategy,
  strategyApi,
  StrategyCategory,
  StrategyRow,
  Timeframe,
} from '../api/strategies';
import { watchlistApi } from '../api/watchlist';
import StrategyCard from '../components/strategy/StrategyCard';
import StrategyPoolTable from '../components/strategy/StrategyPoolTable';
import StrategyResultsTable from '../components/strategy/StrategyResultsTable';
import StrategySettingsDialog from '../components/strategy/StrategySettingsDialog';
import styles from './Strategies.module.css';

/** The view that merges the results of every strategy. */
const ALL = '__all__';

type Tab = 'pool' | 'screen';
type SortKey = 'score' | 'change_pct' | 'amount';

export default function StrategiesPage() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [tab, setTab] = useState<Tab>('pool');
  const [search, setSearch] = useState('');
  const [category, setCategory] = useState<'' | StrategyCategory>('');
  const [source, setSource] = useState<'' | 'builtin' | 'custom'>('');
  const [tag, setTag] = useState('');
  const [assetType, setAssetType] = useState<AssetType>('stock');
  const [timeframe] = useState<Timeframe>('1d');
  const [selected, setSelected] = useState<string | null>(null);
  const [settingsId, setSettingsId] = useState<string | null>(null);
  const [sortKey, setSortKey] = useState<SortKey>('score');
  const [rows, setRows] = useState<StrategyRow[]>([]);
  const [sources, setSources] = useState<Record<string, string[]>>({});
  const [notice, setNotice] = useState<string | null>(null);

  const list = useQuery({
    queryKey: ['strategies', 'list'],
    queryFn: () => strategyApi.list(),
    retry: false,
  });

  const cached = useQuery({
    queryKey: ['strategies', 'cached-summary'],
    queryFn: strategyApi.cachedSummary,
    retry: false,
  });

  const watchlist = useQuery({
    queryKey: ['watchlist', 'list'],
    queryFn: watchlistApi.list,
    retry: false,
  });

  const watchlisted = useMemo(
    () => new Set((watchlist.data?.items ?? []).map((i) => i.code)),
    [watchlist.data],
  );

  const counts = cached.data?.results ?? {};
  const items = list.data?.items ?? [];
  const loadErrors = list.data?.load_errors ?? [];

  const tags = useMemo(() => {
    const set = new Set<string>();
    for (const s of items) for (const t of s.tags ?? []) set.add(t);
    return [...set].sort();
  }, [items]);

  const poolItems = useMemo(() => {
    const q = search.trim().toLowerCase();
    return items.filter((s) => {
      if (category && s.category !== category) return false;
      if (source === 'builtin' && s.source !== 'builtin') return false;
      if (source === 'custom' && s.source === 'builtin') return false;
      if (tag && !(s.tags ?? []).includes(tag)) return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        (s.description ?? '').toLowerCase().includes(q) ||
        (s.tags ?? []).some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [items, search, category, source, tag]);

  const screenItems = useMemo(
    () =>
      items.filter(
        (s) =>
          !s.research_only &&
          (s.asset_types ?? []).includes(assetType) &&
          (s.timeframes ?? []).includes(timeframe),
      ),
    [items, assetType, timeframe],
  );

  const run = useMutation({
    mutationFn: (strategyId: string) => strategyApi.run({ strategy_id: strategyId }),
    onSuccess: (result) => {
      setSelected(result.strategy_id);
      setRows(result.rows);
      setSources({});
      setNotice(null);
      setTab('screen');
      void queryClient.invalidateQueries({ queryKey: ['strategies', 'cached-summary'] });
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '策略运行失败');
    },
  });

  const runAll = useMutation({
    mutationFn: () => strategyApi.runAll({ asset_type: assetType, timeframe }),
    onSuccess: async () => {
      setSelected(ALL);
      setNotice(null);
      setTab('screen');
      await queryClient.invalidateQueries({ queryKey: ['strategies', 'cached-summary'] });
      const merged = await strategyApi.cached();
      const names = new Map(items.map((s) => [s.id, s.name] as const));
      const mergedRows = new Map<string, StrategyRow>();
      const mergedSources: Record<string, string[]> = {};
      for (const [id, entry] of Object.entries(merged.results)) {
        for (const row of entry.rows ?? []) {
          const existing = mergedRows.get(row.code);
          if (!existing || row.score > existing.score) {
            mergedRows.set(row.code, row);
          }
          const namesForRow = mergedSources[row.code] ?? [];
          const name = names.get(id) ?? id;
          if (!namesForRow.includes(name)) namesForRow.push(name);
          mergedSources[row.code] = namesForRow;
        }
      }
      setRows([...mergedRows.values()]);
      setSources(mergedSources);
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '批量运行失败');
    },
  });

  const createStrategy = useMutation({
    mutationFn: () =>
      strategyApi.create({
        name: '未命名策略',
        description: '',
        category: 'custom',
        tags: [],
        document: emptyDocument(),
      }),
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
      // Straight into the editor — the new strategy only has a name yet.
      navigate(`/strategies/${created.id}?mode=edit`);
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '创建策略失败');
    },
  });

  const toggleStar = useMutation({
    mutationFn: (strategy: PoolStrategy) =>
      strategy.starred
        ? strategyApi.unstar(strategy.id)
        : strategyApi.star(strategy.id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '收藏失败');
    },
  });

  const duplicate = useMutation({
    mutationFn: (id: string) => strategyApi.duplicate(id),
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice(`已复制为「${created.name}」`);
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '复制失败');
    },
  });

  const remove = useMutation({
    mutationFn: (strategy: PoolStrategy) => strategyApi.remove(strategy.id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice('策略已删除');
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '删除失败');
    },
  });

  const saveConfig = useMutation({
    mutationFn: (payload: Record<string, unknown> & { strategy_id: string }) =>
      strategyApi.saveConfig(payload),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice('设置已保存，重新运行后生效');
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '保存失败');
    },
  });

  const resetConfig = useMutation({
    mutationFn: (strategyId: string) => strategyApi.resetConfig(strategyId),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice('已恢复默认设置');
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '恢复默认失败');
    },
  });

  const addToWatchlist = useMutation({
    mutationFn: (code: string) => watchlistApi.add({ code }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['watchlist', 'list'] });
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '加入自选失败');
    },
  });

  const reload = useMutation({
    mutationFn: strategyApi.reload,
    onSuccess: async (result) => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice(`已重载 ${result.total} 个内置策略`);
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '重载失败');
    },
  });

  const detail = useQuery({
    queryKey: ['strategies', 'detail', settingsId],
    queryFn: () => strategyApi.detail(settingsId as string),
    enabled: Boolean(settingsId),
    retry: false,
  });

  const sorted = useMemo(() => {
    const copy = [...rows];
    copy.sort((a, b) => {
      const pick = (row: StrategyRow): number => {
        if (sortKey === 'score') return row.score;
        if (sortKey === 'amount') return row.amount ?? Number.NEGATIVE_INFINITY;
        return row.change_pct ?? Number.NEGATIVE_INFINITY;
      };
      return pick(b) - pick(a) || a.code.localeCompare(b.code);
    });
    return copy;
  }, [rows, sortKey]);

  const selectedName =
    selected === ALL
      ? '全部策略'
      : items.find((s) => s.id === selected)?.name ?? '结果';

  return (
    <div className={styles.page} data-testid="strategies-page">
      <header className={styles.header}>
        <h1 className={styles.title}>策略</h1>
        <div className={styles.headerActions}>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => runAll.mutate()}
            disabled={runAll.isPending}
            data-testid="strategies-run-all"
          >
            {runAll.isPending ? '计算中…' : '全部运行'}
          </button>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => reload.mutate()}
            disabled={reload.isPending}
            data-testid="strategies-reload"
          >
            重载内置策略
          </button>
          <button
            type="button"
            className={styles.primary}
            onClick={() => createStrategy.mutate()}
            disabled={createStrategy.isPending}
            data-testid="strategies-create"
          >
            + 新建策略
          </button>
        </div>
      </header>

      <div className={styles.tabs}>
        <button
          type="button"
          className={`${styles.tab}${tab === 'pool' ? ` ${styles.tabActive}` : ''}`}
          onClick={() => setTab('pool')}
          data-testid="strategies-tab-pool"
        >
          策略池
        </button>
        <button
          type="button"
          className={`${styles.tab}${tab === 'screen' ? ` ${styles.tabActive}` : ''}`}
          onClick={() => setTab('screen')}
          data-testid="strategies-tab-screen"
        >
          选股
        </button>
      </div>

      {loadErrors.length > 0 && (
        <div className={styles.warning} role="status" data-testid="strategies-load-errors">
          {loadErrors.length} 个策略文件加载失败：
          {loadErrors.map((e) => `${e.file}（${e.error}）`).join('；')}
        </div>
      )}

      {notice && (
        <div className={styles.notice} role="status" data-testid="strategies-notice">
          {notice}
        </div>
      )}

      {tab === 'pool' ? (
        <>
          <div className={styles.filters}>
            <input
              type="search"
              className={styles.search}
              placeholder="搜索策略名 / 描述 / 标签"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              aria-label="搜索策略"
              data-testid="strategies-search"
            />
            <select
              className={styles.select}
              value={category}
              onChange={(e) => setCategory(e.target.value as '' | StrategyCategory)}
              aria-label="类型筛选"
              data-testid="strategies-category"
            >
              <option value="">全部类型</option>
              {CATEGORY_OPTIONS.map((c) => (
                <option key={c.value} value={c.value}>
                  {c.label}
                </option>
              ))}
            </select>
            <select
              className={styles.select}
              value={source}
              onChange={(e) => setSource(e.target.value as '' | 'builtin' | 'custom')}
              aria-label="来源筛选"
              data-testid="strategies-source"
            >
              <option value="">全部来源</option>
              <option value="builtin">内置</option>
              <option value="custom">自定义</option>
            </select>
            {tags.length > 0 && (
              <select
                className={styles.select}
                value={tag}
                onChange={(e) => setTag(e.target.value)}
                aria-label="标签筛选"
                data-testid="strategies-tag"
              >
                <option value="">全部标签</option>
                {tags.map((t) => (
                  <option key={t} value={t}>
                    {t}
                  </option>
                ))}
              </select>
            )}
          </div>

          <StrategyPoolTable
            strategies={poolItems}
            onRun={(id) => run.mutate(id)}
            onToggleStar={(s) => toggleStar.mutate(s)}
            onDuplicate={(id) => duplicate.mutate(id)}
            onDelete={(s) => remove.mutate(s)}
          />
        </>
      ) : (
        <>
          <div className={styles.filters}>
            <div className={styles.segment}>
              {(['stock', 'etf'] as AssetType[]).map((value) => (
                <button
                  key={value}
                  type="button"
                  className={`${styles.segmentButton}${
                    assetType === value ? ` ${styles.segmentActive}` : ''
                  }`}
                  onClick={() => setAssetType(value)}
                  data-testid={`asset-${value}`}
                >
                  {value === 'stock' ? '股票' : 'ETF'}
                </button>
              ))}
            </div>
          </div>

          <div className={styles.grid} data-testid="strategies-grid">
            <button
              type="button"
              className={`${styles.allCard}${selected === ALL ? ` ${styles.allCardActive}` : ''}`}
              onClick={() => runAll.mutate()}
              data-testid="strategy-card-all"
            >
              <span className={styles.allCardTitle}>全部</span>
              <span className={styles.allCardDesc}>
                {Object.values(counts).reduce((sum, c) => sum + c.total, 0)} 只 · 合并结果
              </span>
            </button>
            {screenItems.map((strategy) => (
              <StrategyCard
                key={strategy.id}
                id={strategy.id}
                name={strategy.name}
                description={strategy.description}
                total={counts[strategy.id]?.total ?? null}
                running={run.isPending && run.variables === strategy.id}
                active={selected === strategy.id}
                onSelect={(id) => run.mutate(id)}
                onSettings={(id) => setSettingsId(id)}
              />
            ))}
          </div>

          <section className={styles.results}>
            <div className={styles.resultsHeader}>
              <h2 className={styles.resultsTitle}>{selectedName}</h2>
              <div className={styles.resultsControls}>
                <label className={styles.control}>
                  排序
                  <select
                    value={sortKey}
                    onChange={(e) => setSortKey(e.target.value as SortKey)}
                    data-testid="strategies-sort"
                  >
                    <option value="score">评分</option>
                    <option value="change_pct">涨跌幅</option>
                    <option value="amount">成交额</option>
                  </select>
                </label>
                <span className={styles.count}>{sorted.length} 条</span>
              </div>
            </div>

            {selected === null ? (
              <div className={styles.empty} data-testid="strategies-no-selection">
                点击一张策略卡片查看选股结果
              </div>
            ) : (
              <StrategyResultsTable
                rows={sorted}
                sources={selected === ALL ? sources : undefined}
                strategyName={selectedName}
                onAddToWatchlist={(code) => addToWatchlist.mutate(code)}
                watchlisted={watchlisted}
              />
            )}
          </section>
        </>
      )}

      {settingsId && detail.data && (
        <StrategySettingsDialog
          detail={detail.data}
          saving={saveConfig.isPending || resetConfig.isPending}
          error={saveConfig.error instanceof ApiError ? saveConfig.error.message : null}
          onSave={(payload) =>
            saveConfig.mutate({ strategy_id: settingsId, ...payload })
          }
          onReset={() => resetConfig.mutate(settingsId)}
          onClose={() => setSettingsId(null)}
        />
      )}
    </div>
  );
}
