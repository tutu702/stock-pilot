/**
 * Strategy page (P08) — the selection engine and the strategy pool.
 *
 * ★ The page is the **scan** side: the strategy cards, the hits and the
 *   result table. The pool itself lives in a **dialog** (the header's
 *   "策略池 N" button) — the pool is an asset you pick from, not a tab
 *   you flip to.
 *
 * ★ The header carries exactly two actions: 策略池 (pick the strategies
 *   that take part in the scan) and 创建策略 (write a new one).
 */

import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  AssetType,
  strategyApi,
  StrategyRow,
  Timeframe,
} from '../api/strategies';
import { watchlistApi } from '../api/watchlist';
import CreateStrategyDialog from '../components/strategy/CreateStrategyDialog';
import StrategyCard from '../components/strategy/StrategyCard';
import StrategyPoolDialog from '../components/strategy/StrategyPoolDialog';
import StrategyResultsTable from '../components/strategy/StrategyResultsTable';
import StrategySettingsDialog from '../components/strategy/StrategySettingsDialog';
import { QK } from '../lib/queryKeys';
import { useWatchlist } from '../lib/useSharedQueries';
import styles from './Strategies.module.css';

/** The view that merges the results of every strategy. */
const ALL = '__all__';

type SortKey = 'score' | 'change_pct' | 'amount';

export default function StrategiesPage() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [poolOpen, setPoolOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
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

  // ★ 自选列表的形状只有一份：`QK.watchlist()` 存的是**条目数组**。
  //
  //   这里原来自己开了一个 `['watchlist','list']` 的查询，存的是**整份
  //   响应**（`{items, groups, total}`）—— **同一个 key 两种形状**。
  //   React Query 按 key 共享缓存 ⇒ 两边互相覆盖：策略页先打开就把对象
  //   写进去，自选页随后读到对象 ⇒ `(data ?? []).map` 报
  //   「map is not a function」（错误边界接住了）；反过来则是策略页的
  //   「已在自选」标记**静默**变空。
  //
  //   ⇒ 用共享 hook（`useWatchlist`），一个 key 只存一种形状。
  const watchlist = useWatchlist();

  const watchlisted = useMemo(
    () => new Set((watchlist.data ?? []).map((i) => i.code)),
    [watchlist.data],
  );

  const counts = cached.data?.results ?? {};
  const items = list.data?.items ?? [];
  const loadErrors = list.data?.load_errors ?? [];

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
      void queryClient.invalidateQueries({ queryKey: ['strategies', 'cached-summary'] });
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '策略运行失败');
    },
  });

  /**
   * ★ The scan scope (方案 §10.3).
   *
   * `ids` = the strategies the pool dialog picked; `undefined` = every
   * strategy that matches the filters. An **empty** array means "scan
   * nothing" — the backend treats it that way too.
   */
  const runAll = useMutation({
    mutationFn: (ids?: string[]) =>
      strategyApi.runAll({ asset_type: assetType, timeframe, strategy_ids: ids }),
    onSuccess: async () => {
      setSelected(ALL);
      setNotice(null);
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
      // ★ 用 key 工厂，别写字面量 —— 写错一个字段就是**另一个**缓存。
      void queryClient.invalidateQueries({ queryKey: QK.watchlist() });
    },
    onError: (error) => {
      setNotice(error instanceof ApiError ? error.message : '加入自选失败');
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
            onClick={() => setPoolOpen(true)}
            data-testid="strategies-pool"
          >
            📚 策略池 {items.length}
          </button>
          <button
            type="button"
            className={styles.primary}
            onClick={() => setCreateOpen(true)}
            data-testid="strategies-create"
          >
            ✨ 创建策略
          </button>
        </div>
      </header>

      {loadErrors.length > 0 && (
        <div className={styles.warning} role="status" data-testid="strategies-load-errors">
          {loadErrors.length} 个策略文件加载失败：
          {loadErrors.map((e) => e.file + '（' + e.error + '）').join('；')}
        </div>
      )}

      {notice && (
        <div className={styles.notice} role="status" data-testid="strategies-notice">
          {notice}
        </div>
      )}

      <div className={styles.filters}>
        <div className={styles.segment}>
          {(['stock', 'etf'] as AssetType[]).map((value) => (
            <button
              key={value}
              type="button"
              className={
                styles.segmentButton +
                (assetType === value ? ' ' + styles.segmentActive : '')
              }
              onClick={() => setAssetType(value)}
              data-testid={'asset-' + value}
            >
              {value === 'stock' ? '股票' : 'ETF'}
            </button>
          ))}
        </div>
      </div>

      <div className={styles.grid} data-testid="strategies-grid">
        <button
          type="button"
          className={
            styles.allCard + (selected === ALL ? ' ' + styles.allCardActive : '')
          }
          onClick={() => runAll.mutate(undefined)}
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

      {createOpen && (
        <CreateStrategyDialog
          onClose={() => setCreateOpen(false)}
          onCreated={(id) => {
            setCreateOpen(false);
            void queryClient.invalidateQueries({ queryKey: ['strategies'] });
            navigate('/strategies/' + id + '?mode=edit');
          }}
          existingIds={items.map((s) => s.id)}
        />
      )}

      {poolOpen && (
        <StrategyPoolDialog
          strategies={items}
          counts={counts}
          onClose={() => setPoolOpen(false)}
          onConfirm={(ids) => {
            setPoolOpen(false);
            runAll.mutate(ids);
          }}
          onOpenDetail={(id) => {
            setPoolOpen(false);
            navigate('/strategies/' + id);
          }}
        />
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
