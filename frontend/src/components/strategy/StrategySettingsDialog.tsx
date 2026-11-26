/**
 * Strategy settings dialog.
 *
 * Three sections:
 *   1. 基础参数 — the baseline filter (price, market cap, amount, boards)
 *   2. 策略参数 — the parameters the strategy declares
 *   3. 评分     — the weight and direction of every scoring factor
 *
 * The dialog only edits the user's own overrides — the strategy document
 * on disk stays untouched.
 */

import { useMemo, useState } from 'react';

import {
  BOARD_OPTIONS,
  ScoreDirection,
  StrategyConfigPayload,
  StrategyDetail,
  validateParams,
  validateScoring,
} from '../../api/strategies';

import styles from './StrategySettingsDialog.module.css';

export interface StrategySettingsDialogProps {
  detail: StrategyDetail;
  /** Persist the user's overrides. */
  onSave: (payload: StrategyConfigPayload) => Promise<void> | void;
  /** Restore the strategy defaults. */
  onReset: () => Promise<void> | void;
  onClose: () => void;
  saving?: boolean;
  error?: string | null;
}

type FilterForm = {
  price_min: string;
  price_max: string;
  market_cap_min: string;
  amount_min: string;
  exclude_st: boolean;
  boards: string[];
};

function num(value: number | null | undefined): string {
  return value === null || value === undefined ? '' : String(value);
}

function toNumber(raw: string): number | undefined {
  if (raw.trim() === '') return undefined;
  const n = Number(raw);
  return Number.isFinite(n) ? n : undefined;
}

