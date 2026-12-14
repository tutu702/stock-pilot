/**
 * `FactorDiscovery` — the inspection workbench (§11.1 / §11.3).
 *
 * Three ways to run an inspection:
 *
 *   试算   — `POST /factors/trial`, synchronous, the last 20..120 days.
 *   检验   — `POST /factors/report`, asynchronous (a task), full window.
 *   批量   — `POST /factors/batch-report`, asynchronous, **the q values
 *            are computed inside the batch** (BH-FDR). 96 factors at once
 *            will always produce one "significant" hit — without the FDR
 *            correction that is self-deception.
 *
 * The verdict badge follows §11.3: `|t_nw| >= 2` **and** `q <= 0.1` is
 * 「有效」; otherwise 「不显著」. A single-factor run has no q value, so
 * the badge falls back to the t statistic alone and says so.
 */

import { useEffect, useMemo, useState } from 'react';

import { ApiError } from '../../api/error';
import {
  FactorEntry,
  FactorRebalance,
  FactorReport,
  FactorTrialResult,
  FactorWeighting,
  factorsApi,
  isEffective,
} from '../../api/factors';
import { useFactorTask } from '../../hooks/useFactorTask';

import FactorICChart from './FactorICChart';
import styles from './FactorDiscovery.module.css';

interface Props {
  /** The factor under inspection. */
  factor: FactorEntry | null;
  /** The other factors — the batch mode picks from them. */
  factors: FactorEntry[];
  /** Pick the factor to inspect (the row label in the picker). */
  onPick?: (id: string) => void;
  /** Called after a report lands so the parent can refresh the history. */
  onReported?: () => void;
}

/** The default inspection window (trading days). */
const DEFAULT_DAYS = 60;

/** The window quick picks (方案 §6.6 的 180 交易日上限)。 */
const WINDOWS: Array<{ days: number; label: string }> = [
  { days: 60, label: '3 个月' },
  { days: 120, label: '6 个月' },
  { days: 180, label: '1 年' },
];

/** 「快捷体检」的代表因子数（每个分组取一个，最多 7 个）。 */
const QUICK_SCREEN_FACTOR = 7;

/** Format a number with a fixed number of decimals. */
function fmt(value: number | null | undefined, digits = 3): string {
  if (value == null || !Number.isFinite(value)) return '—';
  return value.toFixed(digits);
}

/** Format a fraction as a percentage. */
function fmtPct(value: number | null | undefined): string {
  if (value == null || !Number.isFinite(value)) return '—';
  return `${(value * 100).toFixed(2)}%`;
}

/** Join class names — no template literals. */
function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

