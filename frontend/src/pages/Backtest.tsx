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

import { FormEvent, Fragment, useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery } from '@tanstack/react-query';

import { useBacktestRun } from '../hooks/useBacktestRun';
import { Link, useSearchParams } from 'react-router-dom';

import { ApiError } from '../api/error';
import {
  auditHeadline,
  auditVerdict,
  exitReasonLabel,
  heatmapBg,
  heatmapFg,
  limitationLabel,
} from '../lib/backtestEvidence';
import {
  BACKTEST_DEFAULTS,
  BacktestAttribution,
  BacktestEvidence,
  BacktestParamSchema,
  BacktestRequest,
  BacktestStrategy,
  BacktestReport,
  BacktestStatus,
  BacktestSymbolSummary,
  PriceBasis,
  backtestApi,
  exportBacktestPdf,
  validateBacktest,
} from '../api/backtest';
import styles from './Backtest.module.css';


/** The trades table page size —— 「成交明细」是全量分页（§11.3）。 */
const TRADES_PAGE_SIZE = 50;

/** The kind labels in the history table（方案 §8.10）。 */
const KIND_LABEL: Record<string, string> = {
  backtest: '回测',
  optimize: '参数优化',
  walk_forward: '样本外',
};

export default function BacktestPage() {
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
  const [copyNotice, setCopyNotice] = useState<string | null>(null);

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
  // The polling rule lives in one hook (方案 §11.1) — the optimize page
  // runs the same tasks and must not carry a second copy of the rule.
  const task = useBacktestRun(activeTaskId);

  // Sync the picked strategy (also pulls the schema so the dynamic
  // params form can render).
  //
  // ★ The reference travels with the pick: a **file** strategy has no row
  //   in the `strategy` table, so `strategy_id` alone cannot address it
  //   (方案 §8.9 的「修复 ③」).
  const onPickStrategy = (id: string) => {
    setStrategyId(id);
    const s = strategies.data?.items.find((x) => x.id === id);
    setForm((prev) => ({
      ...prev,
      strategy_id: s?.ref.kind === 'db' ? s.ref.id : null,
      strategy_ref: s?.ref,
    }));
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
    // ★ `form` already carries the right reference (the dropdown id is
    //   NOT the DB uuid for a file strategy — sending it as `strategy_id`
    //   would make the whole request fail to deserialize).
    const next: BacktestRequest = {
      ...form,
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

  // ★ 取消（方案 §8.6 第 1 条）—— 只对**排队中 / 运行中**的任务有效；
  //   已经结束的任务后端答 409（前端把那句话原样显示）。
  const cancelMutation = useMutation({
    mutationFn: (id: string) => backtestApi.cancel(id),
    onSuccess: () => {
      setError(null);
      void task.refetch();
    },
    onError: (e) => setError((e as Error).message ?? '取消失败'),
  });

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

      <div className={styles.modeLinks}>
        {/* M7 —— 参数优化与滚动样本外（方案 §8.10）是一张**独立的页**：
            它要跑很多次回测，混在回测页里会把那页撑爆。 */}
        <Link to="/optimize" className={styles.modeLink} data-testid="backtest-to-optimize">
          参数优化 / 滚动样本外 →
        </Link>
      </div>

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
        isRunning={task.isRunning}
        onRun={onRun}
      />

      <ReportPanel
        status={task.task?.status ?? null}
        progress={task.task?.progress ?? 0}
        report={task.envelope?.report ?? null}
        isError={task.isError}
        onRetry={() => task.refetch()}
        onCancel={
          activeTaskId ? () => cancelMutation.mutate(activeTaskId) : undefined
        }
        cancelling={cancelMutation.isPending}
        onCopy={() => setCopyModalOpen(true)}
        onExportPdf={onExportPdf}
        canExport={task.task?.status === 'success'}
      />

      {copyModalOpen && (
        <CopyModal
          form={form}
          onCancel={() => setCopyModalOpen(false)}
          onConfirm={(newName) => {
            setCopyModalOpen(false);
            // ★ 「复制为新回测」**不是 alert 桩**（方案 §11.4）：复制 =
            //   保留整份配置、清掉当前结果，让用户改完参数直接再跑一次。
            //   后端没有「另存为新任务」的端点（回测任务由「运行」创建），
            //   所以副本是**本地的一份配置** —— 名字只作为用户的标识。
            setActiveTaskId(null);
            setCopyNotice(
              `已复制配置「${newName}」（策略：${currentStrategy?.name ?? strategyId}）—— 可改参数后直接重新运行`,
            );
          }}
        />
      )}

      {copyNotice && (
        <div className={styles.copyNotice} data-testid="copy-notice">
          {copyNotice}
        </div>
      )}

      <HistoryPanel activeTaskId={activeTaskId} onOpen={setActiveTaskId} />
    </div>
  );
}

/**
 * The run history (方案 §11.4) —— 「回测历史 list / delete 已有 API
 * 封装但无 UI」。
 *
 * ★ 点一行 = 打开那次回测（任务 id 就是路由参数）；删除**不可逆**，
 *   所以走二次确认，不做「点一下就没了」。
 */
function HistoryPanel({
  activeTaskId,
  onOpen,
}: {
  activeTaskId: string | null;
  onOpen: (taskId: string) => void;
}) {
  const [page, setPage] = useState(0);
  const history = useQuery({
    queryKey: ['backtest', 'history', page],
    queryFn: () => backtestApi.list({ page: page + 1, page_size: 10 }),
  });
  const removeMutation = useMutation({
    mutationFn: (id: string) => backtestApi.remove(id),
    onSuccess: () => {
      history.refetch();
    },
  });

  const items = history.data?.items ?? [];
  const total = history.data?.total ?? 0;

  return (
    <section className={styles.history} data-testid="backtest-history">
      <div className={styles.historyHead}>
        <span className={styles.sectionTitle}>回测历史（{total}）</span>
        <div className={styles.historyPager}>
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={() => setPage((p) => Math.max(0, p - 1))}
            disabled={page === 0}
          >
            上一页
          </button>
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={() => setPage((p) => p + 1)}
            disabled={(page + 1) * 10 >= total}
          >
            下一页
          </button>
        </div>
      </div>

      {items.length === 0 ? (
        <div className={styles.historyEmpty}>还没有回测记录。</div>
      ) : (
        <table className={styles.dataTable}>
          <thead>
            <tr>
              <th>创建时间</th>
              <th>类型</th>
              <th>区间</th>
              <th>状态</th>
              <th>运行指纹</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {items.map((item) => (
              <tr
                key={item.id}
                className={item.id === activeTaskId ? styles.historyActive : undefined}
              >
                <td>
                  <button
                    type="button"
                    className={styles.linkBtn}
                    onClick={() => onOpen(item.id)}
                  >
                    {item.created_at.replace('T', ' ').slice(0, 19)}
                  </button>
                </td>
                <td>
                  <span className={styles.kindBadge}>{KIND_LABEL[item.kind] ?? item.kind}</span>
                </td>
                <td>
                  {item.start_date} → {item.end_date}
                </td>
                <td>{item.status}</td>
                <td title={item.lock_hash ?? undefined}>
                  {item.lock_hash ? `${item.lock_hash.slice(0, 12)}…` : '—'}
                </td>
                <td>
                  <button
                    type="button"
                    className={styles.toolbarBtn}
                    onClick={() => {
                      if (window.confirm('删除这条回测记录？该操作不可撤销。')) {
                        removeMutation.mutate(item.id);
                      }
                    }}
                    data-testid={`delete-${item.id}`}
                  >
                    删除
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </section>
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
  // ★ 文件策略与 DB 策略**都能**回测（方案 §8.9 的「修复 ③」）——
  //   旧的 `format !== 'engine'` 禁用标记随之取消。
  const current = strategies.find((s) => s.id === strategyId);
  const runnable = true;

  return (
    <form
      className={styles.config}
      onSubmit={onRun}
      // ★ **不让浏览器接管校验**（与登录 / 注册那几个表单同一条纪律）：
     //   原生约束校验有两条会**静默拦住提交**的规矩 ——
     //   ① `step` 网格：佣金默认 0.00025 在 `step="0.0001"` 的网格**中间**，
     //      浏览器直接弹「请输入有效值。两个最接近的有效值分别为0.0002和0.0003」，
     //      **表单根本提交不了**（应用层的校验压根没机会跑）；
     //   ② `min/max` 越界：弹的是浏览器的原生气泡，而不是我们自己的
     //      「字段: 原因」。
     //   ⇒ 校验的权威只有一处：**`validateBacktest`**（它镜像后端的规则）。
     //     浏览器那些约束仍在输入框上（min/max 照旧挡着越界输入），
     //     只是不再**替我们做决定**。
      noValidate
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
            value={form.start_date}
            onChange={(e) => onChange({ ...form, start_date: e.target.value })}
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
        {/* ★ 两道闸都说清楚：前端这一道是 SPEC §4.8 的 5 年上限，
            后端还有一道**区间护栏**（默认 500 个交易日 ≈ 2 年）——
            只写前者，用户会以为 4 年能跑，跑完才被后端拒。 */}
        <span className={styles.paramHint}>
          起止 ≤ 5 年（SPEC §4.8）· 实际受后端区间护栏限制（默认 500 个交易日 ≈ 2 年）
        </span>
      </div>

      <div className={styles.section}>
        <span className={styles.sectionTitle}>价格口径</span>
        <select
          className={styles.select}
          value={form.price_basis}
          onChange={(e) =>
            onChange({ ...form, price_basis: e.target.value as PriceBasis })
          }
          data-testid="price-basis"
        >
          <option value="qfq">前复权（默认）</option>
          <option value="hfq">后复权</option>
          <option value="raw">不复权</option>
        </select>
        <span className={styles.paramHint}>
          信号（因子 / 掩码）用复权连续价，撮合与费用一律用原始价。
        </span>
        {form.price_basis === 'qfq' && (
          <div className={styles.anchorRow}>
            <span className={styles.paramHint}>锚点</span>
            <input
              type="date"
              className={styles.input}
              value={form.price_anchor_date ?? ''}
              onChange={(e) =>
                onChange({
                  ...form,
                  price_anchor_date: e.target.value || null,
                })
              }
              data-testid="price-anchor"
            />
            <span className={styles.paramHint}>留空 = 区间末日</span>
          </div>
        )}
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
            label="移动止损"
            value={form.trailing_stop_pct}
            min={0}
            max={0.5}
            step="0.01"
            onChange={(v) => onChange({ ...form, trailing_stop_pct: v })}
            testId="trailing-stop-pct"
          />
          <NumberField
            label="最长持有（交易日）"
            value={String(form.max_hold_days)}
            min={0}
            max={500}
            step="1"
            onChange={(v) => onChange({ ...form, max_hold_days: parseInt(v, 10) || 0 })}
            testId="max-hold-days"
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
  onCancel,
  cancelling = false,
  onCopy,
  onExportPdf,
  canExport,
}: {
  status: BacktestStatus | null;
  progress: number;
  report: BacktestReport | null;
  isError: boolean;
  onRetry: () => void;
  /** Cancel the running task (方案 §8.6 第 1 条) —— undefined = 没有可取消的. */
  onCancel?: () => void;
  cancelling?: boolean;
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
            {onCancel && (
              <button
                type="button"
                className={styles.toolbarBtn}
                onClick={onCancel}
                disabled={cancelling}
                data-testid="backtest-cancel"
              >
                {cancelling ? '取消中…' : '取消'}
              </button>
            )}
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

      {status === 'cancelled' && (
        <div className={styles.notice} role="status" data-testid="backtest-cancelled">
          回测已取消。
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={onRetry}
            data-testid="retry-btn"
            style={{ marginLeft: 12 }}
          >
            重跑
          </button>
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

/**
 * The tabs of the report view（方案 §11.3 的「回测结果」行）。
 *
 * ★ 四个 tab：净值与回撤 · 成交明细 · 分标的 · 因子归因。
 *   证据链（口径说明 / 前视警报）**常驻在 tab 之上** —— 它不是某个
 *   tab 的内容，是这份结果的**前提**。
 */
const REPORT_TABS = [
  { id: 'equity', label: '净值与回撤' },
  { id: 'trades', label: '成交明细' },
  { id: 'symbols', label: '分标的' },
  { id: 'attribution', label: '因子归因' },
] as const;

type ReportTab = (typeof REPORT_TABS)[number]['id'];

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
  const [tab, setTab] = useState<ReportTab>('equity');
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
        <MetricCard label="最大回撤" value={report.metrics.max_drawdown} format="pct-signed" />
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
        {/* ★ 蒙卡回撤（自助法，种子写死 ⇒ 可复现）—— 方案 §11.3 的指标卡。 */}
        <MetricCard
          label="蒙卡回撤 p50"
          value={report.metrics.mc_dd_p50 ?? '—'}
          format={report.metrics.mc_dd_p50 ? 'pct-signed' : undefined}
        />
        <MetricCard
          label="蒙卡回撤 p95"
          value={report.metrics.mc_dd_p95 ?? '—'}
          format={report.metrics.mc_dd_p95 ? 'pct-signed' : undefined}
        />
      </div>

      <EvidencePanel evidence={report.evidence} />

      <div className={styles.tabBar} role="tablist" data-testid="report-tabs">
        {REPORT_TABS.map((entry) => (
          <button
            key={entry.id}
            type="button"
            role="tab"
            aria-selected={tab === entry.id}
            className={
              tab === entry.id
                ? `${styles.tabBtn} ${styles.tabBtnActive}`
                : styles.tabBtn
            }
            onClick={() => setTab(entry.id)}
            data-testid={`report-tab-${entry.id}`}
          >
            {entry.label}
          </button>
        ))}
      </div>

      {tab === 'equity' && (
        <div className={styles.tabPanel} role="tabpanel" data-testid="report-panel-equity">
          <EquityCurve points={report.equity_curve} />
          <Heatmap data={report.heatmap} />
          <Holdings summary={report.holdings_summary} />
        </div>
      )}

      {tab === 'trades' && (
        <div className={styles.tabPanel} role="tabpanel" data-testid="report-panel-trades">
          <TradesTable trades={report.trades} />
        </div>
      )}

      {tab === 'symbols' && (
        <div className={styles.tabPanel} role="tabpanel" data-testid="report-panel-symbols">
          <SymbolBreakdown symbols={report.holdings_summary.by_symbol ?? []} />
        </div>
      )}

      {tab === 'attribution' && (
        <div className={styles.tabPanel} role="tabpanel" data-testid="report-panel-attribution">
          <AttributionPanel attribution={report.attribution} />
        </div>
      )}
    </>
  );
}

/**
 * The per-instrument breakdown —— 「分标的」tab（方案 §11.3）。
 *
 * ★ 口径在 Rust 侧算好（`metrics::by_symbol`）：笔数、胜率、持仓天数与
 *   指标卡的胜率**同源**（同一份配对），前端不再自己判胜负。
 */
function SymbolBreakdown({ symbols }: { symbols: BacktestSymbolSummary[] }) {
  return (
    <div className={styles.tablePanel} data-testid="symbols-panel">
      <h3>分标的（{symbols.length} 只）</h3>
      {symbols.length === 0 ? (
        <div className={styles.emptyHint}>没有已平仓的记录 —— 分标的至少要有一笔平仓。</div>
      ) : (
        <table className={styles.dataTable}>
          <thead>
            <tr>
              <th>代码</th>
              <th>平仓笔数</th>
              <th>胜率</th>
              <th>净盈亏</th>
              <th>平均持仓天数</th>
            </tr>
          </thead>
          <tbody>
            {symbols.map((row) => (
              <tr key={row.code}>
                <td>{row.code}</td>
                <td className={styles.numCol}>{row.trades}</td>
                <td className={styles.numCol}>{(row.win_rate * 100).toFixed(1)}%</td>
                <td
                  className={`${styles.numCol} ${toneClass(toneFor(String(row.pnl), 'pct-signed'), styles)}`}
                >
                  {row.pnl.toFixed(2)}
                </td>
                <td className={styles.numCol}>{row.avg_holding_days.toFixed(1)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

/**
 * The factor attribution —— 「因子归因」tab（方案 §3.8 / §11.3）。
 *
 * ★ 对比**盈利单与亏损单入场信号日**的因子均值：胜/亏的判据与指标卡的
 *   胜率同源（Rust 侧的同一份配对），两边对得上。
 * ★ 差值用红涨绿跌（`--up` / `--down`）：正值偏利好盈利单。
 */
function AttributionPanel({ attribution }: { attribution?: BacktestAttribution }) {
  if (!attribution) {
    return (
      <div className={styles.tablePanel} data-testid="attribution-panel">
        <h3>因子归因</h3>
        <div className={styles.emptyHint}>
          这份结果没有归因数据 —— 历史回测没有这一列（不是「归因结果为空」）。
        </div>
      </div>
    );
  }
  return (
    <div className={styles.tablePanel} data-testid="attribution-panel">
      <h3>因子归因（盈利单 {attribution.wins} 笔 · 亏损单 {attribution.losses} 笔）</h3>
      <div className={styles.emptyHint}>
        对比盈利单与亏损单**入场信号日**的因子均值 —— 因子值来自入场候选快照，零额外计算。
      </div>
      {attribution.factors.length === 0 ? (
        <div className={styles.emptyHint}>没有可归因的因子。</div>
      ) : (
        <table className={styles.dataTable}>
          <thead>
            <tr>
              <th>因子</th>
              <th>盈利单均值</th>
              <th>亏损单均值</th>
              <th>差值</th>
              <th>样本</th>
            </tr>
          </thead>
          <tbody>
            {attribution.factors.map((row) => (
              <tr key={row.factor}>
                <td>{row.factor}</td>
                <td className={styles.numCol}>{row.win_mean ?? '—'}</td>
                <td className={styles.numCol}>{row.loss_mean ?? '—'}</td>
                <td
                  className={`${styles.numCol} ${toneClass(toneFor(row.delta ?? '0', 'pct-signed'), styles)}`}
                >
                  {row.delta ?? '—'}
                </td>
                <td className={styles.numCol}>{row.samples}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {attribution.skipped.length > 0 && (
        <ul className={styles.skippedList} data-testid="attribution-skipped">
          {attribution.skipped.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>
      )}
    </div>
  );
}

/**
 * The evidence chain (方案 §8.7) —— 前视审计、口径说明与运行指纹。
 *
 * ★ 前视审计没通过 = **红条常驻**：后端把结果标成
 *   `suspected_lookahead`，前端必须把它显示出来 —— 一条被藏起来的
 *   前视警报等于没有警报。
 * ★ `limitations` 是**硬约定**：口径不全就该说出来，而不是让人
 *   以为「基准收益是 0」是因为策略没赚钱。
 */
function EvidencePanel({ evidence }: { evidence?: BacktestEvidence }) {
  if (!evidence) return null;
  const audit = evidence.lookahead_audit;
  const limitations = evidence.limitations ?? [];
  if (!audit && limitations.length === 0 && !evidence.lock_hash) return null;

  const verdict = auditVerdict(audit);
  const suspicious = verdict === 'warn';

  return (
    <section className={styles.evidence} data-testid="evidence-panel">
      {suspicious && (
        <div className={styles.evidenceDanger} data-testid="lookahead-warning">
          <strong>{auditHeadline(audit)}</strong>
          <div>
            前视审计没有通过：截点之前的逐日净值在截断 / 扰动重跑后发生了变化。
            这份回测的结果不可直接采信，请先看策略的因子是否用到了未来数据。
          </div>
          {audit?.failures.map((reason) => (
            <div key={reason} className={styles.evidenceReason}>
              · {reason}
            </div>
          ))}
        </div>
      )}

      {audit && !suspicious && (
        <div className={styles.evidenceOk} data-testid="lookahead-ok">
          {auditHeadline(audit)}
        </div>
      )}

      {audit && audit.checkpoints.length > 0 && (
        <div className={styles.evidenceTableWrap}>
          <table className={styles.evidenceTable}>
            <thead>
              <tr>
                <th>截点</th>
                <th>截断重跑</th>
                <th>扰动重跑</th>
                <th>扰动有效</th>
                <th>可复现</th>
              </tr>
            </thead>
            <tbody>
              {audit.checkpoints.map((checkpoint) => (
                <tr key={checkpoint.date}>
                  <td>{checkpoint.date}</td>
                  <td>{checkpoint.truncated_match ? '通过' : '未通过'}</td>
                  <td>{checkpoint.perturbed_stable ? '通过' : '未通过'}</td>
                  <td>{checkpoint.perturbed_effective ? '有效' : '空对照'}</td>
                  <td>{checkpoint.repeat_match ? '一致' : '不一致'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {limitations.length > 0 && (
        <div className={styles.evidenceLimits}>
          <div className={styles.evidenceTitle}>口径说明（limitations）</div>
          <ul className={styles.evidenceList}>
            {limitations.map((item) => (
              <li key={item} title={item}>
                {limitationLabel(item)}
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className={styles.evidenceMeta}>
        {evidence.semantics_version && <span>口径版本 {evidence.semantics_version}</span>}
        {evidence.engine_version && <span>引擎 {evidence.engine_version}</span>}
        {evidence.lock_hash && (
          <span title="同 lock_hash ⇒ 同一次运行">运行指纹 {evidence.lock_hash.slice(0, 12)}…</span>
        )}
      </div>
    </section>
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
  const [hover, setHover] = useState<number | null>(null);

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

  // ★ 坐标轴与 tooltip（方案 §11.4）：一条没有刻度的曲线没法读 ——
  //   「涨了多少」与「什么时候涨的」是回测结果的第一眼信息。
  const yTicks = [maxY, (maxY + minY) / 2, minY];
  const xTicks = [points[0], points[Math.floor(points.length / 2)], points[points.length - 1]];

  const onMove = (event: React.MouseEvent<SVGSVGElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    const x = event.clientX - rect.left;
    // The nearest point by the x axis — the curve is monotonic in time.
    let nearest = 0;
    let best = Infinity;
    points.forEach((_p, i) => {
      const distance = Math.abs(sx(xs[i]) - x);
      if (distance < best) {
        best = distance;
        nearest = i;
      }
    });
    setHover(nearest);
  };

  return (
    <div className={styles.chartPanel}>
      <h3>资金曲线 vs 基准</h3>
      <svg
        ref={ref}
        className={styles.equityChart}
        data-testid="equity-chart"
        onMouseMove={onMove}
        onMouseLeave={() => setHover(null)}
      >
        {size.w > 0 && (
          <>
            {/* The y axis — the value scale. */}
            {yTicks.map((tick) => (
              <g key={`y-${tick}`}>
                <line
                  x1={16}
                  x2={size.w - 16}
                  y1={sy(tick)}
                  y2={sy(tick)}
                  stroke="var(--border-color)"
                  strokeWidth={1}
                  strokeDasharray="2 4"
                />
                <text x={4} y={sy(tick) + 4} className={styles.axisLabel}>
                  {tick.toFixed(0)}
                </text>
              </g>
            ))}
            <path d={eqPath} stroke="var(--color-primary-500)" strokeWidth={2} fill="none" />
            <path
              d={bnPath}
              stroke="var(--body-text-muted)"
              strokeWidth={1.5}
              fill="none"
              strokeDasharray="4 4"
            />
            {/* The hovered point + its crosshair. */}
            {hover !== null && (
              <g data-testid="equity-crosshair">
                <line
                  x1={sx(xs[hover])}
                  x2={sx(xs[hover])}
                  y1={16}
                  y2={size.h - 16}
                  stroke="var(--border-color)"
                  strokeWidth={1}
                />
                <circle cx={sx(xs[hover])} cy={sy(equities[hover])} r={3.5} fill="var(--color-primary-500)" />
              </g>
            )}
          </>
        )}
      </svg>
      {hover !== null && (
        <div className={styles.chartTooltip} data-testid="equity-tooltip">
          <span>{points[hover].ts}</span>
          <span>策略 {points[hover].equity}</span>
          <span>基准 {points[hover].benchmark}</span>
        </div>
      )}
      <div className={styles.chartAxis}>
        {xTicks.map((point, i) => (
          <span key={`x-${i}-${point.ts}`}>{point.ts}</span>
        ))}
      </div>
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
          <Fragment key={y}>
            <div className={styles.heatmapLabel}>{y}</div>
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
                  style={{
                    background: bg,
                    color: heatmapFg(v),
                  }}
                  title={`${y}-${m}: ${raw}`}
                >
                  {raw}
                </div>
              );
            })}
          </Fragment>
        ))}
      </div>
    </div>
  );
}

/**
 * The trades —— 「成交明细」tab（方案 §11.3：**全量分页**，不止 50 笔）。
 */
function TradesTable({ trades }: { trades: BacktestReport['trades'] }) {
  const [page, setPage] = useState(0);
  const pageSize = TRADES_PAGE_SIZE;
  const pages = Math.max(1, Math.ceil(trades.length / pageSize));
  const current = Math.min(page, pages - 1);
  const rows = trades.slice(current * pageSize, (current + 1) * pageSize);
  return (
    <div className={styles.tablePanel} data-testid="trades-table">
      <div className={styles.tableHead}>
        <h3>成交明细（{trades.length} 笔）</h3>
        <div className={styles.pager}>
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={() => setPage(current - 1)}
            disabled={current === 0}
            data-testid="trades-prev"
          >
            上一页
          </button>
          <span className={styles.pagerLabel} data-testid="trades-page">
            第 {current + 1} / {pages} 页
          </span>
          <button
            type="button"
            className={styles.toolbarBtn}
            onClick={() => setPage(current + 1)}
            disabled={current >= pages - 1}
            data-testid="trades-next"
          >
            下一页
          </button>
        </div>
      </div>
      <table className={styles.dataTable}>
        <thead>
          <tr>
            <th>时间</th>
            <th>代码</th>
            <th>方向</th>
              <th>出场原因</th>
            <th>价格</th>
            <th>数量</th>
            <th>盈亏</th>
            <th>手续费</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((t, i) => (
            <tr key={i}>
              <td>{t.ts}</td>
              <td>{t.code}</td>
              <td>{t.side === 'buy' ? '买入' : '卖出'}</td>
                <td>{exitReasonLabel(t.exit_reason)}</td>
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
