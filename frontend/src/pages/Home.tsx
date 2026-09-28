/**
 * Home — landing surface once the user logs in.
 *
 * Issue #22 replaces this with the AI Chat conversation surface; for now
 * it shows the welcome card + a few quick links into the menu.
 */

import { Link } from 'react-router-dom';
import { useSessionStore } from '../auth/store';

export default function HomePage() {
  const nickname = useSessionStore((s) => s.nickname);
  return (
    <div>
      <h1 style={{ marginTop: 0 }}>
        欢迎，{nickname ?? '股友'} 👋
      </h1>
      <p style={{ color: 'var(--body-text-muted)' }}>
        这是 M1 阶段的脚手架首页。AI 对话、行情、回测等模块将在后续 Issue 中接入。
      </p>

      <div
        style={{
          display: 'grid',
          gridTemplateColumns: 'repeat(auto-fit, minmax(220px, 1fr))',
          gap: 16,
          marginTop: 24,
        }}
      >
        {[
          { to: '/market', label: '行情总览', desc: '指数、板块、个股快照' },
          { to: '/watchlist', label: '自选股', desc: '分组管理与快速跟踪' },
          { to: '/strategies', label: '策略池', desc: '可视化与 Python 策略' },
          { to: '/backtest', label: '回测报告', desc: 'akquant 引擎，结果可视化' },
        ].map((card) => (
          <Link
            key={card.to}
            to={card.to}
            style={{
              display: 'block',
              padding: 16,
              background: 'var(--surface-bg)',
              border: '1px solid var(--border-color)',
              borderRadius: 12,
              color: 'var(--body-text)',
              textDecoration: 'none',
            }}
          >
            <div style={{ fontWeight: 600, marginBottom: 4 }}>{card.label}</div>
            <div style={{ fontSize: 12, color: 'var(--body-text-muted)' }}>{card.desc}</div>
          </Link>
        ))}
      </div>
    </div>
  );
}