export default function FactorDiscovery({
  factor,
  factors,
  onPick,
  onReported,
}: Props) {
  const [days, setDays] = useState(DEFAULT_DAYS);
  const [horizon, setHorizon] = useState(1);
  const [rebalance, setRebalance] = useState<FactorRebalance>('daily');
  const [nGroups, setNGroups] = useState(5);
  const [weighting, setWeighting] = useState<FactorWeighting>('equal');
  const [assetType, setAssetType] = useState('stock');

  const [trial, setTrial] = useState<FactorTrialResult | null>(null);
  const [trialBusy, setTrialBusy] = useState(false);
  const [trialError, setTrialError] = useState<string | null>(null);

  const [taskId, setTaskId] = useState<string | null>(null);
  const [batchIds, setBatchIds] = useState<string[]>([]);
  // ★ The picker's own filters (the reference's left panel).
  const [search, setSearch] = useState('');
  const [groupFilter, setGroupFilter] = useState('');
  const [queueError, setQueueError] = useState<string | null>(null);
  const [batchReports, setBatchReports] = useState<FactorReport[]>([]);
  const [batchQ, setBatchQ] = useState<Record<string, number | null>>({});

  const task = useFactorTask(taskId);
  const taskResult = task.result;

  /** The single report of a finished task. */
  const singleReport: FactorReport | null =
    taskResult?.reports?.[0]?.payload ?? null;

  /** Unpack the task result into the page state. */
  useEffect(() => {
    if (!taskResult) return;
    setBatchQ(taskResult.q_values ?? {});
    setBatchReports((taskResult.reports ?? []).map((r) => r.payload));
    onReported?.();
  }, [taskResult, onReported]);

  /** The selected factor's label — used in the headings. */
  const label = factor?.label ?? factor?.id ?? '未选择因子';

  /** The batch candidate list — everything but composite factors
 *  (their member z-scoring isn't implemented, §6.9). */
  const batchCandidates = useMemo(
    () => factors.filter((f) => f.kind !== 'composite'),
    [factors],
  );

  const onTrial = async () => {
    if (!factor) return;
    setTrialBusy(true);
    setTrialError(null);
    setTrial(null);
    try {
      const result = await factorsApi.trial({
        factor_id: factor.id,
        days,
        asset_type: assetType,
      });
      setTrial(result);
    } catch (e) {
      setTrialError((e as ApiError)?.message ?? '试算失败');
    } finally {
      setTrialBusy(false);
    }
  };

  const onReport = async () => {
    if (!factor) return;
    setQueueError(null);
    try {
      const resp = await factorsApi.report({
        factor_id: factor.id,
        horizon,
        rebalance,
        n_groups: nGroups,
        weighting,
        asset_type: assetType,
      });
      setTaskId(resp.task_id);
    } catch (e) {
      setQueueError((e as ApiError)?.message ?? '检验任务提交失败');
    }
  };

  const onBatch = async () => {
    if (batchIds.length === 0) return;
    setQueueError(null);
    try {
      const resp = await factorsApi.batchReport({
        factor_ids: batchIds,
        days,
        horizon,
        rebalance,
        n_groups: nGroups,
        weighting,
        asset_type: assetType,
      });
      setTaskId(resp.task_id);
    } catch (e) {
      setQueueError((e as ApiError)?.message ?? '批量检验提交失败');
    }
  };

  /** The effective flag of the current result — the badge. */
  const effective = useMemo(() => {
    if (singleReport) {
      return isEffective(
        singleReport.significance.t_nw,
        singleReport.significance.q_value,
      );
    }
    if (trial) return isEffective(trial.t_nw, trial.q_value);
    return false;
  }, [singleReport, trial]);

  const toggleBatch = (id: string) => {
    setBatchIds((prev) =>
      prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id],
    );
  };

  // ★ The picker: the group chips + the grouped, searchable list.
  const groupChips = useMemo(() => {
    const counts = new Map<string, { label: string; count: number }>();
    for (const f of batchCandidates) {
      const entry = counts.get(f.group);
      if (entry) entry.count += 1;
      else counts.set(f.group, { label: f.group_label, count: 1 });
    }
    return [...counts.entries()].map(([key, v]) => ({ key, ...v }));
  }, [batchCandidates]);

  /** The visible rows — the group chip + the search box narrow them. */
  const visibleFactors = useMemo(() => {
    const q = search.trim().toLowerCase();
    return batchCandidates.filter((f) => {
      if (groupFilter && f.group !== groupFilter) return false;
      if (!q) return true;
      return (
        f.label.toLowerCase().includes(q) || f.id.toLowerCase().includes(q)
      );
    });
  }, [batchCandidates, groupFilter, search]);

  /** The visible rows grouped by their group — the reference's list. */
  const groupedFactors = useMemo(() => {
    const groups = new Map<string, FactorEntry[]>();
    for (const f of visibleFactors) {
      const bucket = groups.get(f.group);
      if (bucket) bucket.push(f);
      else groups.set(f.group, [f]);
    }
    return [...groups.entries()].map(([key, items]) => ({
      key,
      label: items[0]?.group_label ?? key,
      items,
      picked: items.filter((f) => batchIds.includes(f.id)).length,
    }));
  }, [visibleFactors, batchIds]);

  /** Pick every visible factor (or clear them). */
  const toggleAllVisible = () => {
    const ids = visibleFactors.map((f) => f.id);
    const allPicked = ids.length > 0 && ids.every((id) => batchIds.includes(id));
    setBatchIds((prev) =>
      allPicked
        ? prev.filter((id) => !ids.includes(id))
        : [...new Set([...prev, ...ids])],
    );
  };

  /**
   * 「快捷体检」—— 每个分组取一个**代表因子**，最多 7 个，直接开跑。
   *
   * ★ 与批量检验的纪律一致：q 值在批内统一计算（BH-FDR），一次只给
   *   一小批 ⇒ 结论才有意义（挖 96 个必然有一个「显著」）。
   */
  const quickScreen = async () => {
    const picked: string[] = [];
    for (const group of groupChips) {
      const first = batchCandidates.find(
        (f) => f.group === group.key && !picked.includes(f.id),
      );
      if (first) picked.push(first.id);
      if (picked.length >= QUICK_SCREEN_FACTOR) break;
    }
    setBatchIds(picked);
    setQueueError(null);
    try {
      const resp = await factorsApi.batchReport({
        factor_ids: picked,
        days,
        horizon,
        rebalance,
        n_groups: nGroups,
        weighting,
        asset_type: assetType,
      });
      setTaskId(resp.task_id);
    } catch (e) {
      setQueueError((e as ApiError)?.message ?? '批量检验提交失败');
    }
  };

  /** Whether anything has been computed yet — the empty state flips on it. */
  const hasResult = Boolean(trial || singleReport || batchReports.length > 0);

  return (
    <div className={styles.wrap} data-testid="factor-discovery">
      {/* ── 左栏：选择因子 + 检验参数（参考图的左列） ── */}
      <aside className={styles.side}>
        <section className={styles.picker}>
          <div className={styles.pickerHead}>
            <h3 className={styles.panelTitle}>选择因子</h3>
            <span className={styles.pickerCount} data-testid="factor-picker-count">
              {batchIds.length}/{batchCandidates.length}
            </span>
            <button
              type="button"
              className={styles.link}
              onClick={toggleAllVisible}
              data-testid="factor-picker-all"
            >
              全选
            </button>
          </div>

          <div className={styles.chipsRow}>
            <button
              type="button"
              className={cx(styles.chip, groupFilter === '' && styles.chipActive)}
              onClick={() => setGroupFilter('')}
              data-testid="factor-group-all"
            >
              全部 {batchCandidates.length}
            </button>
            {groupChips.map((group) => (
              <button
                key={group.key}
                type="button"
                className={cx(
                  styles.chip,
                  groupFilter === group.key && styles.chipActive,
                )}
                onClick={() => setGroupFilter(group.key)}
                data-testid={'factor-group-' + group.key}
              >
                {group.label} {group.count}
              </button>
            ))}
          </div>

          <input
            type="search"
            className={styles.search}
            placeholder="搜索因子（名称 / ID）"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            aria-label="搜索因子"
            data-testid="factor-picker-search"
          />

          <div className={styles.pickerList} data-testid="factor-picker-list">
            {groupedFactors.length === 0 ? (
              <p className={styles.hint}>没有匹配的因子。</p>
            ) : null}
            {groupedFactors.map((group) => (
              <div key={group.key} className={styles.pickerGroup}>
                <div className={styles.pickerGroupHead}>
                  <span className={styles.pickerGroupName}>{group.label}</span>
                  <span className={styles.pickerGroupCount}>
                    {group.picked}/{group.items.length}
                  </span>
                </div>
                {group.items.map((f) => (
                  <label key={f.id} className={styles.pickerItem}>
                    <input
                      type="checkbox"
                      checked={batchIds.includes(f.id)}
                      onChange={() => toggleBatch(f.id)}
                      data-testid={'factor-pick-' + f.id}
                    />
                    <span
                      className={styles.pickerLabel}
                      role="button"
                      tabIndex={0}
                      onClick={() => onPick?.(f.id)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' || e.key === ' ') onPick?.(f.id);
                      }}
                    >
                      {f.label}
                    </span>
                  </label>
                ))}
              </div>
            ))}
          </div>
        </section>

        <section className={styles.config}>
          <h3 className={styles.configTitle}>检验参数</h3>
          <div className={styles.grid}>
            <label className={styles.field}>
              <span className={styles.label}>交易日数</span>
              <input
                className={styles.input}
                type="number"
                min={20}
                max={180}
                value={days}
                onChange={(e) => setDays(Number(e.target.value))}
              />
              <span className={styles.hint}>试算 20..120，批量最多 180。</span>
            </label>

            <label className={styles.field}>
              <span className={styles.label}>前向收益（天）</span>
              <select
                className={styles.input}
                value={horizon}
                onChange={(e) => setHorizon(Number(e.target.value))}
              >
                <option value={1}>1 日</option>
                <option value={3}>3 日</option>
                <option value={5}>5 日</option>
              </select>
            </label>

            <label className={styles.field}>
              <span className={styles.label}>调仓频率</span>
              <select
                className={styles.input}
                value={rebalance}
                onChange={(e) => setRebalance(e.target.value as FactorRebalance)}
              >
                <option value="daily">每日</option>
                <option value="weekly">每周</option>
                <option value="monthly">每月</option>
              </select>
            </label>

            <label className={styles.field}>
              <span className={styles.label}>分层数</span>
              <input
                className={styles.input}
                type="number"
                min={2}
                max={10}
                value={nGroups}
                onChange={(e) => setNGroups(Number(e.target.value))}
              />
            </label>

            <label className={styles.field}>
              <span className={styles.label}>组内权重</span>
              <select
                className={styles.input}
                value={weighting}
                onChange={(e) => setWeighting(e.target.value as FactorWeighting)}
              >
                <option value="equal">等权</option>
                <option value="factor">按因子强度</option>
              </select>
            </label>

            <label className={styles.field}>
              <span className={styles.label}>资产类别</span>
              <select
                className={styles.input}
                value={assetType}
                onChange={(e) => setAssetType(e.target.value)}
              >
                <option value="stock">股票</option>
                <option value="etf">ETF</option>
                <option value="index">指数</option>
              </select>
            </label>
          </div>

          <div className={styles.chipsRow} data-testid="factor-windows">
            {WINDOWS.map((w) => (
              <button
                key={w.days}
                type="button"
                className={cx(styles.chip, days === w.days && styles.chipActive)}
                onClick={() => setDays(w.days)}
                data-testid={'factor-window-' + w.days}
              >
                {w.label}
              </button>
            ))}
          </div>
          <div className={styles.actions}>
            <button
              type="button"
              className={styles.secondary}
              disabled={!factor || trialBusy}
              onClick={onTrial}
              data-testid="factor-trial"
            >
              快速试算
            </button>
            <button
              type="button"
              className={styles.secondary}
              disabled={!factor}
              onClick={onReport}
              data-testid="factor-report"
            >
              完整检验
            </button>
          </div>
          {trialError ? (
            <p className={styles.error} role="alert">
              {trialError}
            </p>
          ) : null}
          {queueError ? (
            <p className={styles.error} role="alert">
              {queueError}
            </p>
          ) : null}
        </section>

        <button
          type="button"
          className={styles.blockPrimary}
          disabled={batchIds.length === 0}
          onClick={onBatch}
          data-testid="factor-batch-report"
        >
          ▶ 筛选 {batchIds.length} 个因子
        </button>
        <p className={styles.hint}>
          批量检验的 q 值在批内统一计算 —— 挖 96 个因子必然有一个「显著」，
          不做 FDR 校正就是自欺。
        </p>
      </aside>

      {/* ── 右栏：结论（参考图的右列） ── */}
      <section className={styles.results}>
        {taskId ? (
          <p
            className={cx(styles.task, task.isFailed && styles.taskFailed)}
            data-testid="factor-task-status"
          >
            {task.isRunning
              ? `任务 ${taskId} · ${task.task?.status ?? 'queued'} · ${task.task?.progress ?? 0}%`
              : task.isFailed
                ? `任务失败${task.errorCode ? `（${task.errorCode}）` : ''}：${task.error ?? ''}`
                : `任务 ${taskId} 完成`}
          </p>
        ) : null}

        {hasResult ? (
          <>
            {trial ? (
              <section className={styles.panel}>
                <h3 className={styles.panelTitle}>试算结果 · {label}</h3>
                <div className={styles.metrics}>
                  <Metric label="IC 均值" value={fmt(trial.rank_ic.mean)} />
                  <Metric label="IR" value={fmt(trial.rank_ic.ir)} />
                  <Metric label="胜率" value={fmtPct(trial.rank_ic.win_rate)} />
                  <Metric label="有效天数" value={String(trial.rank_ic.n_days)} />
                  <Metric label="NW t" value={fmt(trial.t_nw, 2)} />
                  <Metric label="p 值" value={fmt(trial.p_value, 4)} />
                  <Metric label="q 值" value={fmt(trial.q_value, 4)} />
                </div>
                <VerdictBadge effective={effective} hasQ={trial.q_value != null} />
                <Limitations items={trial.limitations} />
              </section>
            ) : null}

            {singleReport ? (
              <section className={styles.panel}>
                <h3 className={styles.panelTitle}>检验报告 · {label}</h3>
                <div className={styles.metrics}>
                  <Metric label="IC 均值" value={fmt(singleReport.ic.mean)} />
                  <Metric label="IR" value={fmt(singleReport.ic.ir)} />
                  <Metric label="IC 胜率" value={fmtPct(singleReport.ic.win_rate)} />
                  <Metric
                    label="有效天数"
                    value={`${singleReport.ic.n_days}/${singleReport.ic.n_days + singleReport.ic.dropped_days}`}
                  />
                  <Metric label="NW t" value={fmt(singleReport.significance.t_nw, 2)} />
                  <Metric label="p 值" value={fmt(singleReport.significance.p_value, 4)} />
                  <Metric label="q 值" value={fmt(singleReport.significance.q_value, 4)} />
                  <Metric label="换手率" value={fmtPct(singleReport.turnover)} />
                </div>
                <VerdictBadge
                  effective={effective}
                  hasQ={singleReport.significance.q_value != null}
                />
                <FactorICChart report={singleReport} />
                <Limitations items={singleReport.limitations} />
              </section>
            ) : null}

            {batchReports.length > 0 ? (
              <section className={styles.panel}>
                <h3 className={styles.panelTitle}>批量结果</h3>
                <table className={styles.table}>
                  <thead>
                    <tr>
                      <th>因子</th>
                      <th>IC 均值</th>
                      <th>NW t</th>
                      <th>批内 q</th>
                      <th>结论</th>
                    </tr>
                  </thead>
                  <tbody>
                    {batchReports.map((r) => (
                      <tr key={r.factor_id}>
                        <td>{r.factor_id}</td>
                        <td>{fmt(r.ic.mean)}</td>
                        <td>{fmt(r.significance.t_nw, 2)}</td>
                        <td>{fmt(batchQ[r.factor_id], 4)}</td>
                        <td>
                          {isEffective(r.significance.t_nw, batchQ[r.factor_id])
                            ? '有效'
                            : '不显著'}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </section>
            ) : null}
          </>
        ) : (
          <div className={styles.emptyState} data-testid="factor-empty">
            {/* 参考图：实心主色圆里放一只白色放大镜 —— 不是 emoji（emoji 在各平台
                渲染不一致，且不能用 token 控色）。 */}
            <div className={styles.emptyIcon} aria-hidden="true" data-testid="factor-empty-icon">
              <svg
                viewBox="0 0 24 24"
                width="22"
                height="22"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <circle cx="11" cy="11" r="7" />
                <path d="m20 20-3.6-3.6" />
              </svg>
            </div>
            <h3 className={styles.emptyTitle}>三步找到有效因子</h3>
            <p className={styles.emptyText}>
              左侧选因子（或用预设）→ 点「筛选」批量检验 → 点左侧因子行看单因子详情。
              IC 测量历史上因子值与后续涨跌的关联强度（绝对值越大关联越强），IR 是稳定度。
            </p>
            <button
              type="button"
              className={styles.primary}
              onClick={quickScreen}
              data-testid="factor-quick-screen"
            >
              ▶ 立即筛「快捷体检」
            </button>
            <p className={styles.emptyHint}>
              每个分组取 1 个代表因子，最多 7 个给出结果。
            </p>
          </div>
        )}
      </section>
    </div>
  );
}

/** One metric card. */
function Metric({ label, value }: { label: string; value: string }) {
  return (
    <div className={styles.metric}>
      <span className={styles.metricLabel}>{label}</span>
      <span className={styles.metricValue}>{value}</span>
    </div>
  );
}

/** The 「有效」/「不显著」 badge (§11.3). */
function VerdictBadge({
  effective,
  hasQ,
}: {
  effective: boolean;
  hasQ: boolean;
}) {
  return (
    <p
      className={`${styles.verdict} ${effective ? styles.verdictGood : styles.verdictBad}`}
      data-testid="factor-verdict"
    >
      {effective ? '有效' : '不显著'}
      <span className={styles.verdictHint}>
        {hasQ
          ? '判定口径：|t_nw| ≥ 2 且 q ≤ 0.1'
          : '单因子检验没有批内 q 值 —— 只看 |t_nw| ≥ 2'}
      </span>
    </p>
  );
}

/** The limitations banner — rendered verbatim, never paraphrased. */
function Limitations({ items }: { items: string[] }) {
  if (!items || items.length === 0) return null;
  return (
    <ul className={styles.limitations} data-testid="factor-limitations">
      {items.map((item, i) => (
        <li key={i}>{item}</li>
      ))}
    </ul>
  );
}
