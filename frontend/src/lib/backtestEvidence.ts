/**
 * The evidence chain's pure helpers (方案 §8.7).
 *
 * ★ These live in their own module so they can be **tested** without
 *   rendering the page: the audit verdict and the limitation labels are
 *   the parts users read, and a wrong label there is a wrong claim.
 *
 * ★ The heatmap colours are **token-driven** (A-share red-up / green-down):
 *   a hardcoded rgba would silently drift from tokens.css.
 */

import { LookaheadAudit } from '../api/backtest';

/** The human-readable labels of the known limitations. */
export const LIMITATION_LABELS: Record<string, string> = {
  benchmark_unavailable: '日线表里没有指数行 —— 本期不产出超额收益，基准收益恒为 0',
  fee_preset_applied_at_run_end: '费用按区间末取一档（引擎的费用参数没有生效日期概念）',
  static_stop_loss_not_enforced: '请求里的静态止损 / 止盈没有进撮合 —— 出场走策略自己的 filter_exit',
  signal_prices_are_qfq: '策略面板用的是**前复权**价 —— 除权日的价格跳空已被抹平',
  signal_prices_are_hfq: '策略面板用的是**后复权**价（与锚点无关）',
  signal_prices_are_raw: '策略面板用的是**未复权**价 —— 除权日的价格跳空是假的',
  execution_prices_are_raw: '撮合与费用一律用**原始价**（成交价必须是交易所的真实价）',
  suspected_lookahead: '前视审计没有通过 —— 结果可能用到了未来数据',
  no_reference_price: '部分交易日缺参考价 —— 该日不可交易',
  monte_carlo_min_samples_is_project_defined: '蒙卡回撤的最小样本数是本项目自定的下限',
  st_status_is_latest_snapshot: 'ST 状态是当前快照，不是历史快照',
  share_capital_is_latest_snapshot: '股本是当前快照，不是历史快照',
  nw_lag_fixed_1_horizon_3_5_optimistic:
    'NW 滞后固定为 1，horizon > 1 时偏乐观',
  adj_events_dropped_see_sync_log: '复权事件可能被数据源丢弃 —— 见同步日志',
};

/**
 * The labels of the limitations that carry a payload.
 *
 * ★ 有些限制项带参数（`adj_factor_chain_absent_for:3`）—— 整串当键
 *   查不到，就把「名字」与「参数」分开查。
 */
export const LIMITATION_PREFIX_LABELS: Record<string, string> = {
  adj_factor_chain_absent_for:
    '{value} 只标的没有除权事件 —— 它们的「复权价」等于原始价',
  price_anchor_date: '前复权锚点：{value}',
  champion_below_min_trades_total:
    '冠军参数的交易数 {value} 不足门槛（已降序垫底）',
};

/**
 * The label of one limitation.
 *
 * ★ An unknown key is shown **as-is** rather than swallowed: a
 *   limitation we cannot explain is still a limitation.
 */
export function limitationLabel(key: string): string {
  const direct = LIMITATION_LABELS[key];
  if (direct) return direct;
  const index = key.indexOf(':');
  if (index > 0) {
    const name = key.slice(0, index);
    const value = key.slice(index + 1);
    const template = LIMITATION_PREFIX_LABELS[name];
    if (template) return template.replace('{value}', value);
  }
  return key;
}

/** The Chinese labels of the exit reasons（方案 §8.2 的取值域）。 */
export const EXIT_REASON_LABELS: Record<string, string> = {
  Signal: '信号',
  StopLoss: '止损',
  TakeProfit: '止盈',
  TrailingStop: '移动止损',
  MaxHold: '到期平仓',
};

/**
 * The label of one exit reason.
 *
 * ★ 空 = 引擎没给（历史结果没有这个字段）—— 那就**不显示**，
 *   不要编一个「信号」出来：出场原因不同，用户的判断完全不同。
 */
export function exitReasonLabel(reason?: string | null): string {
  if (!reason) return '';
  return EXIT_REASON_LABELS[reason] ?? reason;
}

/** The verdict of the lookahead audit. */
export type AuditVerdict = 'unknown' | 'ok' | 'skipped' | 'warn';

/** Read the audit's verdict. */
export function auditVerdict(audit?: LookaheadAudit | null): AuditVerdict {
  if (!audit) return 'unknown';
  if (!audit.passed) return 'warn';
  if (audit.skipped) return 'skipped';
  return 'ok';
}

/** One line describing the verdict — the headline of the evidence panel. */
export function auditHeadline(audit?: LookaheadAudit | null): string {
  switch (auditVerdict(audit)) {
    case 'warn':
      return '疑似前视（suspected_lookahead）';
    case 'skipped':
      return `前视审计已跳过：${audit?.skip_reason ?? '未知原因'}`;
    case 'ok':
      return `前视审计通过：${audit?.checkpoints.length ?? 0} 个截点全部通过`;
    default:
      return '前视审计未运行';
  }
}

/**
 * The background of one heatmap cell.
 *
 * ★ The scale is clamped to ±20% so a freak 80% month doesn't dominate,
 *   and the colours come from the tokens (--color-up / --color-down) —
 *   A-share red-up / green-down.
 */
export function heatmapBg(v: number): string {
  if (v === 0 || !Number.isFinite(v)) return 'var(--surface-bg)';
  const clamped = Math.max(-0.2, Math.min(0.2, v));
  const intensity = Math.min(1, Math.abs(clamped) / 0.05);
  const base = clamped > 0 ? 'var(--color-up)' : 'var(--color-down)';
  const percent = Math.round(15 + intensity * 75);
  return `color-mix(in srgb, ${base} ${percent}%, transparent)`;
}

/** The text colour of one heatmap cell. */
export function heatmapFg(v: number): string {
  return Math.abs(v) > 0.05 ? 'var(--on-heat)' : 'var(--body-text)';
}

