/**
 * `FactorEditor` — the expression editor (§11.1 / §11.3).
 *
 * The formula is a **Polars expression** (the restricted subset the Rust
 * compiler accepts). Editing it hits `POST /factors/validate`, which is
 * a **compile-time** check — it never executes the expression.
 *
 * The errors come back with a character offset, so the editor can point at
 * the offending token instead of saying "syntax error somewhere".
 *
 * The function panel and the field chips are the **only** source of truth
 * for what a formula may reference — the backend's compile context is the
 * authority, the panel just mirrors it.
 */

import { useCallback, useEffect, useMemo, useState } from 'react';

import { ApiError } from '../../api/error';
import {
  FactorDef,
  FactorDefInput,
  FactorEntry,
  FactorExprError,
  FactorValidation,
  factorsApi,
} from '../../api/factors';

import styles from './FactorEditor.module.css';

interface Props {
  /** The factor being edited — `null` means "create a new one". */
  factor: FactorEntry | null;
  /** Called after a successful save. */
  onSaved?: (def: FactorDef) => void;
  /** Called when the user asks to edit a different factor. */
  onPick?: (id: string) => void;
}

/** The base columns the panel may reference (`panel::BASE_COLUMNS`). */
export const BASE_COLUMNS = [
  'open',
  'high',
  'low',
  'close',
  'volume',
  'amount',
  'prev_close',
  'change_pct',
  'turnover_pct',
  'limit_up',
  'consecutive_limit_ups',
  'pe_ttm',
  'pb',
  'market_cap',
  'float_cap',
  'vwap',
];

/** The Polars subset the compiler accepts (§6.4). */
export const EXPRESSION_FUNCTIONS: Array<{ name: string; usage: string }> = [
  { name: 'rolling_mean', usage: 'rolling_mean(x, 20)' },
  { name: 'rolling_std', usage: 'rolling_std(x, 20)' },
  { name: 'rolling_sum', usage: 'rolling_sum(x, 20)' },
  { name: 'rolling_max', usage: 'rolling_max(x, 20)' },
  { name: 'rolling_min', usage: 'rolling_min(x, 20)' },
  { name: 'rolling_median', usage: 'rolling_median(x, 20)' },
  { name: 'rolling_quantile', usage: 'rolling_quantile(x, 20, 0.5)' },
  { name: 'shift', usage: 'shift(x, 1)' },
  { name: 'diff', usage: 'diff(x, 1)' },
  { name: 'cum_sum', usage: 'cum_sum(x)' },
  { name: 'cum_max', usage: 'cum_max(x)' },
  { name: 'cum_min', usage: 'cum_min(x)' },
  { name: 'ewm_mean', usage: 'ewm_mean(x, 10)' },
  { name: 'ewm_std', usage: 'ewm_std(x, 10)' },
  { name: 'cs_rank', usage: 'cs_rank(x)' },
  { name: 'cs_zscore', usage: 'cs_zscore(x)' },
  { name: 'abs', usage: 'abs(x)' },
  { name: 'log', usage: 'log(x)' },
  { name: 'sqrt', usage: 'sqrt(x)' },
  { name: 'sign', usage: 'sign(x)' },
  { name: 'is_null', usage: 'is_null(x)' },
  { name: 'null_count', usage: 'null_count(x)' },
  { name: 'pow', usage: 'pow(x, 2)' },
  { name: 'clip', usage: 'clip(x, 0, 1)' },
  { name: 'fill_null', usage: 'fill_null(x, 0)' },
  { name: 'when', usage: 'when(cond, a, b)' },
  { name: 'over', usage: 'over(x, "date")' },
];

/** The template a new factor starts from. */
const TEMPLATE = 'rolling_mean(close, 20) / close - 1';

/** The default group key — the backend maps unknown groups to `custom`. */
const DEFAULT_GROUP = 'custom';

