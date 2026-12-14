/**
 * The strategy pool dialog (方案 §10.3).
 *
 * ★ The pool is a **dialog**, not a page tab: the page header carries one
 *   button ("策略池 N") next to "创建策略", and the dialog is where the
 *   user picks the strategies that take part in the scan.
 *
 * ★ What the selection means: the picked ids are the **scan scope**
 *   (方案 §10.3 的 `run_all` 契约) — not a filter on the results. An
 *   empty selection means "scan nothing", which is different from
 *   "no filter" (that would be the whole pool).
 *
 * ★ The dialog never runs anything by itself — 完成 hands the ids back
 *   to the page, which owns the scan.
 *
 * ★ **受控组件**：勾选住在页面里（`picked` + `onPickChange`）——
 *   弹窗自己的 `useState` 会让页面**不知道**用户勾了什么，策略列表页
 *   就没法跟着变（弹窗一关，勾选全丢 ⇒ 列表页永远显示整个池）。
 *
 * ★ 一行**只有名称 + 描述**（方案 §10.3）：上一版把「选股 / 收藏 / 复制 /
 *   删除」藏在悬停里 —— 悬停才出现的东西等于**藏起来**，用户既不知道
 *   有、也点不准（鼠标一移开就没了）。那些动作在**策略详情页**里
 *   （`/strategies/:id`），这里只留**勾选**与**名称跳转**。
 */

import { useEffect, useMemo, useState } from 'react';

import { PoolStrategy } from '../../api/strategies';

import styles from './StrategyPoolDialog.module.css';

export interface StrategyPoolDialogProps {
  strategies: PoolStrategy[];
  /** The hits of the last run, per strategy id. */
  counts?: Record<string, { total: number }>;
  /**
   * The picked ids — the scan scope.
   *
   * ★ **受控**：勾选住在页面里（`Strategies.tsx`），弹窗只负责改它。
   *   原来勾选是弹窗自己的 `useState` —— 页面根本不知道用户勾了什么，
   *   策略列表页也就没法跟着变（弹窗一关，勾选全丢）。
   */
  picked: string[];
  /** The page hands the new selection back — the list page follows it live. */
  onPickChange: (ids: string[]) => void;
  /** The picked ids — the scan scope. */
  onConfirm: (ids: string[]) => void;
  /** Open the strategy detail page (收藏 / 复制 / 删除 都在那里). */
  onOpenDetail: (id: string) => void;
  onClose: () => void;
}

type TimeframeFilter = '' | '1d' | '1m';
type SortKey = 'default' | 'updated' | 'name' | 'hits';

const TIMEFRAMES: Array<{ value: TimeframeFilter; label: string }> = [
  { value: '', label: '全部周期' },
  { value: '1d', label: '日线' },
  { value: '1m', label: '分钟' },
];

const SORTS: Array<{ value: SortKey; label: string }> = [
  { value: 'default', label: '默认排序' },
  { value: 'updated', label: '最近更新' },
  { value: 'name', label: '按名称' },
  { value: 'hits', label: '按命中数' },
];

/** Join class names — no template literals (the file is written by a script). */
function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

