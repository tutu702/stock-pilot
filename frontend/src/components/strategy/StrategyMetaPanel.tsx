/**
 * The META panel —— the declarations the engine reads（方案 §7.0 / §11.1）。
 *
 * ★ **META 是只读视图**：参数**不由代码里写死**（§11.3「代码与参数的
 *   分离」）—— 参数表单由 `META.params` 自动生成，改参数不用改代码。
 * ★ 风控与预热也在这里（止损 / 止盈 / 最长持有 / 预热天数）—— 它们是
 *   引擎认识的**契约常量**，不是普通的变量。
 */

import type { ParamSpec, StrategyMeta } from '../../api/strategies';
import styles from './StrategyMetaPanel.module.css';

export interface StrategyMetaPanelProps {
  /** The declarations the static check read out of the source. */
  meta?: StrategyMeta | null;
  /** The parameters the user runs with. */
  params?: Record<string, number | string>;
  onParamChange?: (id: string, value: number | string) => void;
  /** The warm-up the engine needs（根 bar）。 */
  warmupBars?: number;
  /** The panel is collapsed（折叠面板）。 */
  defaultOpen?: boolean;
}

export default function StrategyMetaPanel({
  meta,
  params,
  onParamChange,
  warmupBars,
  defaultOpen = true,
}: StrategyMetaPanelProps) {
  if (!meta) return null;
  const specs: ParamSpec[] = meta.params ?? [];
  const scoring = Object.entries(meta.scoring ?? {});

  return (
    <section className={styles.panel} data-testid="meta-panel">
      <div className={styles.head}>
        <h4>声明（META）</h4>
        <span className={styles.id}>{meta.id}</span>
      </div>
      <div className={styles.name}>{meta.name}</div>
      {meta.description && <div className={styles.desc}>{meta.description}</div>}

      <div className={styles.tags} data-testid="meta-tags">
        <span>{(meta.asset_types ?? []).join(' / ') || '—'}</span>
        <span>{(meta.timeframes ?? []).join(' / ') || '—'}</span>
        <span>后端 {meta.execution_backend || 'polars_expr'}</span>
        <span>预热 {warmupBars ?? meta.lookback_days ?? 60} 根</span>
      </div>

      {specs.length > 0 && (
        <div className={styles.block}>
          <h5>参数</h5>
          <div className={styles.params} data-testid="meta-params">
            {specs.map((spec) => (
              <label key={spec.id} className={styles.param}>
                <span className={styles.paramLabel}>{spec.label ?? spec.id}</span>
                <input
                  className={styles.paramInput}
                  type="number"
                  value={String(params?.[spec.id] ?? spec.default ?? '')}
                  min={spec.min}
                  max={spec.max}
                  onChange={(e) =>
                    onParamChange?.(spec.id, Number(e.target.value))
                  }
                  data-testid={`meta-param-${spec.id}`}
                />
                {spec.min !== undefined && spec.max !== undefined && (
                  <span className={styles.paramHint}>
                    {spec.min} ` {spec.max}
                  </span>
                )}
              </label>
            ))}
          </div>
        </div>
      )}

      {scoring.length > 0 && (
        <div className={styles.block}>
          <h5>评分</h5>
          <table className={styles.table} data-testid="meta-scoring">
            <thead>
              <tr>
                <th>因子</th>
                <th>权重</th>
                <th>方向</th>
              </tr>
            </thead>
            <tbody>
              {scoring.map(([factor, weight]) => (
                <tr key={factor}>
                  <td>{factor}</td>
                  <td className={styles.num}>{weight}</td>
                  <td>{meta.scoring_directions?.[factor] ?? 'high'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      <details className={styles.block} open={defaultOpen}>
        <summary>基础过滤与风控</summary>
        <div className={styles.meta} data-testid="meta-basic-filter">
          <span>价格 {meta.basic_filter?.price_min ?? '—'} ` {meta.basic_filter?.price_max ?? '—'}</span>
          <span>市值 {meta.basic_filter?.market_cap_min ?? '—'}</span>
          <span>成交额 {meta.basic_filter?.amount_min ?? '—'}</span>
          <span>排除 ST：{meta.basic_filter?.exclude_st ? '是' : '否'}</span>
          <span>止损 {meta.stop_loss ?? '—'}</span>
          <span>止盈 {meta.take_profit ?? '—'}</span>
          <span>最长持有 {meta.max_hold_days ?? '—'}</span>
          <span>依赖列 {(meta.required_features ?? []).join('、') || '—'}</span>
        </div>
      </details>
    </section>
  );
}
