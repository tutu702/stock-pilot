/**
 * The "create strategy" dialog (方案 §7.6 / §11.3).
 *
 * ★ Two ways in, one dialog:
 *   - **AI 生成** — describe the rules, the model writes the .py carrier,
 *     the six gates (方案 §7.6) run inside the backend, and the user
 *     confirms the source before it is written (写-验-撤).
 *   - **自定义编写** — write the carrier by hand; the dialog only writes
 *     the **skeleton** and hands the user over to the editor.
 *
 * ★ The dialog never writes anything before the user confirms: the AI
 *   path stops at "预览代码" (step 2), and the custom path writes a
 *   skeleton the user is about to edit.
 */

import { useMutation } from '@tanstack/react-query';
import { useEffect, useMemo, useState } from 'react';

import { AiGenerateResult, strategyApi } from '../../api/strategies';

import styles from './CreateStrategyDialog.module.css';

export interface CreateStrategyDialogProps {
  onClose: () => void;
  /** A strategy is ready — the page takes it to the editor. */
  onCreated: (id: string) => void;
  /** The ids already taken (a new carrier must not land on one of them). */
  existingIds?: string[];
}

type Mode = 'ai' | 'custom';
type Direction = 'long' | 'short' | 'monitor';
type Backend = 'polars_expr' | 'matrix_native' | 'minute_filter';

/** The directions the engine can actually run. */
const DIRECTIONS: Array<{ value: Direction; label: string; enabled: boolean; why: string }> = [
  { value: 'long', label: '做多', enabled: true, why: '' },
  { value: 'short', label: '做空', enabled: false, why: '本引擎是纯多头' },
  { value: 'monitor', label: '监控', enabled: false, why: '本引擎只产出选股与回测' },
];

/**
 * The execution backends (方案 §7.0).
 *
 * ★ Only polars_expr is wired up — the other two are declared in the
 *   contract but the engine does not run them yet, so they are shown
 *   **disabled** rather than offered and then failing.
 */
const BACKENDS: Array<{ value: Backend; label: string; enabled: boolean }> = [
  { value: 'polars_expr', label: 'Polars 表达式', enabled: true },
  { value: 'matrix_native', label: '矩阵原生', enabled: false },
  { value: 'minute_filter', label: '一分钟策略', enabled: false },
];

/** How many extra rounds the AI iteration may spend on the dry run. */
const MAX_ITERATE_ROUNDS = 2;

/** Join class names — no template literals (the file is written by a script). */
function cx(...parts: Array<string | false | null | undefined>): string {
  return parts.filter(Boolean).join(' ');
}

/**
 * The slug rule of the backend — lowercase ascii, 2..41 chars.
 * A Chinese name has no ascii in it, so the fallback carries the load.
 */
export function slugFor(name: string): string {
  const ascii = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '');
  const base = ascii.length >= 2 ? ascii : 'custom_strategy';
  return base.slice(0, 41);
}

/** The first free slug — never land on somebody else's strategy. */
export function uniqueSlug(name: string, taken: string[]): string {
  const base = slugFor(name);
  const used = new Set(taken);
  if (!used.has(base)) return base;
  for (let i = 2; i < 100; i++) {
    const candidate = base.slice(0, 38) + '_' + i;
    if (!used.has(candidate)) return candidate;
  }
  return base.slice(0, 36) + '_' + Date.now().toString(36);
}

/** The skeleton the custom path writes — the user edits it afterwards. */
export function skeleton(slug: string, name: string, description: string): string {
  const doc = description || '（还没写描述）';
  return [
    '"""',
    name,
    '',
    doc,
    '',
    '★ 载体是 .py 文件（方案 §7.0）：元数据在 META，入场/出场掩码在',
    '  filter / filter_exit 两个入口函数里。因子由 Rust 侧物化成列下发，',
    '  策略只读列，不重算因子。',
    '"""',
    'import polars as pl',
    '',
    'META: dict = {',
    '    "id": "' + slug + '",',
    '    "name": "' + name + '",',
    '    "description": "' + doc + '",',
    '    "tags": [],',
    '    "category": "custom",',
    '    "asset_types": ["stock"],',
    '    "timeframes": ["1d"],',
    '    "params": [],',
    '    "scoring": {"close": 1.0},',
    '}',
    '',
    '# 表达式后端：入口是 filter(df, params) -> pl.Expr。',
    'EXECUTION_BACKEND = "polars_expr"',
    '',
    'STOP_LOSS = 0.08',
    'MAX_HOLD_DAYS = 10',
    'LOOKBACK_DAYS = 60',
    '',
    'REQUIRED_FEATURES = {"close"}',
    '',
    '',
    'def filter(df: pl.DataFrame, params: dict) -> pl.Expr:',
    '    """入场掩码：在这里写你的选股条件。"""',
    '    return pl.col("close") > 0',
    '',
    '',
    'def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:',
    '    """出场掩码：在这里写出场条件。"""',
    '    return pl.col("close") < 0',
    '',
  ].join('\n');
}

