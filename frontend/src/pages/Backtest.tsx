/**
 * Backtest (P10) — Issue #24 (SPEC §4.8, Pen P10).
 *
 * Layout: split left/right.
 *   Left  — config form: strategy, dynamic params, date range, cost,
 *           rebalance, risk controls, run button.
 *   Right — progress bar (polls /backtest/:id every 1s while
 *           queued/running), then on success renders the overview
 *           cards, equity curve, trade table, holdings + heatmap.
 *
 * Toolbar: 复制为新回测 (copy as new), 导出 PDF.
 *
 * Acceptance references (Issue #24 AC):
 *   AC §1 — left form validates span ≤ 5y, cash ≥ 10000, commission ≥ 0
 *   AC §2 — progress reaches 100% within 30s for a 5y / 100-stock day run
 *   AC §3 — equity + heatmap use red-up / green-down (A-share rule)
 *   AC §4 — error renders a red banner with retry button; prior
 *          config preserved
 *   AC §5 — PDF export downloads `/backtest/:id/export.pdf`
 *   AC §6 — "复制为新回测" preserves all params
 *
 * Backend dependency (Issue #16) is not yet implemented. The page
 * renders a graceful notice on 404/501; the rest of the UI is fully
 * usable once Issue #16 ships.
 */

import { FormEvent, useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { useSearchParams } from 'react-router-dom';

import { ApiError } from '../api/error';
import {
  BACKTEST_DEFAULTS,
  BacktestParamSchema,
  BacktestRequest,
  BacktestStrategy,
  BacktestReport,
  BacktestStatus,
  backtestApi,
  exportBacktestPdf,
  validateBacktest,
} from '../api/backtest';
import styles from './Backtest.module.css';

const POLL_INTERVAL_MS = 1000;

export default function BacktestPage() {
  const queryClient = useQueryClient();
  const [searchParams] = useSearchParams();
  const presetStrategyId = searchParams.get('strategy');
  const presetParamsRaw = presetStrategyId
    ? sessionStorage.getItem(`bp:strategy:${presetStrategyId}`)
    : null;
  let presetParams: Record<string, number | string> = {};
  if (presetParamsRaw) {
    try {
      const parsed = JSON.parse(presetParamsRaw);
      if (parsed && typeof parsed === 'object' && parsed.params) {
        presetParams = parsed.params;
      }
    } catch {
      /* malformed */
    }
  }

  // ── Form state ────────────────────────────────────────────────────
  const [strategyId, setStrategyId] = useState(presetStrategyId ?? '');
  const [params, setParams] = useState<Record<string, number | string>>(presetParams);
  const [form, setForm] = useState<BacktestRequest>({
    ...BACKTEST_DEFAULTS,
    strategy_id: presetStrategyId ?? '',
    params: presetParams,
  });
  const [error, setError] = useState<string | null>(null);
  const [activeTaskId, setActiveTaskId] = useState<string | null>(null);
  const [copyModalOpen, setCopyModalOpen] = useState(false);

  // Strategy list — drives the strategy dropdown + the dynamic
  // params form (Issue #23 strategyApi reuses this).
  const strategies = useQuery({
    queryKey: ['backtest', 'strategies'],
    queryFn: () => backtestApi.strategies(),
    retry: false,
  });
  const backendMissing = useMemo(() => {
    const err = strategies.error as ApiError | null;
    return Boolean(err && (err.status === 404 || err.status === 501));
  }, [strategies.error]);

  // ── Task polling ──────────────────────────────────────────────────
  const task = useQuery({
    queryKey: ['backtest', activeTaskId],
    queryFn: () => backtestApi.status(activeTaskId!),
    enabled: Boolean(activeTaskId),
    refetchInterval: (q) => {
      const status = q.state.data?.task.status;
      if (status === 'queued' || status === 'running') return POLL_INTERVAL_MS;
      return false;
    },
  });

  // Sync form.strategy_id when user picks a strategy (also pulls
  // the schema so the dynamic params form can render).
  const onPickStrategy = (id: string) => {
    setStrategyId(id);
    setForm((prev) => ({ ...prev, strategy_id: id }));
    const s = strategies.data?.items.find((x) => x.id === id);
    if (s) {
      // Apply defaults from params_schema if no preset values.
      setParams((prev) => {
        const next = { ...prev };
        for (const [name, spec] of Object.entries(s.params_schema)) {
          if (next[name] === undefined) next[name] = spec.default;
        }
        return next;
      });
    }
  };

  const createMutation = useMutation({
    mutationFn: (req: BacktestRequest) => backtestApi.create(req),
    onSuccess: (resp) => {
      setActiveTaskId(resp.task_id);
      setError(null);
    },
    onError: (e) => setError((e as Error).message ?? '启动失败'),
  });

  const onRun = (e?: FormEvent) => {
    e?.preventDefault();
    setError(null);
    const next: BacktestRequest = {
      ...form,
      strategy_id: strategyId,
      params,
    };
    const v = validateBacktest(next);
    if (!v.ok) {
      setError(`${v.field}: ${v.reason}`);
      return;
    }
    setForm(next);
    createMutation.mutate(next);
  };

  const onExportPdf = async () => {
    if (!activeTaskId) return;
    try {
      const url = await exportBacktestPdf(activeTaskId);
      const a = document.createElement('a');
      a.href = url;
      a.download = `backtest-${activeTaskId.slice(0, 8)}.pdf`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch (e) {
      setError((e as Error).message ?? '导出失败');
    }
  };

  // ── Render ────────────────────────────────────────────────────────
  const strategyList = strategies.data?.items ?? [];
  const currentStrategy = strategyList.find((s) => s.id === strategyId);

  return (
    <div className={styles.page} data-testid="backtest-page">
      {backendMissing && (
        <div className={styles.notice} role="status" data-testid="backtest-notice">
          回测服务暂不可用 — 后端 Issue #16 尚未接入。配置表单与布局可正常使用，
          报告生成将在后端就绪后立即生效。
        </div>
      )}

      <ConfigPanel
        strategies={strategyList}
        strategyId={strategyId}
        onPickStrategy={onPickStrategy}
        schema={currentStrategy?.params_schema ?? {}}
        params={params}
        onParamChange={(name, value) => setParams((prev) => ({ ...prev, [name]: value }))}
        form={form}
        onChange={setForm}
        error={error}
        isRunning={task.data?.task.status === 'queued' || task.data?.task.status === 'running'}
        onRun={onRun}
      />

      <ReportPanel
        status={task.data?.task.status ?? null}
        progress={task.data?.task.progress ?? 0}
        report={task.data?.report ?? null}
        isError={task.isError}
        onRetry={() => task.refetch()}
        onCopy={() => setCopyModalOpen(true)}
        onExportPdf={onExportPdf}
        canExport={task.data?.task.status === 'success'}
      />

      {copyModalOpen && (
        <CopyModal
          form={form}
          onCancel={() => setCopyModalOpen(false)}
          onConfirm={(newName) => {
            setCopyModalOpen(false);
            // "复制为新回测" — keeps the form but bumps the strategy
            // label; the page rerenders with the new name. A full
            // "save as new task" endpoint is Issue #16 territory; for
            // now we expose the configuration diff so the user can
            // re-submit.
            alert(`已复制配置：\n策略：${currentStrategy?.name ?? strategyId}\n名称：${newName}`);
            queryClient.invalidateQueries({ queryKey: ['backtest'] });
          }}
        />
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Left column — configuration form
// ---------------------------------------------------------------------------

function ConfigPanel({
  strategies,
  strategyId,
  onPickStrategy,
  schema,
  params,
  onParamChange,
  form,
  onChange,
  error,
  isRunning,
  onRun,
}: {
  strategies: BacktestStrategy[];
  strategyId: string;
  onPickStrategy: (id: string) => void;
  schema: Record<string, BacktestParamSchema>;
  params: Record<string, number | string>;
  onParamChange: (name: string, value: number | string) => void;
  form: BacktestRequest;
  onChange: (next: BacktestRequest) => void;
  error: string | null;
  isRunning: boolean;
  onRun: (e?: FormEvent) => void;
}) {
  // The strategies of the file-based engine cannot be backtested yet —
  // the backtest engine still reads the legacy condition trees.
  const current = strategies.find((s) => s.id === strategyId);
  const runnable = !current || current.format !== 'engine';

  return (
    <form
      className={styles.config}
      onSubmit={onRun}
      data-testid="backtest-config"
    >
      <h2 style={{ margin: 0 }}>回测配置</h2>

      {!runnable && (
        <p className={styles.notice} data-testid="backtest-engine-notice">
          「{current?.name}」来自新的策略引擎，回测暂时还不支持它 ——
          回测接入新引擎后即可运行。
        </p>
      )}

      <div className={styles.section}>
        <span className={styles.sectionTitle}>策略</span>
        <select
          className={styles.select}
          value={strategyId}
          onChange={(e) => onPickStrategy(e.target.value)}
          data-testid="strategy-select"
        >
          <option value="">— 选择策略 —</option>
          {strategies.map((s) => (
            <option key={s.id} value={s.id}>
              {s.name}
            </option>
          ))}
        </select>
      </div>

      {Object.keys(schema).length > 0 && (
        <div className={styles.section}>
          <span className={styles.sectionTitle}>策略参数</span>
          <div className={styles.paramGrid}>
            {Object.entries(schema).map(([name, spec]) => (
              <ParamField
                key={name}
                name={name}
                spec={spec}
                value={params[name]}
                onChange={(v) => onParamChange(name, v)}
              />
            ))}
          </div>
        </div>
      )}

      <div className={styles.section}>
        <span className={styles.sectionTitle}>时间区间</span>
        <div style={{ display: 'flex', gap: 8 }}>
          <input
            type="date"
            className={styles.input}
            value={form.end_date}
            onChange={(e) => onChange({ ...form, end_date: e.target.value })}
            data-testid="start-date"
            style={{ flex: 1 }}
          />
          <input
            type="date"
            className={styles.input}
            value={form.end_date}
            onChange={(e) => onChange({ ...form, end_date: e.target.value })}
            data-testid="end-date"
            style={{ flex: 1 }}
          />
        </div>
        <span className={styles.paramHint}>起止 ≤ 5 年（SPEC §4.8）</span>
      </div>

      <div className={styles.section}>
        <span className={styles.sectionTitle}>资金</span>
        <input
          type="number"
          className={styles.input}
          value={Number(form.initial_cash)}
          step="1000"
          min={10000}
          onChange={(e) => onChange({ ...form, initial_cash: e.target.value })}
          data-testid="initial-cash"
        />
        <span className={styles.paramHint}>初始资金 ≥ 10000</span>
      </div>

      <div className={styles.section}>
        <span className={styles.sectionTitle}>基准 / 调仓</span>
        <select
          className={styles.select}
          value={form.benchmark}
          onChange={(e) => onChange({ ...form, benchmark: e.target.value })}
          data-testid="benchmark"
        >
          <option value="SH000300">沪深 300</option>
          <option value="SH000905">中证 500</option>
          <option value="SZ399006">创业板指</option>
          <option value="SH000688">科创综指</option>
        </select>
        <select
          className={styles.select}
          value={form.rebalance}
          onChange={(e) =>
            onChange({ ...form, rebalance: e.target.value as 'daily' | 'weekly' | 'monthly' })
          }
          data-testid="rebalance"
        >
          <option value="daily">每日</option>
          <option value="weekly">每周</option>
          <option value="monthly">每月</option>
        </select>
        <select
          className={styles.select}
          value={form.weight_method}
          onChange={(e) =>
            onChange({ ...form, weight_method: e.target.value as 'equal' | 'signal' })
          }
          data-testid="weight-method"
        >
          <option value="equal">等权</option>
          <option value="signal">信号权重</option>
        </select>
      </div>

      <div className={styles.section}>
        <span className={styles.sectionTitle}>交易成本</span>
        <div className={styles.paramGrid}>
          <NumberField
            label="佣金"
            value={form.cost.commission}
            min={0}
            max={0.01}
            step="0.0001"
            onChange={(v) =>
              onChange({ ...form, cost: { ...form.cost, commission: v } })
            }
            testId="cost-commission"
          />
          <NumberField
            label="印花税"
            value={form.cost.stamp_tax}
            min={0}
            max={0.01}
            step="0.0001"
            onChange={(v) =>
              onChange({ ...form, cost: { ...form.cost, stamp_tax: v } })
            }
            testId="cost-stamp-tax"
          />
          <NumberField
            label="滑点"
            value={form.cost.slippage}
            min={0}
            max={0.05}
            step="0.0001"
            onChange={(v) =>
              onChange({ ...form, cost: { ...form.cost, slippage: v } })
            }
            testId="cost-slippage"
          />
        </div>
      </div>

      <div className={styles.section}>
        <span className={styles.sectionTitle}>风控</span>
        <div className={styles.paramGrid}>
          <NumberField
            label="单票仓位 ≤"
            value={form.max_position_pct}
            min={0.01}
            max={1}
            step="0.01"
            onChange={(v) => onChange({ ...form, max_position_pct: v })}
            testId="max-position-pct"
          />
          <NumberField
            label="止损"
            value={form.stop_loss_pct}
            min={0}
            max={0.5}
            step="0.01"
            onChange={(v) => onChange({ ...form, stop_loss_pct: v })}
            testId="stop-loss-pct"
          />
          <NumberField
            label="止盈"
            value={form.take_profit_pct}
            min={0}
            max={2}
            step="0.05"
            onChange={(v) => onChange({ ...form, take_profit_pct: v })}
            testId="take-profit-pct"
          />
          <NumberField
            label="持股数"
            value={String(form.max_holdings)}
            min={1}
            max={100}
            step="1"
            onChange={(v) => onChange({ ...form, max_holdings: parseInt(v, 10) || 1 })}
            testId="max-holdings"
          />
        </div>
      </div>

      {error && <div className={styles.error}>{error}</div>}

      <button
        type="submit"
        className={styles.runBtn}
        disabled={isRunning || !strategyId || !runnable}
        data-testid="run-btn"
      >
        {isRunning ? '运行中…' : '运行回测'}
      </button>
    </form>
  );
}

function ParamField({
  name,
  spec,
  value,
  onChange,
}: {
  name: string;
  spec: BacktestParamSchema;
  value: number | string | undefined;
  onChange: (v: number | string) => void;
}) {
  if (spec.type === 'select') {
    return (
      <div className={styles.paramRow}>
        <label className={styles.paramLabel}>{name}</label>
        <select
          className={styles.paramInput}
          value={value !== undefined ? String(value) : ''}
          onChange={(e) => onChange(e.target.value)}
          data-testid={`param-${name}`}
        >
          {(spec.options ?? []).map((o) => (
            <option key={String(o.value)} value={String(o.value)}>
              {o.label}
            </option>
          ))}
        </select>
      </div>
    );
  }
  return (
    <div className={styles.paramRow}>
      <label className={styles.paramLabel}>
        {name}
        {typeof spec.min === 'number' && typeof spec.max === 'number' && (
          <span> [{spec.min}, {spec.max}]</span>
        )}
      </label>
      <input
        className={styles.paramInput}
        type="number"
        step={spec.type === 'float' ? '0.01' : '1'}
        min={spec.min}
        max={spec.max}
        value={value !== undefined ? String(value) : ''}
        onChange={(e) => {
          const v = spec.type === 'float' ? parseFloat(e.target.value) : parseInt(e.target.value, 10);
          onChange(Number.isFinite(v) ? v : e.target.value);
        }}
        data-testid={`param-${name}`}
      />
    </div>
  );
}

function NumberField({
  label,
  value,
  min,
  max,
  step,
  onChange,
  testId,
}: {
  label: string;
  value: string;
  min?: number;
  max?: number;
  step?: string;
  onChange: (v: string) => void;
  testId: string;
}) {
  return (
    <div className={styles.paramRow}>
      <label className={styles.paramLabel}>{label}</label>
      <input
        className={styles.paramInput}
        type="number"
        min={min}
        max={max}
        step={step}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        data-testid={testId}
      />
    </div>
  );
}

// ---------------------------------------------------------------------------
// Right column — report
// ---------------------------------------------------------------------------

function ReportPanel({
  status,
  progress,
  report,
  isError,
  onRetry,
  onCopy,
  onExportPdf,
  canExport,
}: {
  status: BacktestStatus | null;
  progress: number;
  report: BacktestReport | null;
  isError: boolean;
  onRetry: () => void;
  onCopy: () => void;
  onExportPdf: () => void;
  canExport: boolean;
}) {
  return (
    <div className={styles.report} data-testid="backtest-report">
      {!status && (
        <div className={styles.empty}>
          选择左侧策略并点击「运行回测」开始。结果将在这里展示。
        </div>
      )}

      {(status === 'queued' || status === 'running') && (
        <div className={styles.progressPanel} data-testid="progress-panel">
          <div className={styles.progressHeader}>
            <strong>回测运行中…</strong>
            <span className={styles.progressStatus}>{status}</span>
          </div>
          <div className={styles.progressBar} role="progressbar" aria-valuenow={progress}>
            <div
              className={styles.progressFill}
              style={{ width: `${Math.min(100, progress)}%` }}
            />
          </div>
          <div className={styles.progressStatus}>{progress}%</div>
        </div>
      )}

      {status === 'failed' && (
        <div className={styles.error}>
          回测失败
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={onRetry}
            data-testid="retry-btn"
            style={{ marginLeft: 12 }}
          >
            重试
          </button>
        </div>
      )}

      {isError && status !== 'failed' && (
        <div className={styles.error}>
          加载失败
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={onRetry}
            data-testid="retry-btn"
            style={{ marginLeft: 12 }}
          >
            重试
          </button>
        </div>
      )}

      {report && <ReportView report={report} onCopy={onCopy} onExportPdf={onExportPdf} canExport={canExport} />}
    </div>
  );
}

function ReportView({
  report,
  onCopy,
  onExportPdf,
  canExport,
}: {
  report: BacktestReport;
  onCopy: () => void;
  onExportPdf: () => void;
  canExport: boolean;
}) {
  return (
    <>
      <div className={styles.toolbar}>
        <button type="button" className={styles.toolbarBtn} onClick={onCopy} data-testid="copy-btn">
          复制为新回测
        </button>
        <button
          type="button"
          className={`${styles.toolbarBtn} ${styles.toolbarBtnPrimary}`}
          onClick={onExportPdf}
          disabled={!canExport}
          data-testid="export-pdf-btn"
        >
          导出 PDF
        </button>
      </div>

      <div className={styles.overviewGrid} data-testid="metrics-overview">
        <MetricCard label="累计收益" value={report.metrics.total_return} format="pct-signed" />
        <MetricCard label="年化" value={report.metrics.annualized} format="pct-signed" />
        <MetricCard label="最大回撤" value={report.metrics.max_drawdown} format="pct" />
        <MetricCard label="夏普" value={report.metrics.sharpe} />
        <MetricCard label="胜率" value={report.metrics.win_rate} format="pct" />
        <MetricCard label="交易次数" value={String(report.metrics.trade_count)} integer />
        <MetricCard
          label="基准收益"
          value={report.metrics.benchmark_total_return}
          format="pct-signed"
        />
        <MetricCard label="Alpha" value={report.metrics.alpha} format="pct-signed" />
        <MetricCard label="平均持仓天数" value={report.metrics.avg_holding_days.toFixed(1)} />
      </div>

      <EquityCurve points={report.equity_curve} />

      <Heatmap data={report.heatmap} />

      <TradesTable trades={report.trades} />

      <Holdings summary={report.holdings_summary} />
    </>
  );
}

function MetricCard({
  label,
  value,
  format,
  integer,
}: {
  label: string;
  value: string;
  format?: 'pct' | 'pct-signed';
  integer?: boolean;
}) {
  const tone = toneFor(value, format, integer);
  const formatted = integer
    ? value
    : format === 'pct-signed'
      ? formatSignedPercent(value)
      : format === 'pct'
        ? `${value}%`
        : value;
  // tone is consumed by toneClass; keep it for clarity.
  void tone;
  return (
    <div className={styles.metricCard}>
      <span className={styles.metricLabel}>{label}</span>
      <span className={`${styles.metricValue} ${toneClass(tone, styles)}`}>{formatted}</span>
    </div>
  );
}

function EquityCurve({ points }: { points: { ts: string; equity: string; benchmark: string }[] }) {
  const ref = useRef<SVGSVGElement | null>(null);
  const size = useChartSize(ref);

  if (points.length < 2) {
    return (
      <div className={styles.chartPanel}>
        <h3>资金曲线 vs 基准</h3>
        <div className={styles.equityChart} />
      </div>
    );
  }
  const xs = points.map((p) => new Date(p.ts).getTime());
  const equities = points.map((p) => Number(p.equity));
  const benchs = points.map((p) => Number(p.benchmark));
  const minX = Math.min(...xs);
  const maxX = Math.max(...xs);
  const minY = Math.min(...equities, ...benchs) * 0.99;
  const maxY = Math.max(...equities, ...benchs) * 1.01;
  const sx = (t: number) => 16 + ((t - minX) / (maxX - minX)) * (size.w - 32);
  const sy = (v: number) =>
    size.h - 16 - ((v - minY) / (maxY - minY)) * (size.h - 32);
  const eqPath = points
    .map((_p, i) => `${i === 0 ? 'M' : 'L'}${sx(xs[i]).toFixed(2)},${sy(equities[i]).toFixed(2)}`)
    .join(' ');
  const bnPath = points
    .map((_p, i) => `${i === 0 ? 'M' : 'L'}${sx(xs[i]).toFixed(2)},${sy(benchs[i]).toFixed(2)}`)
    .join(' ');

  return (
    <div className={styles.chartPanel}>
      <h3>资金曲线 vs 基准</h3>
      <svg ref={ref} className={styles.equityChart} data-testid="equity-chart">
        {size.w > 0 && (
          <>
            <path d={eqPath} stroke="var(--color-primary-500)" strokeWidth={2} fill="none" />
            <path
              d={bnPath}
              stroke="var(--body-text-muted)"
              strokeWidth={1.5}
              fill="none"
              strokeDasharray="4 4"
            />
          </>
        )}
      </svg>
      <div className={styles.chartLegend}>
        <span>
          <span className={styles.legendDot} style={{ background: 'var(--color-primary-500)' }} /> 策略
        </span>
        <span>
          <span className={styles.legendDot} style={{ background: 'var(--body-text-muted)' }} /> 基准
        </span>
      </div>
    </div>
  );
}

function Heatmap({ data }: { data: Record<string, Record<string, string>> }) {
  const years = Object.keys(data).sort();
  const months = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '10', '11', '12'];
  return (
    <div className={styles.chartPanel} data-testid="heatmap">
      <h3>月度收益热力</h3>
      <div className={styles.heatmap}>
        <div className={styles.heatmapLabel}></div>
        {months.map((m) => (
          <div key={m} className={styles.heatmapLabel}>
            {m}月
          </div>
        ))}
        {years.map((y) => (
          <>
            <div key={`${y}-label`} className={styles.heatmapLabel}>
              {y}
            </div>
            {months.map((m) => {
              const raw = data[y]?.[m];
              if (raw === undefined) {
                return <div key={`${y}-${m}`} className={styles.heatmapCell} />;
              }
              const v = Number(raw);
              const bg = heatmapBg(v);
              return (
                <div
                  key={`${y}-${m}`}
                  className={styles.heatmapCell}
                  style={{ background: bg, color: Math.abs(v) > 0.05 ? '#fff' : 'var(--body-text)' }}
                  title={`${y}-${m}: ${raw}`}
                >
                  {raw}
                </div>
              );
            })}
          </>
        ))}
      </div>
    </div>
  );
}

function TradesTable({ trades }: { trades: BacktestReport['trades'] }) {
  const recent = trades.slice(0, 50);
  return (
    <div className={styles.tablePanel} data-testid="trades-table">
      <h3>交易明细（最近 50 条）</h3>
      <table className={styles.dataTable}>
        <thead>
          <tr>
            <th>时间</th>
            <th>代码</th>
            <th>方向</th>
            <th>价格</th>
            <th>数量</th>
            <th>盈亏</th>
            <th>手续费</th>
          </tr>
        </thead>
        <tbody>
          {recent.map((t, i) => (
            <tr key={i}>
              <td>{t.ts}</td>
              <td>{t.code}</td>
              <td>{t.side === 'buy' ? '买入' : '卖出'}</td>
              <td className={styles.numCol}>{t.price}</td>
              <td className={styles.numCol}>{t.qty}</td>
              <td
                className={`${styles.numCol} ${toneClass(toneFor(t.pnl, 'pct-signed'), styles)}`}
              >
                {t.pnl}
              </td>
              <td className={styles.numCol}>{t.commission}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function Holdings({
  summary,
}: {
  summary: BacktestReport['holdings_summary'];
}) {
  return (
    <div className={styles.tablePanel}>
      <h3>持仓分析</h3>
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 16 }}>
        <div>
          <h4 style={{ margin: '0 0 8px', fontSize: 13 }}>行业分布</h4>
          <table className={styles.dataTable}>
            <thead>
              <tr>
                <th>行业</th>
                <th>占比</th>
              </tr>
            </thead>
            <tbody>
              {Object.entries(summary.by_industry).map(([k, v]) => (
                <tr key={k}>
                  <td>{k}</td>
                  <td className={styles.numCol}>{v}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <div>
          <h4 style={{ margin: '0 0 8px', fontSize: 13 }}>持仓天数分布</h4>
          <table className={styles.dataTable}>
            <thead>
              <tr>
                <th>区间</th>
                <th>次数</th>
              </tr>
            </thead>
            <tbody>
              {Object.entries(summary.by_holding_days).map(([k, v]) => (
                <tr key={k}>
                  <td>{k}</td>
                  <td className={styles.numCol}>{v}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </div>
  );
}

function CopyModal({
  form,
  onCancel,
  onConfirm,
}: {
  form: BacktestRequest;
  onCancel: () => void;
  onConfirm: (name: string) => void;
}) {
  const [name, setName] = useState(
    `${form.start_date} 至 ${form.end_date} 的副本`,
  );
  return (
    <div className={styles.modal} role="dialog" aria-label="复制为新回测">
      <div className={styles.modalContent}>
        <div className={styles.modalHeader}>
          <span>复制为新回测</span>
          <button type="button" className={styles.modalClose} onClick={onCancel}>
            ✕
          </button>
        </div>
        <p style={{ margin: 0, fontSize: 13, color: 'var(--body-text-muted)' }}>
          复制会创建一份带有相同参数的配置副本，便于在此基础上微调后重新运行。
        </p>
        <label className={styles.label}>副本名称</label>
        <input
          type="text"
          className={styles.input}
          value={name}
          onChange={(e) => setName(e.target.value)}
          data-testid="copy-name-input"
        />
        <div style={{ display: 'flex', gap: 8, justifyContent: 'flex-end' }}>
          <button type="button" className={styles.toolbarBtn} onClick={onCancel}>
            取消
          </button>
          <button
            type="button"
            className={`${styles.toolbarBtn} ${styles.toolbarBtnPrimary}`}
            onClick={() => onConfirm(name)}
            data-testid="copy-confirm-btn"
          >
            复制
          </button>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/** Track the SVG's actual rendered size so the equity curve draws
 *  at full container width. */
function useChartSize(ref: React.RefObject<SVGSVGElement | null>) {
  const [size, setSize] = useState({ w: 0, h: 0 });
  useEffect(() => {
    if (!ref.current) return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const cr = entry.contentRect;
        setSize({ w: cr.width, h: cr.height });
      }
    });
    ro.observe(ref.current);
    return () => ro.disconnect();
  }, [ref]);
  return size;
}

function toneFor(
  value: string,
  format: 'pct' | 'pct-signed' | undefined,
  integer?: boolean,
): 'up' | 'down' | 'flat' {
  if (integer) return 'flat';
  if (format === 'pct' || format === 'pct-signed') {
    const n = Number(value);
    if (!Number.isFinite(n) || n === 0) return 'flat';
    return n > 0 ? 'up' : 'down';
  }
  return 'flat';
}

function toneClass(tone: 'up' | 'down' | 'flat', s: typeof styles): string {
  if (tone === 'up') return s.up ?? '';
  if (tone === 'down') return s.down ?? '';
  return s.flat ?? '';
}

function formatSignedPercent(raw: string): string {
  const n = Number(raw);
  if (!Number.isFinite(n)) return raw;
  const pct = (n * 100).toFixed(2);
  return `${n > 0 ? '+' : ''}${pct}%`;
}

/** Map a monthly return (-1..1) to a background colour using A-share
 *  red-up / green-down. Saturation grows with magnitude. */
function heatmapBg(v: number): string {
  if (v === 0 || !Number.isFinite(v)) return 'var(--surface-bg)';
  // Clamp to ±0.2 (20%) so a freak 80% month doesn't dominate.
  const clamped = Math.max(-0.2, Math.min(0.2, v));
  const intensity = Math.min(1, Math.abs(clamped) / 0.05);
  if (clamped > 0) {
    // red scale
    return `rgba(200, 50, 58, ${0.15 + intensity * 0.75})`;
  }
  // green scale
  return `rgba(17, 122, 63, ${0.15 + intensity * 0.75})`;
}