/**
 * Risk Acknowledgement page (P13e) — Issue #25.
 *
 * Standalone full-screen route at /risk. Renders only when the user is
 * authenticated but has not yet acknowledged the disclaimer. After
 * ticking the box and submitting, the user is routed back to the
 * `?next=` target (or `/`).
 *
 * The page deliberately does NOT live inside AppShell — Issue #25's AC
 * is "forced acknowledgement on first visit" and the gate is meant to
 * block all other surfaces.
 */

import { FormEvent, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { settingsApi } from '../api/settings';
import { markRiskAcknowledgedLocally } from '../components/RiskGate';
import { useSessionStore } from '../auth/store';
import styles from '../components/RiskGate.module.css';

export default function RiskAckPage() {
  const [agreed, setAgreed] = useState(false);
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const userId = useSessionStore((s) => s.userId);

  const settings = useQuery({
    queryKey: ['settings'],
    queryFn: () => settingsApi.get(),
    retry: false,
  });

  const ack = useMutation({
    mutationFn: () => settingsApi.riskAck(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      markRiskAcknowledgedLocally(userId);
      const params = new URLSearchParams(window.location.search);
      const next = params.get('next') ?? '/';
      navigate(decodeURIComponent(next), { replace: true });
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (!agreed || ack.isPending) return;
    ack.mutate();
  };

  const previouslyAcked = Boolean(settings.data?.risk_acknowledged_at);

  return (
    <div className={styles.wrap} data-testid="risk-gate">
      <form className={styles.card} onSubmit={onSubmit}>
        <h1 className={styles.title}>风险与免责申明</h1>
        <p className={styles.subtitle}>
          在使用 Stock Pilot 之前，请仔细阅读以下条款。继续操作即表示您已理解并接受相关风险。
        </p>
        <ul className={styles.list}>
          <li>本平台所有内容仅供学习与研究使用，不构成任何投资建议。</li>
          <li>股市有风险，投资需谨慎。过往业绩不代表未来表现。</li>
          <li>回测结果基于历史数据，不保证未来实盘表现。</li>
          <li>使用 AI 生成的策略与资讯，请自行判断并独立决策。</li>
          <li>请合理配置账户密码，避免在公共设备上保存登录状态。</li>
        </ul>
        <label className={styles.checkbox}>
          <input
            type="checkbox"
            checked={agreed}
            onChange={(e) => setAgreed(e.target.checked)}
            data-testid="risk-ack-checkbox"
          />
          <span>我已阅读并同意上述风险免责申明</span>
        </label>
        {ack.isError && (
          <div className={styles.error} data-testid="risk-ack-error">
            提交失败，请稍后重试
          </div>
        )}
        <button
          type="submit"
          className={styles.submit}
          disabled={!agreed || ack.isPending}
          data-testid="risk-ack-submit"
        >
          {ack.isPending ? '提交中…' : '确认并继续'}
        </button>
        {previouslyAcked && (
          <p className={styles.note}>
            您之前已确认过该申明。再次点击「确认并继续」会刷新记录时间。
          </p>
        )}
      </form>
    </div>
  );
}