export default function CreateStrategyDialog({
  onClose,
  onCreated,
  existingIds = [],
}: CreateStrategyDialogProps) {
  const [mode, setMode] = useState<Mode>('ai');
  const [step, setStep] = useState<1 | 2>(1);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [direction, setDirection] = useState<Direction>('long');
  const [backend, setBackend] = useState<Backend>('polars_expr');
  const [rules, setRules] = useState('');
  const [iterate, setIterate] = useState(false);
  const [outcome, setOutcome] = useState<AiGenerateResult | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  // Escape closes the dialog — a modal that traps the user is a trap.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  const prompt = useMemo(() => {
    const parts = [
      rules.trim(),
      description.trim() ? '描述：' + description.trim() : '',
      direction === 'long' ? '方向：只做多。' : '',
      backend === 'polars_expr' ? '执行后端：polars_expr（filter(df, params) -> pl.Expr）。' : '',
    ];
    return parts.filter(Boolean).join('\n');
  }, [rules, description, direction, backend]);

  const generate = useMutation({
    mutationFn: async (input: { prompt: string; title: string; iterate: boolean }) => {
      let current = await strategyApi.aiGenerate({
        prompt: input.prompt,
        name: input.title || undefined,
      });
      if (!input.iterate) return current;
      // ★ AI 迭代：干跑失败就把报错带回 AI，再生成（最多两轮）。
      //   干跑是**动态**闸（§7.6 的第 6 道）—— 只有它能把「跑不起来」
      //   这类问题说清楚，静态闸只能看结构。
      for (let round = 0; round < MAX_ITERATE_ROUNDS; round++) {
        const dry = await strategyApi.dryRun({ code: current.code });
        if (dry.ok) return current;
        const message = dry.error?.message ?? '干跑失败';
        current = await strategyApi.aiGenerate({
          prompt:
            input.prompt +
            '\n\n【上一版的干跑报错】\n' +
            message +
            '\n请修正后重新给出完整代码。',
          name: input.title || undefined,
        });
      }
      return current;
    },
    onSuccess: (result) => {
      setOutcome(result);
      setFailure(null);
      setStep(2);
    },
    onError: (error) => {
      // ★ 任何错误都要**看得见** —— 一句「生成失败」等于没说话。
      setFailure(error instanceof Error ? error.message : '生成失败');
    },
  });

  const save = useMutation({
    mutationFn: (payload: { slug: string; code: string; source: string }) =>
      strategyApi.saveCode(payload),
    onSuccess: (result) => {
      onCreated(result.slug);
    },
    onError: (error) => {
      setFailure(error instanceof Error ? error.message : '保存失败');
    },
  });

  // ★ How long the current generation has been running —— the button
  //   says「生成中…」, and a user staring at it needs to know whether it
  //   is working or stuck. (After `generate` — the dependency array is
  //   read during render, so it must not be a temporal-dead-zone hit.)
  const [pendingSeconds, setPendingSeconds] = useState(0);
  useEffect(() => {
    if (!generate.isPending) {
      setPendingSeconds(0);
      return;
    }
    const started = Date.now();
    const timer = setInterval(
      () => setPendingSeconds(Math.floor((Date.now() - started) / 1000)),
      1000,
    );
    return () => clearInterval(timer);
  }, [generate.isPending]);

  const startGenerate = () => {
    setFailure(null);
    generate.mutate({ prompt, title: name.trim(), iterate });
  };

  const startCustom = () => {
    const title = name.trim() || '未命名策略';
    const slug = uniqueSlug(title, existingIds);
    setFailure(null);
    save.mutate({ slug, code: skeleton(slug, title, description.trim()), source: 'custom' });
  };

  const reset = () => {
    setStep(1);
    setOutcome(null);
    setFailure(null);
    setName('');
    setDescription('');
    setRules('');
    setDirection('long');
    setBackend('polars_expr');
    setIterate(false);
  };

  const directionHint = DIRECTIONS.find((d) => d.value === direction)?.why;

  return (
    <div className={styles.overlay} role="dialog" aria-label="创建策略">
      <div className={styles.panel}>
        <header className={styles.header}>
          <div className={styles.modes}>
            <button
              type="button"
              className={cx(styles.mode, mode === 'ai' && styles.modeActive)}
              onClick={() => setMode('ai')}
              data-testid="create-mode-ai"
            >
              ✨ AI 生成
            </button>
            <button
              type="button"
              className={cx(styles.mode, mode === 'custom' && styles.modeActive)}
              onClick={() => setMode('custom')}
              data-testid="create-mode-custom"
            >
              📝 自定义编写
            </button>
          </div>
          <h3 className={styles.title}>创建策略</h3>
          <div className={styles.headerRight}>
            <span className={styles.steps} data-testid="create-steps">
              <span className={cx(styles.step, step === 1 ? styles.stepActive : styles.stepDone)}>
                1
              </span>
              <span className={styles.stepLine} />
              <span className={cx(styles.step, step === 2 && styles.stepActive)}>2</span>
            </span>
            <button
              type="button"
              className={styles.iconButton}
              onClick={onClose}
              aria-label="关闭"
              data-testid="create-close"
            >
              ✕
            </button>
          </div>
        </header>

        {step === 1 ? (
          <>
            <p className={styles.stepsLine}>
              {mode === 'ai'
                ? '✨ 步骤 1 描述策略规则 → 步骤 2 预览代码 → 保存'
                : '📝 步骤 1 填写基本信息 → 步骤 2 编写代码 → 保存'}
            </p>

            <label className={styles.field}>
              <span>策略名称，如：xx策略</span>
              <input
                value={name}
                placeholder="均线突破"
                onChange={(e) => setName(e.target.value)}
                data-testid="create-name"
              />
            </label>

            <label className={styles.field}>
              <span>一句话描述，如：筛选满足 xx 条件的 yy 个股</span>
              <input
                value={description}
                placeholder="站上 20 日均线且量能放大的股票"
                onChange={(e) => setDescription(e.target.value)}
                data-testid="create-description"
              />
            </label>

            <div className={styles.field}>
              <span>策略方向</span>
              <div className={styles.segment} role="group" aria-label="策略方向">
                {DIRECTIONS.map((item) => (
                  <button
                    key={item.value}
                    type="button"
                    className={cx(
                      styles.segmentButton,
                      direction === item.value && styles.segmentActive,
                      !item.enabled && styles.segmentDisabled,
                    )}
                    onClick={() => item.enabled && setDirection(item.value)}
                    disabled={!item.enabled}
                    title={item.why}
                    data-testid={'create-direction-' + item.value}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
              {directionHint && <span className={styles.hint}>{directionHint}</span>}
            </div>

            <div className={styles.field}>
              <span>执行后端</span>
              <div className={styles.segment} role="group" aria-label="执行后端">
                {BACKENDS.map((item) => (
                  <button
                    key={item.value}
                    type="button"
                    className={cx(
                      styles.segmentButton,
                      backend === item.value && styles.segmentActive,
                      !item.enabled && styles.segmentDisabled,
                    )}
                    onClick={() => item.enabled && setBackend(item.value)}
                    disabled={!item.enabled}
                    title={item.enabled ? '' : '本期不支持'}
                    data-testid={'create-backend-' + item.value}
                  >
                    {item.label}
                  </button>
                ))}
              </div>
            </div>

            <label className={styles.field}>
              <span>策略规则</span>
              <textarea
                value={rules}
                rows={6}
                placeholder={
                  '描述你的策略逻辑，AI 会自动提取参数。例如：\n' +
                  '前一交易日满足 xx 且跌幅不低于 x%，今日出现 yy 形态，' +
                  '成交量较前一日放大 z 倍以上，且 close > maN ...'
                }
                onChange={(e) => setRules(e.target.value)}
                data-testid="create-rules"
              />
            </label>

            {mode === 'ai' && (
              <div className={styles.toggleRow}>
                <span className={styles.toggleLabel}>
                  AI 迭代（干跑诊断后自动改写）
                  <span className={styles.hint}>
                    干跑报错时把报错带回 AI 再生成（最多 {MAX_ITERATE_ROUNDS} 轮）
                  </span>
                </span>
                <label className={styles.switch}>
                  <input
                    type="checkbox"
                    checked={iterate}
                    onChange={(e) => setIterate(e.target.checked)}
                    data-testid="create-iterate"
                  />
                  <span className={styles.switchTrack} aria-hidden="true" />
                </label>
              </div>
            )}

            {failure && (
              <p className={styles.error} role="alert" data-testid="create-error">
                {failure}
              </p>
            )}

            <div className={styles.actions}>
              <button
                type="button"
                className={styles.primary}
                onClick={mode === 'ai' ? startGenerate : startCustom}
                disabled={generate.isPending || save.isPending}
                data-testid="create-submit"
              >
                {mode === 'ai'
                  ? generate.isPending
                    ? '生成中…'
                    : outcome
                      ? '✨ 重新生成'
                      : '✨ 生成策略'
                  : save.isPending
                    ? '创建中…'
                    : '创建并编写'}
              </button>
            </div>

            {mode === 'ai' && generate.isPending && (
              <p className={styles.hint} role="status" data-testid="create-pending">
                AI 正在生成（已等待 {pendingSeconds} 秒）—— 大模型通常需要 10–60 秒；
                超过 3 分钟会自己超时并报错，不会一直卡在这里。
              </p>
            )}

            <div className={styles.foot}>
              <button
                type="button"
                className={styles.link}
                onClick={reset}
                data-testid="create-reset"
              >
                重新开始
              </button>
            </div>
          </>
        ) : (
          <>
            <p className={styles.stepsLine}>
              ✨ 步骤 2 预览代码 —— 确认无误后保存，保存走「写-验-撤」
            </p>

            {outcome && (
              <>
                <div className={styles.metaRow}>
                  <span className={styles.badge}>id: {outcome.slug}</span>
                  <span className={styles.badge}>尝试 {outcome.attempts} 次</span>
                  {outcome.gates.map((gate) => (
                    <span
                      key={gate.gate}
                      className={gate.ok ? styles.badgeOk : styles.badgeBad}
                    >
                      {gate.name} {gate.ok ? '✓' : '✗'}
                    </span>
                  ))}
                </div>

                <pre className={styles.code} data-testid="create-code">
                  {outcome.code}
                </pre>

                {outcome.gates.some((gate) => !gate.ok) && (
                  <ul className={styles.problems}>
                    {outcome.gates
                      .filter((gate) => !gate.ok)
                      .flatMap((gate) =>
                        gate.problems.map((problem) => problem + '（闸 ' + gate.gate + '）'),
                      )
                      .map((problem) => (
                        <li key={problem}>{problem}</li>
                      ))}
                  </ul>
                )}

                {outcome.warnings.length > 0 && (
                  <ul className={styles.warnings}>
                    {outcome.warnings.map((warning) => (
                      <li key={warning}>{warning}</li>
                    ))}
                  </ul>
                )}
              </>
            )}

            {failure && (
              <p className={styles.error} role="alert" data-testid="create-error">
                {failure}
              </p>
            )}

            <div className={styles.actions}>
              <button
                type="button"
                className={styles.secondary}
                onClick={() => setStep(1)}
                data-testid="create-back"
              >
                上一步
              </button>
              <button
                type="button"
                className={styles.secondary}
                onClick={startGenerate}
                disabled={generate.isPending}
                data-testid="create-regenerate"
              >
                ✨ 重新生成
              </button>
              <button
                type="button"
                className={styles.primary}
                onClick={() =>
                  outcome &&
                  save.mutate({ slug: outcome.slug, code: outcome.code, source: 'ai' })
                }
                disabled={!outcome || save.isPending}
                data-testid="create-save"
              >
                {save.isPending ? '保存中…' : '保存策略'}
              </button>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