export default function StrategyPoolDialog({
  strategies,
  counts = {},
  picked,
  onPickChange,
  onConfirm,
  onOpenDetail,
  onClose,
}: StrategyPoolDialogProps) {
  const [search, setSearch] = useState('');
  const [timeframe, setTimeframe] = useState<TimeframeFilter>('');
  const [sort, setSort] = useState<SortKey>('default');

  // Escape closes the dialog — a modal that traps the user is a trap.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const visible = useMemo(() => {
    const q = search.trim().toLowerCase();
    const rows = strategies.filter((s) => {
      if (timeframe && !(s.timeframes ?? []).includes(timeframe)) return false;
      if (!q) return true;
      return (
        s.name.toLowerCase().includes(q) ||
        s.id.toLowerCase().includes(q) ||
        (s.description ?? '').toLowerCase().includes(q)
      );
    });
    if (sort === 'updated') {
      rows.sort((a, b) => (b.updated_at ?? '').localeCompare(a.updated_at ?? ''));
    } else if (sort === 'name') {
      rows.sort((a, b) => a.name.localeCompare(b.name, 'zh-CN'));
    } else if (sort === 'hits') {
      rows.sort(
        (a, b) => (counts[b.id]?.total ?? 0) - (counts[a.id]?.total ?? 0),
      );
    }
    return rows;
  }, [strategies, search, timeframe, sort, counts]);

  const pickedSet = new Set(picked);
  const pickedRows = picked
    .map((id) => strategies.find((s) => s.id === id))
    .filter((s): s is PoolStrategy => Boolean(s));

  const toggle = (id: string) => {
    onPickChange(
      picked.includes(id) ? picked.filter((x) => x !== id) : [...picked, id],
    );
  };

  const move = (index: number, delta: number) => {
    const next = [...picked];
    const target = index + delta;
    if (target < 0 || target >= next.length) return;
    const moved = next.splice(index, 1)[0];
    next.splice(target, 0, moved);
    onPickChange(next);
  };

  return (
    <div className={styles.overlay} role="dialog" aria-label="策略池">
      <div className={styles.panel}>
        <header className={styles.header}>
          <div>
            <h3 className={styles.title}>📚 策略池</h3>
            <p className={styles.subtitle}>
              勾选参与扫描，勾选顺序就是扫描顺序。
            </p>
          </div>
          <button
            type="button"
            className={styles.iconButton}
            onClick={onClose}
            aria-label="关闭"
            data-testid="pool-close"
          >
            ✕
          </button>
        </header>

        <div className={styles.tabs}>
          <span className={cx(styles.tab, styles.tabActive)} data-testid="pool-tab">
            策略池 {strategies.length}
          </span>
        </div>

        <div className={styles.body}>
          <div className={styles.left}>
            <div className={styles.toolbar}>
              <input
                type="search"
                className={styles.search}
                placeholder="搜索名称、ID 和描述"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                aria-label="搜索策略"
                data-testid="pool-search"
              />
              <select
                className={styles.select}
                value={timeframe}
                onChange={(e) => setTimeframe(e.target.value as TimeframeFilter)}
                aria-label="周期筛选"
                data-testid="pool-timeframe"
              >
                {TIMEFRAMES.map((item) => (
                  <option key={item.value} value={item.value}>
                    {item.label}
                  </option>
                ))}
              </select>
              <select
                className={styles.select}
                value={sort}
                onChange={(e) => setSort(e.target.value as SortKey)}
                aria-label="排序"
                data-testid="pool-sort"
              >
                {SORTS.map((item) => (
                  <option key={item.value} value={item.value}>
                    {item.label}
                  </option>
                ))}
              </select>
            </div>

            <div className={styles.list} data-testid="pool-list">
              {visible.length === 0 && (
                <p className={styles.empty}>没有符合条件的策略。</p>
              )}
              {visible.map((strategy) => (
                <div
                  key={strategy.id}
                  className={cx(styles.row, pickedSet.has(strategy.id) && styles.rowPicked)}
                  data-testid={'pool-row-' + strategy.id}
                >
                  <input
                    type="checkbox"
                    className={styles.checkbox}
                    checked={pickedSet.has(strategy.id)}
                    onChange={() => toggle(strategy.id)}
                    aria-label={'选择 ' + strategy.name}
                    data-testid={'pool-check-' + strategy.id}
                  />
                  <div className={styles.rowMain}>
                    <div className={styles.rowHead}>
                      <button
                        type="button"
                        className={styles.rowName}
                        onClick={() => onOpenDetail(strategy.id)}
                        data-testid={'pool-open-' + strategy.id}
                      >
                        {strategy.name}
                      </button>
                    </div>
                    {strategy.description && (
                      <p className={styles.rowDesc}>{strategy.description}</p>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>

          <aside className={styles.right}>
            <div className={styles.rightHead}>
              <span className={styles.rightTitle}>已选策略 {pickedRows.length}</span>
              <button
                type="button"
                className={styles.link}
                onClick={() => onPickChange([])}
                data-testid="pool-clear"
              >
                清空所选
              </button>
            </div>
            <p className={styles.rightHint}>勾选顺序就是扫描顺序。</p>
            <div className={styles.pickedList}>
              {pickedRows.length === 0 && (
                <p className={styles.empty}>还没有勾选策略。</p>
              )}
              {pickedRows.map((strategy, index) => (
                <div key={strategy.id} className={styles.pickedRow}>
                  <span className={styles.grip} aria-hidden="true">
                    ⠿
                  </span>
                  <span className={styles.pickedIndex}>{index + 1}</span>
                  <span className={styles.pickedName}>{strategy.name}</span>
                  <button
                    type="button"
                    className={styles.mini}
                    onClick={() => move(index, -1)}
                    disabled={index === 0}
                    aria-label="上移"
                    data-testid={'pool-up-' + strategy.id}
                  >
                    ↑
                  </button>
                  <button
                    type="button"
                    className={styles.mini}
                    onClick={() => move(index, 1)}
                    disabled={index === pickedRows.length - 1}
                    aria-label="下移"
                    data-testid={'pool-down-' + strategy.id}
                  >
                    ↓
                  </button>
                  <button
                    type="button"
                    className={styles.mini}
                    onClick={() => toggle(strategy.id)}
                    aria-label="移出"
                    data-testid={'pool-remove-' + strategy.id}
                  >
                    ✕
                  </button>
                </div>
              ))}
            </div>
          </aside>
        </div>

        <footer className={styles.footer}>
          <span className={styles.footerCount}>
            已选 {pickedRows.length} 项 · 调整即时生效，完成后按此范围计算
          </span>
          <button
            type="button"
            className={styles.primary}
            onClick={() => onConfirm(picked)}
            data-testid="pool-confirm"
          >
            完成
          </button>
        </footer>
      </div>
    </div>
  );
}
