/**
 * The "factor -> strategy" dialog (方案 §11.3).
 *
 * One click turns a factor into a **rank strategy**: the candidates are
 * the factor's top N names (a cross-sectional rank over the engine's
 * date column), the ranking is the factor itself, and a name that falls
 * out of the top N is sold.
 *
 * ★ The **mapping** the server returns is shown verbatim — the plan's
 *   entry_score / exit_score have **no** counterpart here (this engine's
 *   mask is boolean; the gate is the *rank*), and the user has to see
 *   that difference rather than guess it.
 */

import { useMutation } from '@tanstack/react-query';
import { useState } from 'react';

import { strategyApi } from '../../api/strategies';

import styles from './GenerateStrategyDialog.module.css';

export interface GenerateStrategyDialogProps {
  /** The factor to rank by. */
  factorId: string;
  /** The factor's display name. */
  factorLabel: string;
  /** The factor's own direction — 'unknown' means the user must pick. */
  factorDirection: string;
  /** Called after the strategy was generated. */
  onGenerated: (slug: string) => void;
  onClose: () => void;
}

export default function GenerateStrategyDialog({
  factorId,
  factorLabel,
  factorDirection,
  onGenerated,
  onClose,
}: GenerateStrategyDialogProps) {
  const [direction, setDirection] = useState<'high' | 'low' | ''>(
    factorDirection === 'high' || factorDirection === 'low'
      ? factorDirection
      : '',
  );
  const [topRank, setTopRank] = useState(20);
  const [failure, setFailure] = useState<string | null>(null);

  const generate = useMutation({
    mutationFn: () =>
      strategyApi.fromFactor({
        factor_id: factorId,
        direction: direction === '' ? undefined : direction,
        top_rank: topRank,
      }),
    onSuccess: (result) => onGenerated(result.slug),
    onError: (err: unknown) => setFailure(String(err)),
  });

  return (
    <div className={styles.overlay} role="dialog" aria-label="由因子生成策略">
      <div className={styles.panel}>
        <header className={styles.header}>
          <h3 className={styles.title}>由因子生成策略</h3>
          <button type="button" className={styles.secondary} onClick={onClose}>
            关闭
          </button>
        </header>

        <p className={styles.hint}>
          {factorLabel}（{factorId}）→ 一个「按该因子排序取前 N」的策略：
          候选是它的截面前 N 名，跌出前 N 出场。生成后可直接回测。
        </p>

        <label className={styles.field}>
          <span>方向</span>
          <select
            value={direction}
            onChange={(e) =>
              setDirection(e.target.value as 'high' | 'low' | '')
            }
            data-testid="generate-direction"
          >
            <option value="">请选择</option>
            <option value="high">越大越好</option>
            <option value="low">越小越好</option>
          </select>
        </label>

        <label className={styles.field}>
          <span>取前几名</span>
          <input
            type="number"
            min={1}
            max={200}
            value={topRank}
            onChange={(e) => setTopRank(Number(e.target.value) || 1)}
            data-testid="generate-top-rank"
          />
        </label>

        <p className={styles.note}>
          取前几名是策略自己的参数，回测的「最大持仓数」默认也是 20 ——
          两者一致时组合最干净。
        </p>

        {failure && <p className={styles.error}>{failure}</p>}

        <div className={styles.actions}>
          <button
            type="button"
            className={styles.primary}
            onClick={() => generate.mutate()}
            disabled={generate.isPending || direction === ''}
            data-testid="generate-submit"
          >
            {generate.isPending ? '生成中…' : '生成策略'}
          </button>
        </div>
      </div>
    </div>
  );
}
