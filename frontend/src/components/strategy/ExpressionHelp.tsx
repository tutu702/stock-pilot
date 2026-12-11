/**
 * The expression help —— 可用字段 + 契约常量 + 函数速查（方案 §11.1）。
 *
 * ★ **契约常量表吃的是后端那一份**（`GET /strategies/policy`）：提示词
 *   里的白名单、闸门用的白名单、前端这张表必须是**同一份**（§7.6）——
 *   两份清单漂移一次，人写出来的代码就会被闸门拒掉。
 * ★ 函数速查是**速查**（提示），不是契约 —— 真正被允许的导入 / 调用
 *   在上面那两张表里。
 */

import type { StrategyPolicy } from '../../api/strategies';
import styles from './ExpressionHelp.module.css';

/** The polars expressions a carrier usually needs（速查，不是契约）。 */
const POLARS_FUNCTIONS: Array<[string, string]> = [
  ['pl.col("x")', '取一列'],
  ['pl.lit(1)', '常量'],
  ['pl.rolling_mean(5)', '滚动均值'],
  ['pl.rolling_std(5)', '滚动标准差'],
  ['pl.rolling_max(5) / rolling_min(5)', '滚动极值'],
  ['pl.shift(1)', '前一根 bar 的值'],
  ['pl.pct_change(1)', '涨跌幅'],
  ['pl.quantile(0.8)', '分位数'],
  ['pl.rank()', '截面排名'],
  ['pl.when(...).then(...).otherwise(...)', '条件表达式'],
  ['pl.is_between(a, b)', '区间判断'],
  ['pl.is_null() / not_null()', '缺失值'],
  ['pl.clip(a, b)', '截断'],
  ['& / | / `', '与 / 或 / 非'],
];

export interface ExpressionHelpProps {
  /** The contract the backend published. */
  policy?: StrategyPolicy | null;
  /** Insert a column into the editor. */
  onInsertColumn?: (column: string) => void;
}

export default function ExpressionHelp({ policy, onInsertColumn }: ExpressionHelpProps) {
  if (!policy) return null;
  const columns = policy.columns ?? [];

  return (
    <section className={styles.panel} data-testid="expression-help">
      <div className={styles.block}>
        <h5>可用字段（点一下插进编辑器）</h5>
        <div className={styles.chips} data-testid="help-columns">
          {columns.map((column) => (
            <button
              key={column}
              type="button"
              className={styles.chip}
              onClick={() => onInsertColumn?.(column)}
              data-testid={`help-column-${column}`}
            >
              {column}
            </button>
          ))}
        </div>
        <div className={styles.prefixed}>
          {Object.entries(policy.prefixed_columns ?? {}).map(([prefix, meaning]) => (
            <div key={prefix} className={styles.prefixRow}>
              <code>{prefix}</code>
              <span>{meaning}</span>
            </div>
          ))}
        </div>
      </div>

      <div className={styles.block}>
        <h5>契约常量（模块级声明）</h5>
        <table className={styles.table} data-testid="help-constants">
          <thead>
            <tr>
              <th>常量</th>
              <th>含义</th>
            </tr>
          </thead>
          <tbody>
            {(policy.constants ?? []).map((constant) => (
              <tr key={constant.name}>
                <td>
                  <code>{constant.name}</code>
                </td>
                <td>{constant.meaning}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      <div className={styles.block}>
        <h5>白名单</h5>
        <div className={styles.meta}>
          <span>允许导入：{(policy.policy?.allowed_imports ?? []).join('、') || '—'}</span>
          <span>入口函数：{(policy.entry_points ?? []).join('、') || '—'}</span>
          <span>
            禁止调用：{(policy.policy?.forbidden_calls ?? []).slice(0, 8).join('、') || '—'}
          </span>
          <span>
            禁止模块：{(policy.policy?.forbidden_modules ?? []).slice(0, 8).join('、') || '—'}
          </span>
        </div>
      </div>

      <details className={styles.block}>
        <summary>Polars 函数速查</summary>
        <table className={styles.table} data-testid="help-functions">
          <tbody>
            {POLARS_FUNCTIONS.map(([call, meaning]) => (
              <tr key={call}>
                <td>
                  <code>{call}</code>
                </td>
                <td>{meaning}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </details>
    </section>
  );
}
