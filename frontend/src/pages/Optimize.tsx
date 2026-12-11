/**
 * 参数优化与滚动样本外 —— 方案 §8.10（M7）。
 *
 * ★ **两个模式共用一页**：
 *   - 参数优化：K 段互不重叠的验证窗 + 稳健分 + 高原判据 + 收敛度；
 *   - 滚动样本外：train / test / step 折，样本外复利 + 参数漂移。
 *
 * ★ **运行前给验证窗预览**（§8.10）—— 建任务就返回窗口，用户在跑
 *   之前就知道「要打哪几段分」。
 * ★ **结果只存内存 5 分钟** —— 过期就明说，不装成「没跑出东西」。
 * ★ **限制项常驻** —— 一条被藏起来的限制等于没有限制。
 */

import { FormEvent, useEffect, useMemo, useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';
import { useParams, useSearchParams } from 'react-router-dom';

import {
  BACKTEST_DEFAULTS,
  BacktestRequest,
  backtestApi,
} from '../api/backtest';
import {
  OPTIMIZE_OBJECTIVES,
  OptimizeCombination,
  OptimizePreview,
  OptimizeResult,
  OptimizationKind,
  WalkForwardResult,
  buildGrid,
  convergenceLabel,
  driftLabel,
  exportOptimizationCsv,
  gridSize,
  optimizeApi,
  plateauLabel,
  validateOptimization,
} from '../api/optimize';
import { useOptimizationRun } from '../hooks/useBacktestRun';
import styles from './Optimize.module.css';


type Mode = OptimizationKind;

export default function OptimizePage() {
  const params = useParams<{ id?: string }>();
  const [searchParams] = useSearchParams();
  const routeMode = searchParams.get('mode') === 'walk_forward' ? 'walk_forward' : 'optimize';
  const taskId = params.id ?? null;

  // ── Form state ────────────────────────────────────────────────────
  const [mode, setMode] = useState<Mode>(routeMode);
  const [strategyId, setStrategyId] = useState('');
  const [objective, setObjective] = useState('sharpe');
  const [kFolds, setKFolds] = useState(4);
  const [trainDays, setTrainDays] = useState(252);
  const [testDays, setTestDays] = useState(63);
  const [stepDays, setStepDays] = useState(63);
  const [gridRaw, setGridRaw] = useState<Record<string, string>>({});
  const [customParam, setCustomParam] = useState('');
  const [universe, setUniverse] = useState('');
  const [startDate, setStartDate] = useState(BACKTEST_DEFAULTS.start_date);
  const [endDate, setEndDate] = useState(BACKTEST_DEFAULTS.end_date);
  const [error, setError] = useState<string | null>(null);
  const [preview, setPreview] = useState<OptimizePreview | null>(null);
  const [activeTaskId, setActiveTaskId] = useState<string | null>(taskId);
  const [notice, setNotice] = useState<string | null>(null);

  const strategies = useQuery({
    queryKey: ['backtest', 'strategies'],
    queryFn: () => backtestApi.strategies(),
    retry: false,
  });
  const strategyList = strategies.data?.items ?? [];
  const currentStrategy = strategyList.find((s) => s.id === strategyId);

  // The task polling —— 优化要跑很多次回测，轮询间隔与普通回测一致。
  const task = useOptimizationRun(activeTaskId, mode);

  const createMutation = useMutation({
    mutationFn: (body: OptimizeRequestBody) =>
      mode === 'walk_forward'
        ? optimizeApi.walkForward(body as WalkForwardRequestBody)
        : optimizeApi.optimize(body as OptimizeRequestBody),
    onSuccess: (resp) => {
      setActiveTaskId(resp.task_id);
      setPreview(resp.preview);
      setError(null);
      setNotice(null);
    },
    onError: (e) => setError((e as Error).message ?? '启动失败'),
  });

  // The grid rows —— the strategy's declared params + one free-form row.
  const gridRows = useMemo(() => {
    const names = Object.keys(currentStrategy?.params_schema ?? {});
    const extra = customParam.trim();
    const all = extra && !names.includes(extra) ? [...names, extra] : names;
    return all.map((name) => ({
      name,
      hint:
        currentStrategy?.params_schema?.[name]?.default !== undefined
          ? `默认 ${currentStrategy.params_schema[name].default}`
          : '自定义参数',
    }));
  }, [currentStrategy, customParam]);

  // ★ 当策略换了，网格的行也跟着换 —— 旧的行留着会让用户以为
  //   「这些参数也参与了搜索」。
  useEffect(() => {
    setGridRaw({});
  }, [strategyId]);

  const onSubmit = (e?: FormEvent) => {
    e?.preventDefault();
    setError(null);
    setNotice(null);
    const picked = strategyList.find((s) => s.id === strategyId);
    if (!picked) {
      setError('请先选择策略');
      return;
    }
    const grid = buildGrid(gridRaw);
    const validation = validateOptimization({
      grid,
      objective,
      k_folds: mode === 'optimize' ? kFolds : undefined,
      strategy_id: picked.ref.kind === 'db' ? picked.ref.id : null,
      strategy_ref: picked.ref,
      start_date: startDate,
      end_date: endDate,
    });
    if (!validation.ok) {
      setError(validation.reason);
      return;
    }
    const base: BacktestRequest = {
      ...BACKTEST_DEFAULTS,
      strategy_id: picked.ref.kind === 'db' ? picked.ref.id : null,
      strategy_ref: picked.ref,
      params: {},
      universe: universe
        .split(/[,，\s]+/)
        .map((code) => code.trim())
        .filter((code) => code.length > 0),
      start_date: startDate,
      end_date: endDate,
    };
    const body =
      mode === 'walk_forward'
        ? {
            ...base,
            grid,
            objective,
            train_days: trainDays,
            test_days: testDays,
            step_days: stepDays,
          }
        : { ...base, grid, objective, k_folds: kFolds };
    createMutation.mutate(body as OptimizeRequestBody);
  };

  const onExportCsv = async () => {
    if (!activeTaskId) return;
    try {
      const url = await exportOptimizationCsv(activeTaskId, mode);
      const a = document.createElement('a');
      a.href = url;
      a.download = `optimize-${activeTaskId.slice(0, 8)}.csv`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) {
      setError((e as Error).message ?? '导出失败');
    }
  };

  const envelope = task.envelope;
  const running = task.isRunning;
  const succeeded = envelope?.status === 'success';
  const optimizeResult =
    mode === 'optimize' ? (envelope?.result as OptimizeResult | undefined) : undefined;
  const walkForwardResult =
    mode === 'walk_forward' ? (envelope?.result as WalkForwardResult | undefined) : undefined;

  return (
    <div className={styles.page} data-testid="optimize-page">
      <section className={styles.config}>
        <h2 className={styles.sectionTitle}>参数优化 / 滚动样本外</h2>

        <div className={styles.modeRow}>
          <button
            type="button"
            className={mode === 'optimize' ? styles.modeActive : styles.modeButton}
            onClick={() => setMode('optimize')}
            data-testid="mode-optimize"
          >
            参数优化
          </button>
          <button
            type="button"
            className={mode === 'walk_forward' ? styles.modeActive : styles.modeButton}
            onClick={() => setMode('walk_forward')}
            data-testid="mode-walk-forward"
          >
            滚动样本外
          </button>
        </div>

        <div className={styles.fieldRow}>
          <label className={styles.label} htmlFor="opt-strategy">
            策略
          </label>
          <select
            id="opt-strategy"
            className={styles.select}
            value={strategyId}
            onChange={(e) => setStrategyId(e.target.value)}
          >
            <option value="">— 请选择 —</option>
            {strategyList.map((s) => (
              <option key={s.id} value={s.id}>
                {s.name}
              </option>
            ))}
          </select>
        </div>

        <div className={styles.twoCol}>
          <div className={styles.fieldRow}>
            <label className={styles.label} htmlFor="opt-start">
              开始
            </label>
            <input
              id="opt-start"
              type="date"
              className={styles.input}
              value={startDate}
              onChange={(e) => setStartDate(e.target.value)}
            />
          </div>
          <div className={styles.fieldRow}>
            <label className={styles.label} htmlFor="opt-end">
              结束
            </label>
            <input
              id="opt-end"
              type="date"
              className={styles.input}
              value={endDate}
              onChange={(e) => setEndDate(e.target.value)}
            />
          </div>
        </div>

        <div className={styles.fieldRow}>
          <label className={styles.label} htmlFor="opt-objective">
            主目标
          </label>
          <select
            id="opt-objective"
            className={styles.select}
            value={objective}
            onChange={(e) => setObjective(e.target.value)}
          >
            {OPTIMIZE_OBJECTIVES.map((item) => (
              <option key={item.value} value={item.value}>
                {item.label}（{item.value}）
              </option>
            ))}
          </select>
          <span className={styles.hint}>
            {OPTIMIZE_OBJECTIVES.find((item) => item.value === objective)?.hint}
          </span>
        </div>

        {mode === 'optimize' ? (
          <div className={styles.fieldRow}>
            <label className={styles.label} htmlFor="opt-folds">
              验证窗数（K，2..6）
            </label>
            <input
              id="opt-folds"
              type="number"
              min={2}
              max={6}
              className={styles.input}
              value={kFolds}
              onChange={(e) => setKFolds(Number(e.target.value))}
            />
          </div>
        ) : (
          <div className={styles.twoCol}>
            <div className={styles.fieldRow}>
              <label className={styles.label} htmlFor="opt-train">
                训练窗（天）
              </label>
              <input
                id="opt-train"
                type="number"
                className={styles.input}
                value={trainDays}
                onChange={(e) => setTrainDays(Number(e.target.value))}
              />
            </div>
            <div className={styles.fieldRow}>
              <label className={styles.label} htmlFor="opt-test">
                测试窗（天）
              </label>
              <input
                id="opt-test"
                type="number"
                className={styles.input}
                value={testDays}
                onChange={(e) => setTestDays(Number(e.target.value))}
              />
            </div>
            <div className={styles.fieldRow}>
              <label className={styles.label} htmlFor="opt-step">
                步长（天）
              </label>
              <input
                id="opt-step"
                type="number"
                className={styles.input}
                value={stepDays}
                onChange={(e) => setStepDays(Number(e.target.value))}
              />
            </div>
          </div>
        )}

        <div className={styles.fieldRow}>
          <span className={styles.label}>参数网格（候选值用逗号分隔）</span>
          {gridRows.length === 0 && (
            <span className={styles.hint}>先选策略 —— 网格的维度就是它的参数。</span>
          )}
          {gridRows.map((row) => (
            <div key={row.name} className={styles.gridRow}>
              <span className={styles.gridName}>
                {row.name}
                <span className={styles.paramHint}> · {row.hint}</span>
              </span>
              <input
                className={styles.input}
                placeholder="例如 10, 20, 30"
                value={gridRaw[row.name] ?? ''}
                onChange={(e) =>
                  setGridRaw((prev) => ({ ...prev, [row.name]: e.target.value }))
                }
                aria-label={`${row.name} 的候选值`}
              />
            </div>
          ))}
          <div className={styles.gridRow}>
            <span className={styles.gridName}>
              自定义参数
              <span className={styles.paramHint}> · 不在策略参数表里的维度</span>
            </span>
            <input
              className={styles.input}
              placeholder="参数名"
              value={customParam}
              onChange={(e) => setCustomParam(e.target.value)}
              aria-label="自定义参数名"
            />
          </div>
        </div>

        {Object.keys(gridRaw).some((name) => gridRaw[name]?.trim()) && (
          <span className={styles.hint} data-testid="optimize-grid-size">
            网格组合数：{gridSize(buildGrid(gridRaw))}（上限 2000）
          </span>
        )}

        <div className={styles.fieldRow}>
          <label className={styles.label} htmlFor="opt-universe">
            股票池（留空 = 你的自选股）
          </label>
          <input
            id="opt-universe"
            className={styles.input}
            placeholder="600519, 000001"
            value={universe}
            onChange={(e) => setUniverse(e.target.value)}
          />
        </div>

        {error && (
          <div className={styles.error} role="alert" data-testid="optimize-error">
            {error}
          </div>
        )}

        <button
          type="button"
          className={styles.runBtn}
          onClick={onSubmit}
          disabled={createMutation.isPending || running}
          data-testid="optimize-run"
        >
          {mode === 'optimize' ? '开始参数优化' : '开始滚动样本外'}
        </button>
      </section>

      <section className={styles.result}>
        {preview && (
          <div className={styles.preview} data-testid="optimize-preview">
            <div className={styles.previewTitle}>
              验证窗预览（{preview.objective} · {preview.k_folds} 段 ·{' '}
              {preview.grid_size} 组参数 · {preview.total_runs} 次回测）
            </div>
            <div className={styles.previewWindows}>
              {preview.windows.map((w) => (
                <span key={`${w.index}-${w.start}`} className={styles.previewWindow}>
                  {w.start} → {w.end}
                </span>
              ))}
            </div>
          </div>
        )}

        {running && (
          <div className={styles.progress}>
            <div className={styles.progressBar}>
              <div
                className={styles.progressFill}
                style={{ width: `${envelope?.progress ?? 0}%` }}
              />
            </div>
            <span className={styles.progressText}>
              {envelope?.status === 'queued' ? '排队中…' : '回测中…'}{' '}
              {envelope?.progress ?? 0}%
            </span>
          </div>
        )}

        {envelope?.status === 'failed' && (
          <div className={styles.error} role="alert" data-testid="optimize-failed">
            {envelope.error ?? '任务失败'}
          </div>
        )}

        {succeeded && optimizeResult && (
          <OptimizeResultView
            result={optimizeResult}
            onExportCsv={onExportCsv}
            canExport={Boolean(activeTaskId)}
          />
        )}

        {succeeded && walkForwardResult && (
          <WalkForwardResultView
            result={walkForwardResult}
            onExportCsv={onExportCsv}
            canExport={Boolean(activeTaskId)}
            onAdopt={(adopted) => {
              setGridRaw(
                Object.fromEntries(
                  Object.entries(adopted).map(([name, value]) => [name, String(value)]),
                ),
              );
              setNotice('已把最新一折的参数写进网格 —— 可以直接重跑或改一档再试。');
            }}
          />
        )}

        {succeeded && !envelope?.result && (
          <div className={styles.notice} data-testid="optimize-expired">
            任务已完成，但**结果已过期**（结果只存内存 5 分钟，方案 §8.10）——
            请重新运行，或在结果还在的时候导出 CSV。
          </div>
        )}

        {notice && (
          <div className={styles.notice} data-testid="optimize-notice">
            {notice}
          </div>
        )}

        {!activeTaskId && (
          <div className={styles.empty}>
            还没有任务。左边填好网格与目标，点「开始」——
            验证窗预览会在任务建立后立刻出现。
          </div>
        )}
      </section>
    </div>
  );
}

type OptimizeRequestBody = Parameters<typeof optimizeApi.optimize>[0];
type WalkForwardRequestBody = Parameters<typeof optimizeApi.walkForward>[0];

/** The optimization result —— 冠军卡 + 徽章 + 排名表。 */
function OptimizeResultView({
  result,
  onExportCsv,
  canExport,
}: {
  result: OptimizeResult;
  onExportCsv: () => void;
  canExport: boolean;
}) {
  const plateau = plateauLabel(result.plateau);
  const convergence = convergenceLabel(result.convergence);
  const champion = result.champion;
  return (
    <>
      <div className={styles.cards}>
        <div className={styles.card}>
          <div className={styles.cardLabel}>冠军稳健分</div>
          <div className={styles.cardValue}>{champion ? champion.robust_score.toFixed(4) : '—'}</div>
          <div className={styles.cardHint}>
            0.6 × 中位数 + 0.4 × 最差窗（方案 §8.10）
          </div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>冠军参数</div>
          <div className={styles.cardSignature}>
            {champion ? champion.signature : '—'}
          </div>
          <div className={styles.cardHint}>
            交易 {champion?.total_trades ?? 0} 笔
            {champion?.insufficient_trades ? '（不足门槛，已垫底）' : ''}
          </div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>高原判据</div>
          <div className={styles.cardValue}>
            <span className={toneClass(plateau.tone, styles)}>{plateau.text}</span>
          </div>
          <div className={styles.cardHint}>一步邻域衰减 ≤5% 的比例 ≥0.6</div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>收敛度</div>
          <div className={styles.cardValue}>
            <span className={toneClass(convergence.tone, styles)}>{convergence.text}</span>
          </div>
          <div className={styles.cardHint}>各验证窗的冠军是否一致</div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>相对「每窗最优」的差距</div>
          <div className={styles.cardValue}>{result.degradation.toFixed(4)}</div>
          <div className={styles.cardHint}>越大越像拟合了噪声</div>
        </div>
      </div>

      <div className={styles.toolbar}>
        <button type="button" className={styles.linkBtn} onClick={onExportCsv} disabled={!canExport}>
          导出 CSV
        </button>
        <span className={styles.hint}>
          结果只存内存 5 分钟（{new Date(result.expires_at).toLocaleTimeString()} 过期）——
          导出才是存档。
        </span>
      </div>

      <Limitations limitations={result.limitations} />

      <div className={styles.tableWrap}>
        <table className={styles.table} data-testid="optimize-table">
          <thead>
            <tr>
              <th>#</th>
              <th>参数</th>
              <th>稳健分</th>
              <th>中位数</th>
              <th>最差</th>
              <th>交易</th>
              {result.windows.map((w) => (
                <th key={w.index}>窗 {w.index + 1}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {result.combinations.map((c: OptimizeCombination, index: number) => (
              <tr
                key={c.signature + index}
                className={index === 0 ? styles.championRow : undefined}
              >
                <td>{index + 1}</td>
                <td className={styles.signatureCell}>
                  {c.signature}
                  {c.insufficient_trades && (
                    <span className={styles.warnBadge}>交易不足</span>
                  )}
                </td>
                <td>{c.robust_score.toFixed(4)}</td>
                <td>{c.median.toFixed(4)}</td>
                <td>{c.worst.toFixed(4)}</td>
                <td>{c.total_trades}</td>
                {c.window_values.map((value, w) => (
                  <td key={w}>{value.toFixed(4)}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

/** The walk-forward result —— 折轨迹 + 样本外复利 + 参数漂移。 */
function WalkForwardResultView({
  result,
  onExportCsv,
  canExport,
  onAdopt,
}: {
  result: WalkForwardResult;
  onExportCsv: () => void;
  canExport: boolean;
  onAdopt: (params: Record<string, unknown>) => void;
}) {
  const drift = driftLabel(result.parameter_drift);
  return (
    <>
      <div className={styles.cards}>
        <div className={styles.card}>
          <div className={styles.cardLabel}>样本外复利收益</div>
          <div className={styles.cardValue}>
            {(result.compounded_oos_return * 100).toFixed(2)}%
          </div>
          <div className={styles.cardHint}>
            只乘**入选**的折（交易数 ≥10）；跳过 {result.skipped_folds} 折
          </div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>退化度</div>
          <div className={styles.cardValue}>{result.degradation.toFixed(4)}</div>
          <div className={styles.cardHint}>norm(样本内均值) − norm(样本外均值)</div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>参数漂移</div>
          <div className={styles.cardValue}>
            <span className={toneClass(drift.tone, styles)}>{drift.text}</span>
          </div>
          <div className={styles.cardHint}>多数折选同一组参数 ⇒ 稳定</div>
        </div>
        <div className={styles.card}>
          <div className={styles.cardLabel}>最新一折的参数</div>
          <div className={styles.cardSignature}>
            {Object.entries(result.adopted_params)
              .map(([name, value]) => `${name}=${value}`)
              .join(', ') || '—'}
          </div>
          <button
            type="button"
            className={styles.linkBtn}
            onClick={() => onAdopt(result.adopted_params)}
          >
            采用到网格
          </button>
        </div>
      </div>

      <div className={styles.toolbar}>
        <button type="button" className={styles.linkBtn} onClick={onExportCsv} disabled={!canExport}>
          导出 CSV
        </button>
        <span className={styles.hint}>
          结果只存内存 5 分钟（{new Date(result.expires_at).toLocaleTimeString()} 过期）。
        </span>
      </div>

      <Limitations limitations={result.limitations} />

      <div className={styles.tableWrap}>
        <table className={styles.table} data-testid="walk-forward-table">
          <thead>
            <tr>
              <th>折</th>
              <th>训练窗</th>
              <th>测试窗</th>
              <th>选中参数</th>
              <th>样本内</th>
              <th>样本外</th>
              <th>样本外收益</th>
              <th>交易</th>
              <th>计入复利</th>
            </tr>
          </thead>
          <tbody>
            {result.folds.map((fold) => (
              <tr key={fold.index}>
                <td>{fold.index + 1}</td>
                <td>
                  {fold.train_start} → {fold.train_end}
                </td>
                <td>
                  {fold.test_start} → {fold.test_end}
                </td>
                <td className={styles.signatureCell}>{fold.best_signature}</td>
                <td>{fold.is_score.toFixed(4)}</td>
                <td>{fold.oos_score.toFixed(4)}</td>
                <td>{(fold.oos_return * 100).toFixed(2)}%</td>
                <td>{fold.oos_trades}</td>
                <td>{fold.included ? '是' : '否（交易不足）'}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}

/** The limitations —— **常驻**，不藏着。 */
function Limitations({ limitations }: { limitations: string[] }) {
  if (!limitations || limitations.length === 0) return null;
  return (
    <div className={styles.limitations} data-testid="optimize-limitations">
      <div className={styles.limitationsTitle}>限制项（口径说明）</div>
      <ul className={styles.limitationsList}>
        {limitations.map((item) => (
          <li key={item}>{item}</li>
        ))}
      </ul>
    </div>
  );
}

/** The badge tone —— ok / warn / flat. */
function toneClass(tone: 'ok' | 'warn' | 'flat', s: typeof styles): string {
  if (tone === 'ok') return s.badgeOk;
  if (tone === 'warn') return s.badgeWarn;
  return s.badgeFlat;
}
