/**
 * The evidence chain's pure helpers (方案 §8.7) — the parts users read.
 *
 * ★ A wrong label here is a wrong **claim**: the limitations are a hard
 *   contract (the frontend renders them as a permanent notice), and the
 *   audit verdict decides whether a red bar shows up.
 *
 * ★ The heatmap colours are token-driven: a hardcoded rgba would drift
 *   from tokens.css, and A-share red-up / green-down must not be
 *   inverted.
 */

import { describe, expect, it } from 'vitest';

import { LookaheadAudit } from '../api/backtest';
import {
  EXIT_REASON_LABELS,
  LIMITATION_LABELS,
  auditHeadline,
  auditVerdict,
  exitReasonLabel,
  heatmapBg,
  heatmapFg,
  limitationLabel,
} from '../lib/backtestEvidence';

function audit(overrides: Partial<LookaheadAudit> = {}): LookaheadAudit {
  return {
    checkpoints: [
      {
        date: '2024-01-10',
        truncated_match: true,
        perturbed_stable: true,
        perturbed_effective: true,
        repeat_match: true,
        max_rel_diff: 0,
        passed: true,
      },
      {
        date: '2024-01-20',
        truncated_match: true,
        perturbed_stable: true,
        perturbed_effective: true,
        repeat_match: true,
        max_rel_diff: 0,
        passed: true,
      },
      {
        date: '2024-01-30',
        truncated_match: true,
        perturbed_stable: true,
        perturbed_effective: true,
        repeat_match: true,
        max_rel_diff: 0,
        passed: true,
      },
    ],
    rtol: 1e-6,
    passed: true,
    skipped: false,
    skip_reason: null,
    failures: [],
    deterministic: true,
    ...overrides,
  };
}

describe('auditVerdict', () => {
  it('warns when the audit did not pass', () => {
    expect(auditVerdict(audit({ passed: false }))).toBe('warn');
  });

  it('is ok when every checkpoint passed', () => {
    expect(auditVerdict(audit())).toBe('ok');
  });

  it('is skipped when the audit was skipped', () => {
    expect(auditVerdict(audit({ skipped: true, skip_reason: '窗口太短' }))).toBe('skipped');
  });

  it('is unknown when there is no audit at all', () => {
    expect(auditVerdict(undefined)).toBe('unknown');
    expect(auditVerdict(null)).toBe('unknown');
  });
});

describe('auditHeadline', () => {
  it('names the suspicion', () => {
    expect(auditHeadline(audit({ passed: false }))).toContain('suspected_lookahead');
  });

  it('counts the checkpoints when it passed', () => {
    expect(auditHeadline(audit())).toContain('3 个截点');
  });

  it('says why it was skipped', () => {
    expect(auditHeadline(audit({ skipped: true, skip_reason: '窗口太短' }))).toContain('窗口太短');
  });
});

describe('limitationLabel', () => {
  it('explains the known limitations', () => {
    expect(limitationLabel('benchmark_unavailable')).not.toBe('benchmark_unavailable');
    expect(LIMITATION_LABELS.benchmark_unavailable).toContain('指数');
  });

  it('shows an unknown key as-is rather than swallowing it', () => {
    // ★ A limitation we cannot explain is still a limitation.
    expect(limitationLabel('some_new_limitation')).toBe('some_new_limitation');
  });

  it('explains the price basis', () => {
    // ★ 信号侧与撮合侧的口径**都要**说出来（§8.3.2）。
    expect(limitationLabel('signal_prices_are_qfq')).toContain('前复权');
    expect(limitationLabel('signal_prices_are_hfq')).toContain('后复权');
    expect(limitationLabel('signal_prices_are_raw')).toContain('未复权');
    expect(limitationLabel('execution_prices_are_raw')).toContain('原始价');
  });

  it('fills the payload of a parameterized limitation', () => {
    // ★ 有些限制项带参数 —— 整串当键查不到，要把「名字」与「参数」分开。
    expect(limitationLabel('adj_factor_chain_absent_for:3')).toContain('3');
    expect(limitationLabel('price_anchor_date:2024-06-01')).toContain('2024-06-01');
    // 参数化但没有登记的 → 仍然原样显示。
    expect(limitationLabel('unknown_with_arg:7')).toBe('unknown_with_arg:7');
  });
});

describe('heatmapBg', () => {
  it('uses the up token for a positive month (A-share red-up)', () => {
    expect(heatmapBg(0.03)).toContain('var(--color-up)');
  });

  it('uses the down token for a negative month (green-down)', () => {
    expect(heatmapBg(-0.03)).toContain('var(--color-down)');
  });

  it('is flat for zero and for nonsense', () => {
    expect(heatmapBg(0)).toBe('var(--surface-bg)');
    expect(heatmapBg(Number.NaN)).toBe('var(--surface-bg)');
  });

  it('clamps a freak month so it does not dominate', () => {
    // 80% and 20% clamp to the same intensity.
    expect(heatmapBg(0.8)).toBe(heatmapBg(0.2));
  });
});

describe('heatmapFg', () => {
  it('switches to the on-heat colour only for a strong month', () => {
    expect(heatmapFg(0.08)).toBe('var(--on-heat)');
    expect(heatmapFg(0.01)).toBe('var(--body-text)');
  });
});

describe('exitReasonLabel', () => {
  it('explains the known exit reasons', () => {
    expect(exitReasonLabel('StopLoss')).toBe('止损');
    expect(EXIT_REASON_LABELS.TrailingStop).toBe('移动止损');
  });

  it('shows an unknown reason as-is', () => {
    expect(exitReasonLabel('SomethingNew')).toBe('SomethingNew');
  });

  it('shows nothing when the engine gave no reason', () => {
    // ★ 引擎没给出场原因时**不要编一个** —— 空就是空。
    expect(exitReasonLabel('')).toBe('');
    expect(exitReasonLabel(undefined)).toBe('');
  });
});