export default function StrategySettingsDialog({
  detail,
  onSave,
  onReset,
  onClose,
  saving = false,
  error = null,
}: StrategySettingsDialogProps) {
  const [filter, setFilter] = useState<FilterForm>({
    price_min: num(detail.basic_filter.price_min),
    price_max: num(detail.basic_filter.price_max),
    market_cap_min: num(detail.basic_filter.market_cap_min),
    amount_min: num(detail.basic_filter.amount_min),
    exclude_st: detail.basic_filter.exclude_st ?? true,
    boards: detail.basic_filter.boards ?? [],
  });
  const [params, setParams] = useState<Record<string, unknown>>(
    () => ({ ...detail.params_defaults }),
  );
  const [scoring, setScoring] = useState<Record<string, number>>({
    ...detail.scoring,
  });
  const [directions, setDirections] = useState<Record<string, ScoreDirection>>({
    ...detail.scoring_directions,
  });
  const [stopLoss, setStopLoss] = useState(num(detail.stop_loss));
  const [maxHoldDays, setMaxHoldDays] = useState(num(detail.max_hold_days));
  const [displayLimit, setDisplayLimit] = useState(num(detail.display_limit));

  const paramCheck = useMemo(
    () => validateParams(detail.params, params),
    [detail.params, params],
  );
  const scoringCheck = useMemo(() => validateScoring(scoring), [scoring]);

  const toggleBoard = (board: string) => {
    setFilter((prev) => ({
      ...prev,
      boards: prev.boards.includes(board)
        ? prev.boards.filter((b) => b !== board)
        : [...prev.boards, board],
    }));
  };

  const submit = () => {
    if (!paramCheck.ok || !scoringCheck.ok) return;
    const payload: StrategyConfigPayload = {
      params,
      basic_filter: {
        price_min: toNumber(filter.price_min) ?? null,
        price_max: toNumber(filter.price_max) ?? null,
        market_cap_min: toNumber(filter.market_cap_min) ?? null,
        amount_min: toNumber(filter.amount_min) ?? null,
        exclude_st: filter.exclude_st,
        boards: filter.boards,
      },
      scoring,
      scoring_directions: directions,
      stop_loss: toNumber(stopLoss) ?? null,
      max_hold_days: toNumber(maxHoldDays) ?? null,
      display_limit: toNumber(displayLimit) ?? null,
    };
    void onSave(payload);
  };

  return (
    <div className={styles.overlay} role="dialog" aria-modal="true">
      <div className={styles.panel}>
        <header className={styles.header}>
          <div>
            <h2 className={styles.title}>{detail.name} · 设置</h2>
            <p className={styles.subtitle}>{detail.description}</p>
          </div>
          <button
            type="button"
            className={styles.close}
            onClick={onClose}
            aria-label="关闭"
            data-testid="strategy-settings-close"
          >
            ✕
          </button>
        </header>

        <div className={styles.body}>
          {/* ── 基础参数 ───────────────────────────────────────────── */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>基础参数</h3>
            <div className={styles.grid}>
              <label className={styles.field}>
                <span>价格下限</span>
                <input
                  type="number"
                  value={filter.price_min}
                  onChange={(e) =>
                    setFilter((prev) => ({ ...prev, price_min: e.target.value }))
                  }
                  data-testid="filter-price-min"
                />
              </label>
              <label className={styles.field}>
                <span>价格上限</span>
                <input
                  type="number"
                  value={filter.price_max}
                  onChange={(e) =>
                    setFilter((prev) => ({ ...prev, price_max: e.target.value }))
                  }
                  data-testid="filter-price-max"
                />
              </label>
              <label className={styles.field}>
                <span>总市值下限（元）</span>
                <input
                  type="number"
                  value={filter.market_cap_min}
                  onChange={(e) =>
                    setFilter((prev) => ({ ...prev, market_cap_min: e.target.value }))
                  }
                  data-testid="filter-market-cap"
                />
              </label>
              <label className={styles.field}>
                <span>成交额下限（元）</span>
                <input
                  type="number"
                  value={filter.amount_min}
                  onChange={(e) =>
                    setFilter((prev) => ({ ...prev, amount_min: e.target.value }))
                  }
                  data-testid="filter-amount"
                />
              </label>
            </div>
            <label className={styles.checkbox}>
              <input
                type="checkbox"
                checked={filter.exclude_st}
                onChange={(e) =>
                  setFilter((prev) => ({ ...prev, exclude_st: e.target.checked }))
                }
                data-testid="filter-exclude-st"
              />
              <span>排除 ST / *ST / 退市股</span>
            </label>
            <div className={styles.boards}>
              {BOARD_OPTIONS.map((board) => (
                <label key={board.value} className={styles.checkbox}>
                  <input
                    type="checkbox"
                    checked={filter.boards.includes(board.value)}
                    onChange={() => toggleBoard(board.value)}
                    data-testid={`filter-board-${board.value}`}
                  />
                  <span>{board.label}</span>
                </label>
              ))}
            </div>
          </section>

          {/* ── 策略参数 ───────────────────────────────────────────── */}
          {detail.params.length > 0 && (
            <section className={styles.section}>
              <h3 className={styles.sectionTitle}>策略参数</h3>
              <div className={styles.grid}>
                {detail.params.map((spec) => (
                  <label key={spec.id} className={styles.field}>
                    <span>{spec.label || spec.id}</span>
                    {spec.type === 'select' ? (
                      <select
                        value={String(params[spec.id] ?? spec.default ?? '')}
                        onChange={(e) =>
                          setParams((prev) => ({ ...prev, [spec.id]: e.target.value }))
                        }
                        data-testid={`param-${spec.id}`}
                      >
                        {(spec.options ?? []).map((option) => (
                          <option key={String(option.value)} value={String(option.value)}>
                            {option.label}
                          </option>
                        ))}
                      </select>
                    ) : spec.type === 'bool' ? (
                      <input
                        type="checkbox"
                        checked={Boolean(params[spec.id] ?? spec.default)}
                        onChange={(e) =>
                          setParams((prev) => ({ ...prev, [spec.id]: e.target.checked }))
                        }
                        data-testid={`param-${spec.id}`}
                      />
                    ) : (
                      <input
                        type="number"
                        value={String(params[spec.id] ?? spec.default ?? '')}
                        min={spec.min}
                        max={spec.max}
                        onChange={(e) =>
                          setParams((prev) => ({ ...prev, [spec.id]: Number(e.target.value) }))
                        }
                        data-testid={`param-${spec.id}`}
                      />
                    )}
                    {spec.description && (
                      <small className={styles.hint}>{spec.description}</small>
                    )}
                  </label>
                ))}
              </div>
              {!paramCheck.ok && (
                <p className={styles.error} data-testid="params-error">
                  参数 {paramCheck.field} {paramCheck.reason}
                </p>
              )}
            </section>
          )}

          {/* ── 评分 ───────────────────────────────────────────────── */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>评分</h3>
            <table className={styles.scoringTable}>
              <thead>
                <tr>
                  <th>因子</th>
                  <th>权重</th>
                  <th>方向</th>
                </tr>
              </thead>
              <tbody>
                {Object.keys(scoring).map((factor) => (
                  <tr key={factor}>
                    <td>{factor}</td>
                    <td>
                      <input
                        type="number"
                        step="0.05"
                        min="0"
                        value={scoring[factor]}
                        onChange={(e) =>
                          setScoring((prev) => ({
                            ...prev,
                            [factor]: Number(e.target.value),
                          }))
                        }
                        data-testid={`scoring-${factor}`}
                      />
                    </td>
                    <td>
                      <select
                        value={directions[factor] ?? 'high'}
                        onChange={(e) =>
                          setDirections((prev) => ({
                            ...prev,
                            [factor]: e.target.value as ScoreDirection,
                          }))
                        }
                        data-testid={`direction-${factor}`}
                      >
                        <option value="high">越大越好</option>
                        <option value="low">越小越好</option>
                      </select>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            {!scoringCheck.ok && (
              <p className={styles.error} data-testid="scoring-error">
                评分 {scoringCheck.field} {scoringCheck.reason}
              </p>
            )}
          </section>

          {/* ── 持仓与展示 ─────────────────────────────────────────── */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>持仓与展示</h3>
            <div className={styles.grid}>
              <label className={styles.field}>
                <span>止损（比例）</span>
                <input
                  type="number"
                  step="0.01"
                  value={stopLoss}
                  onChange={(e) => setStopLoss(e.target.value)}
                  data-testid="stop-loss"
                />
              </label>
              <label className={styles.field}>
                <span>最大持仓天数</span>
                <input
                  type="number"
                  value={maxHoldDays}
                  onChange={(e) => setMaxHoldDays(e.target.value)}
                  data-testid="max-hold-days"
                />
              </label>
              <label className={styles.field}>
                <span>展示条数（0 = 不限制）</span>
                <input
                  type="number"
                  value={displayLimit}
                  onChange={(e) => setDisplayLimit(e.target.value)}
                  data-testid="display-limit"
                />
              </label>
            </div>
          </section>
        </div>

        {error && (
          <p className={styles.error} data-testid="settings-error">
            {error}
          </p>
        )}

        <footer className={styles.footer}>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => void onReset()}
            disabled={saving}
            data-testid="strategy-settings-reset"
          >
            恢复默认
          </button>
          <div className={styles.footerRight}>
            <button
              type="button"
              className={styles.secondary}
              onClick={onClose}
              disabled={saving}
            >
              取消
            </button>
            <button
              type="button"
              className={styles.primary}
              onClick={submit}
              disabled={saving || !paramCheck.ok || !scoringCheck.ok}
              data-testid="strategy-settings-save"
            >
              {saving ? '保存中…' : '保存'}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
