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
 *
 * ★ **勾选 = 扫描范围**（方案 §10.3）：策略池里勾了哪些，**策略列表页
 *   就只显示哪些**，点「完成」后后台按这个范围算命中的个股。
 *   勾选住在页面里（不是弹窗的本地 state）—— 弹窗自己存着的话，页面
 *   不知道用户勾了什么，列表页就永远显示整个池（用户看到的「没同步」）。
 */

import { useEffect, useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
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

/** The query key of the pool selection (the scan scope). */
const POOL_KEY = ['strategy-pool', 'selection'] as const;

export default function StrategiesPage() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const [poolOpen, setPoolOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [timeframe] = useState<Timeframe>('1d');
  const [selected, setSelected] = useState<string | null>(null);
  const [settingsId, setSettingsId] = useState<string | null>(null);
  const [sortKey, setSortKey] = useState<SortKey>('score');
  const [rows, setRows] = useState<StrategyRow[]>([]);
  const [sources, setSources] = useState<Record<string, string[]>>({});
  const [notice, setNotice] = useState<{
    text: string;
    kind: 'info' | 'warning';
  } | null>(null);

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

  // ★ 策略池的勾选（扫描范围）—— 存在**服务端**（`user_preference`），
  //   换台设备/刷新页面都还在。`null` = 从来没勾过（按整个池处理）。
  const pool = useQuery({
    queryKey: POOL_KEY,
    queryFn: strategyApi.poolSelection,
    retry: false,
    staleTime: 5 * 60_000,
  });

  // ★ 勾选住在**页面**里（React state）—— 弹窗是受控组件。
  //   `undefined` = 还在读；`null` = 从来没勾过；`[]` = 一个都没勾
  //   （**不是**「没限制」—— 空集与「没给」是两件事）。
  const [picked, setPicked] = useState<string[] | null | undefined>(undefined);

  // 服务端的值到了 → 本地跟着它走（之后由用户的勾选接管）。
  useEffect(() => {
    if (pool.data !== undefined) setPicked(pool.data);
  }, [pool.data]);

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

  /**
   * The scan scope — the ids the pool picked, in the pick order.
   *
   * `null` = 还在加载；`[]` = 一个都没勾（**不是**「没限制」）。
   */
  const scope = useMemo<string[] | null>(() => {
    if (picked === undefined) return pool.isError ? items.map((s) => s.id) : null;
    // 从来没勾过 = 按整个池处理（与旧行为一致）。
    if (picked === null) return items.map((s) => s.id);
    return picked;
  }, [picked, pool.isError, items]);

  /** The scope, narrowed to the strategies the current filter accepts. */
  const screenItems = useMemo(() => {
    if (!scope) return [];
    const order = new Map(scope.map((id, index) => [id, index] as const));
    return items
      .filter(
        (s) =>
          !s.research_only &&
          (s.timeframes ?? []).includes(timeframe),
      )
      .filter((s) => order.has(s.id))
      .sort((a, b) => (order.get(a.id) ?? 0) - (order.get(b.id) ?? 0));
  }, [items, scope, timeframe]);

  /** The ids of the scope — what the backend is asked to compute. */
  const scopeIds = useMemo(() => screenItems.map((s) => s.id), [screenItems]);

  /** The hits of the scope (the 「全部」卡片上的那只数)。 */
  const scopeHits = useMemo(
    () =>
      screenItems.reduce((sum, s) => sum + (counts[s.id]?.total ?? 0), 0),
    [screenItems, counts],
  );

  /** The newest day the scope's results were computed on. */
  const scopeDate = useMemo(() => {
    const dates = scopeIds
      .map((id) => counts[id]?.trade_date)
      .filter((d): d is string => Boolean(d))
      .sort();
    return dates.length > 0 ? dates[dates.length - 1] : null;
  }, [scopeIds, counts]);

  const nameOf = useMemo(
    () => new Map(items.map((s) => [s.id, s.name] as const)),
    [items],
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
      setNotice({
        text: error instanceof ApiError ? error.message : '策略运行失败',
        kind: 'warning',
      });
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
      // ★ **不按资产类型筛** —— 范围就是策略池里勾的那些（每个策略自己
      //   知道自己交易什么，引擎按 `META.asset_types` 取数）。
      strategyApi.runAll({ timeframe, strategy_ids: ids }),
    onSuccess: async (result, ids) => {
      setSelected(ALL);
      await queryClient.invalidateQueries({ queryKey: ['strategies', 'cached-summary'] });
      // ★ 合并视图 = **这一天 + 这个范围** —— 不给日期/范围的话，页面上
      //   混进来的是别的策略、别的日期的结果（「刚才算的那些」不见了）。
      const merged = await strategyApi.cached({
        date: result.as_of ?? undefined,
        strategy_ids: ids,
      });
      const mergedRows = new Map<string, StrategyRow>();
      const mergedSources: Record<string, string[]> = {};
      for (const [id, entry] of Object.entries(merged.results)) {
        for (const row of entry.rows ?? []) {
          const existing = mergedRows.get(row.code);
          if (!existing || row.score > existing.score) {
            mergedRows.set(row.code, row);
          }
          const namesForRow = mergedSources[row.code] ?? [];
          const name = nameOf.get(id) ?? id;
          if (!namesForRow.includes(name)) namesForRow.push(name);
          mergedSources[row.code] = namesForRow;
        }
      }
      setRows([...mergedRows.values()]);
      setSources(mergedSources);

      // ★ 失败**要说人话** —— 卡片上写「待计算」却不给原因，用户只能猜
      //   （通常是策略运行时不可用：Python 缺 polars）。
      const failed = result.errors ?? [];
      const done = Object.values(result.results ?? {});
      const hits = done.reduce((sum, entry) => sum + (entry.total ?? 0), 0);
      const when = result.as_of ? `（${result.as_of}）` : '';
      if (failed.length > 0) {
        setNotice({
          kind: 'warning',
          text:
            `${done.length} 个策略已计算${when}（命中 ${hits} 只），${failed.length} 个失败：` +
            failed
              .map(
                (e) =>
                  `${nameOf.get(e.strategy_id) ?? e.strategy_id} — ${e.error}`,
              )
              .join('；'),
        });
      } else {
        setNotice({
          kind: 'info',
          text: `已计算 ${done.length} 个策略${when} · 命中 ${hits} 只`,
        });
      }
    },
    onError: (error) => {
      setNotice({
        text: error instanceof ApiError ? error.message : '批量运行失败',
        kind: 'warning',
      });
    },
  });

  const saveConfig = useMutation({
    mutationFn: (payload: Record<string, unknown> & { strategy_id: string }) =>
      strategyApi.saveConfig(payload),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice({ text: '设置已保存，重新运行后生效', kind: 'info' });
    },
    onError: (error) => {
      setNotice({
        text: error instanceof ApiError ? error.message : '保存失败',
        kind: 'warning',
      });
    },
  });

  const resetConfig = useMutation({
    mutationFn: (strategyId: string) => strategyApi.resetConfig(strategyId),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setNotice({ text: '已恢复默认设置', kind: 'info' });
    },
    onError: (error) => {
      setNotice({
        text: error instanceof ApiError ? error.message : '恢复默认失败',
        kind: 'warning',
      });
    },
  });

  const addToWatchlist = useMutation({
    mutationFn: (code: string) => watchlistApi.add({ code }),
    onSuccess: () => {
      // ★ 用 key 工厂，别写字面量 —— 写错一个字段就是**另一个**缓存。
      void queryClient.invalidateQueries({ queryKey: QK.watchlist() });
    },
    onError: (error) => {
      setNotice({
        text: error instanceof ApiError ? error.message : '加入自选失败',
        kind: 'warning',
      });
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
            📚 策略池 {items.length} · 已选 {scopeIds.length}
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
        <div
          className={notice.kind === 'warning' ? styles.warning : styles.notice}
          role="status"
          data-testid="strategies-notice"
        >
          {notice.text}
        </div>
      )}

      {/* ★ 扫描范围 —— 策略池里勾了哪些，**列表页就只显示哪些**。 */}
      <div className={styles.scope} data-testid="strategies-scope">
        <span className={styles.scopeText}>
          扫描范围 · 已选 {scopeIds.length} 项
          {scopeDate ? ` · 行情日期 ${scopeDate}` : ''}
        </span>
        <button
          type="button"
          className={styles.scopeEdit}
          onClick={() => setPoolOpen(true)}
          data-testid="strategies-scope-edit"
        >
          调整
        </button>
      </div>

      {scope === null ? (
        <div className={styles.empty} data-testid="strategies-scope-loading">
          正在读取策略池…
        </div>
      ) : scopeIds.length === 0 ? (
        <div className={styles.empty} data-testid="strategies-scope-empty">
          扫描范围是空的 —— 去策略池里勾选策略后再算。
        </div>
      ) : (
        <div className={styles.grid} data-testid="strategies-grid">
          <button
            type="button"
            className={
              styles.allCard + (selected === ALL ? ' ' + styles.allCardActive : '')
            }
            onClick={() => runAll.mutate(scope)}
            disabled={runAll.isPending}
            data-testid="strategy-card-all"
          >
            <span className={styles.allCardTitle}>全部</span>
            <span className={styles.allCardDesc}>
              {scopeHits} 只 · 合并结果（已选 {scopeIds.length} 项）
            </span>
          </button>
          {screenItems.map((strategy) => (
            <StrategyCard
              key={strategy.id}
              id={strategy.id}
              name={strategy.name}
              description={strategy.description}
              total={counts[strategy.id]?.total ?? null}
              tradeDate={counts[strategy.id]?.trade_date ?? null}
              running={
                runAll.isPending || (run.isPending && run.variables === strategy.id)
              }
              active={selected === strategy.id}
              onSelect={(id) => run.mutate(id)}
              onSettings={(id) => setSettingsId(id)}
            />
          ))}
        </div>
      )}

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
          picked={scope ?? []}
          // ★ 勾选即时生效 —— 列表页跟着变（弹窗一关也不会丢）。
          onPickChange={setPicked}
          onClose={() => setPoolOpen(false)}
          onConfirm={(ids) => {
            setPoolOpen(false);
            setPicked(ids);
            queryClient.setQueryData(POOL_KEY, ids);
            // 存到服务端（换设备/刷新都还在）。存不上也要继续算 ——
            // 本次的扫描范围已经是用户刚勾的那一份。
            void strategyApi
              .savePoolSelection(ids)
              .catch((err: unknown) => {
                setNotice({
                  text:
                    err instanceof ApiError
                      ? `勾选没能保存：${err.message}`
                      : '勾选没能保存（本次仍然按当前勾选计算）',
                  kind: 'warning',
                });
              });
            if (ids.length === 0) {
              // ★ 空集 = 「一个都不跑」（与「没限制」是两件事）—— 说清楚，
              //   别让用户以为「点了没反应」。
              setNotice({
                text: '扫描范围是空的 —— 一个策略都没勾，不会跑任何扫描。',
                kind: 'warning',
              });
              return;
            }
            // ★ 后台按**勾选的范围**算命中的个股。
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
