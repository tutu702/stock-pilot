/**
 * The static check + the dry run（方案 §11.3 的四步工作流）。
 *
 * ★ **写代码 → 静态校验 → 试运行 → 保存草稿** —— 中间两步的结果都在
 *   这里：静态校验给**带行号**的错误（点一下跳到出错行），干跑给
 *   **命中行数**与运行时的失败（traceback）。
 * ★ 干跑是**动态**的检查（§7.6 的第 6 道闸）：静态过了不代表跑得动。
 */

import { useState } from 'react';

import type {
  StrategyDryRunResult,
  StrategyValidateResult,
} from '../../api/strategies';
import styles from './StrategyValidatePanel.module.css';

export interface StrategyValidatePanelProps {
  /** The static check's result. */
  validation?: StrategyValidateResult | null;
  /** The dry run's result. */
  dryRun?: StrategyDryRunResult | null;
  /** The dry run is running. */
  dryRunning?: boolean;
  /** Jump to the line an error belongs to. */
  onJump?: (line: number) => void;
}

export default function StrategyValidatePanel({
  validation,
  dryRun,
  dryRunning,
  onJump,
}: StrategyValidatePanelProps) {
  const [showRaw, setShowRaw] = useState(false);
  if (!validation && !dryRun) return null;

  const errors = validation?.errors ?? [];
  const warnings = validation?.warnings ?? [];

  return (
    <section className={styles.panel} data-testid="validate-panel">
      {validation && (
        <div className={styles.block}>
          <div className={styles.head}>
            <h4>静态校验</h4>
            <span
              className={validation.ok ? styles.ok : styles.bad}
              data-testid="validate-verdict"
            >
              {validation.ok ? '通过' : `${errors.length} 处问题`}
            </span>
          </div>

          {errors.length > 0 && (
            <ul className={styles.errors} data-testid="validate-errors">
              {errors.map((error, index) => (
                <li key={index} className={styles.error}>
                  {error.line ? (
                    <button
                      type="button"
                      className={styles.jump}
                      onClick={() => onJump?.(error.line as number)}
                      data-testid={`validate-error-line-${error.line}`}
                    >
                      第 {error.line} 行
                    </button>
                  ) : (
                    <span className={styles.noLine}>整份文件</span>
                  )}
                  <span className={styles.message}>{error.message}</span>
                </li>
              ))}
            </ul>
          )}

          {warnings.length > 0 && (
            <ul className={styles.warnings} data-testid="validate-warnings">
              {warnings.map((warning, index) => (
                <li key={index}>{warning}</li>
              ))}
            </ul>
          )}

          {validation.ok && (
            <div className={styles.meta} data-testid="validate-meta">
              <span>后端：{validation.execution_backend || 'polars_expr'}</span>
              <span>依赖列：{validation.required_features.join('、') || '—'}</span>
              <span>预热：{validation.warmup_bars} 根 bar</span>
            </div>
          )}
        </div>
      )}

      {dryRun && (
        <div className={styles.block}>
          <div className={styles.head}>
            <h4>试运行</h4>
            <span
              className={dryRun.ok ? styles.ok : styles.bad}
              data-testid="dry-run-verdict"
            >
              {dryRun.ok ? '跑通' : '失败'}
            </span>
          </div>
          {dryRun.ok ? (
            <div className={styles.meta} data-testid="dry-run-meta">
              <span>命中 {dryRun.matched_rows} 行</span>
              <span>耗时 {dryRun.elapsed_ms} ms</span>
              <span>列：{dryRun.required_features.join('、') || '—'}</span>
            </div>
          ) : (
            <pre className={styles.traceback} data-testid="dry-run-error">
              {dryRun.error?.message ?? '未知错误'}
            </pre>
          )}
          {dryRun.warnings.length > 0 && (
            <ul className={styles.warnings}>
              {dryRun.warnings.map((warning, index) => (
                <li key={index}>{warning}</li>
              ))}
            </ul>
          )}
          {dryRunning && <div className={styles.meta}>试运行中…</div>}
        </div>
      )}

      {showRaw && validation?.meta && (
        <pre className={styles.raw} data-testid="validate-raw">
          {JSON.stringify(validation.meta, null, 2)}
        </pre>
      )}
      <button
        type="button"
        className={styles.rawToggle}
        onClick={() => setShowRaw((show) => !show)}
        data-testid="validate-raw-toggle"
      >
        {showRaw ? '收起解析结果' : '查看解析出的声明'}
      </button>
    </section>
  );
}