export default function FactorEditor({ factor, onSaved, onPick }: Props) {
  const [factorId, setFactorId] = useState(factor?.id ?? '');
  const [label, setLabel] = useState(factor?.label ?? '');
  const [groupKey, setGroupKey] = useState(DEFAULT_GROUP);
  const [direction, setDirection] = useState('unknown');
  const [unit, setUnit] = useState('none');
  const [formula, setFormula] = useState('');
  const [validation, setValidation] = useState<FactorValidation | null>(null);
  const [checking, setChecking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  /** Load the factor into the form whenever the selection changes. */
  useEffect(() => {
    setError(null);
    setNotice(null);
    setValidation(null);
    if (!factor) {
      setFactorId('');
      setLabel('');
      setGroupKey(DEFAULT_GROUP);
      setDirection('unknown');
      setUnit('none');
      setFormula(TEMPLATE);
      return;
    }
    setFactorId(factor.id);
    setLabel(factor.label);
    setGroupKey(factor.group);
    setDirection(factor.direction || 'unknown');
    setUnit(factor.unit || 'none');
    setFormula(
      factor.formula?.kind === 'polars' ? factor.formula.text : TEMPLATE,
    );
  }, [factor]);

  /** The compile check — debounced so typing doesn't spam the API. */
  const check = useCallback(async (text: string) => {
    if (!text.trim()) {
      setValidation(null);
      return;
    }
    setChecking(true);
    try {
      const result = await factorsApi.validate(text);
      setValidation(result);
    } catch (e) {
      setError((e as ApiError)?.message ?? '校验失败');
    } finally {
      setChecking(false);
    }
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void check(formula);
    }, 400);
    return () => window.clearTimeout(timer);
  }, [formula, check]);

  /** The error that sits at (or before) the caret — the one to highlight. */
  const caretError = useMemo<FactorExprError | null>(() => {
    if (!validation || validation.errors.length === 0) return null;
    return validation.errors[0];
  }, [validation]);

  const onSave = async () => {
    setError(null);
    setNotice(null);
    if (!factorId.trim()) {
      setError('因子 id 不能为空');
      return;
    }
    if (!label.trim()) {
      setError('因子显示名不能为空');
      return;
    }
    if (!validation?.ok) {
      setError('公式没通过编译校验，先把错误修掉');
      return;
    }
    const body: FactorDefInput = {
      factor_id: factorId.trim(),
      label: label.trim(),
      group_key: groupKey,
      formula_text: formula,
      direction,
      unit,
      asset_types: ['stock'],
    };
    setSaving(true);
    try {
      const def = factor
        ? await factorsApi.update(factor.id, body)
        : await factorsApi.create(body);
      setNotice(
        factor
          ? `已保存（版本 ${def.version}）—— 公式变更会回落「草稿」，需要重新激活`
          : `已创建 ${def.factor_id}（草稿）`,
      );
      onSaved?.(def);
    } catch (e) {
      setError((e as ApiError)?.message ?? '保存失败');
    } finally {
      setSaving(false);
    }
  };

  const insert = (snippet: string) => {
    setFormula((prev) => (prev.trim() ? `${prev} ${snippet}` : snippet));
  };

  return (
    <div className={styles.wrap} data-testid="factor-editor">
      <div className={styles.form}>
        <label className={styles.field}>
          <span className={styles.label}>因子 id</span>
          <input
            className={styles.input}
            value={factorId}
            disabled={Boolean(factor)}
            placeholder="uf_my_factor"
            onChange={(e) => setFactorId(e.target.value)}
          />
          <span className={styles.hint}>
            自定义因子必须以 <code>uf_</code> 开头；已存在的因子不能改名。
          </span>
        </label>

        <label className={styles.field}>
          <span className={styles.label}>显示名</span>
          <input
            className={styles.input}
            value={label}
            placeholder="20 日均线乖离"
            onChange={(e) => setLabel(e.target.value)}
          />
        </label>

        <label className={styles.field}>
          <span className={styles.label}>分组</span>
          <input
            className={styles.input}
            value={groupKey}
            placeholder="custom"
            onChange={(e) => setGroupKey(e.target.value)}
          />
          <span className={styles.hint}>
            常用分组：momentum / ma_bias / oscillator / trend / volatility / custom。
          </span>
        </label>

        <label className={styles.field}>
          <span className={styles.label}>方向</span>
          <select
            className={styles.input}
            value={direction}
            onChange={(e) => setDirection(e.target.value)}
          >
            <option value="unknown">未知</option>
            <option value="high">越大越好</option>
            <option value="low">越小越好</option>
          </select>
          <span className={styles.hint}>
            方向未知的因子不许进入打分 —— 以检验的 IC 符号为准。
          </span>
        </label>

        <label className={styles.field}>
          <span className={styles.label}>单位</span>
          <select
            className={styles.input}
            value={unit}
            onChange={(e) => setUnit(e.target.value)}
          >
            <option value="none">无</option>
            <option value="ratio">比率</option>
            <option value="percent">百分比</option>
            <option value="price">价格</option>
            <option value="volume">成交量</option>
            <option value="amount">成交额</option>
            <option value="score">打分</option>
          </select>
        </label>

        <label className={`${styles.field} ${styles.fieldWide}`}>
          <span className={styles.label}>公式（Polars 表达式子集）</span>
          <textarea
            className={styles.textarea}
            value={formula}
            spellCheck={false}
            rows={6}
            onChange={(e) => setFormula(e.target.value)}
            aria-label="因子公式"
            data-testid="factor-formula"
          />
        </label>
      </div>

      <aside className={styles.side}>
        <section className={styles.panel}>
          <h3 className={styles.panelTitle}>校验结果</h3>
          {checking ? (
            <p className={styles.hint}>校验中…</p>
          ) : !validation ? (
            <p className={styles.hint}>输入公式后自动校验。</p>
          ) : validation.ok ? (
            <p className={styles.ok} data-testid="formula-ok">
              编译通过 · 预热 {validation.warmup_bars} 根
            </p>
          ) : (
            <ul className={styles.errors} data-testid="formula-errors">
              {validation.errors.map((e, i) => (
                <li key={i} className={styles.errorItem}>
                  <span className={styles.errorCode}>{e.code}</span>
                  <span className={styles.errorMessage}>{e.message}</span>
                  {e.position != null ? (
                    <span className={styles.errorPos}>
                      第 {e.position + 1} 字符
                    </span>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
          {caretError && caretError.position != null ? (
            <p className={styles.hint}>
              出错位置在公式的第 {caretError.position + 1} 个字符。
            </p>
          ) : null}
          {validation && validation.deps.length > 0 ? (
            <div className={styles.deps}>
              <span className={styles.depsLabel}>依赖列</span>
              <div className={styles.chips}>
                {validation.deps.map((d) => (
                  <span key={d} className={styles.chip}>
                    {d}
                  </span>
                ))}
              </div>
            </div>
          ) : null}
        </section>

        <section className={styles.panel}>
          <h3 className={styles.panelTitle}>可用字段</h3>
          <div className={styles.chips}>
            {BASE_COLUMNS.map((c) => (
              <button
                key={c}
                type="button"
                className={styles.chipButton}
                onClick={() => insert(c)}
              >
                {c}
              </button>
            ))}
          </div>
        </section>

        <section className={styles.panel}>
          <h3 className={styles.panelTitle}>函数速查</h3>
          <ul className={styles.fnList}>
            {EXPRESSION_FUNCTIONS.map((f) => (
              <li key={f.name}>
                <button
                  type="button"
                  className={styles.fnButton}
                  onClick={() => insert(f.usage)}
                >
                  <code>{f.usage}</code>
                </button>
              </li>
            ))}
          </ul>
        </section>
      </aside>

      <div className={styles.footer}>
        {error ? (
          <p className={styles.error} role="alert">
            {error}
          </p>
        ) : null}
        {notice ? (
          <p className={styles.notice} role="status">
            {notice}
          </p>
        ) : null}
        <div className={styles.footerActions}>
          {factor ? (
            <button
              type="button"
              className={styles.secondary}
              onClick={() => onPick?.('')}
            >
              新建因子
            </button>
          ) : null}
          <button
            type="button"
            className={styles.primary}
            disabled={saving || !validation?.ok}
            onClick={onSave}
            data-testid="factor-save"
          >
            {factor ? '保存' : '创建'}
          </button>
        </div>
      </div>
    </div>
  );
}
