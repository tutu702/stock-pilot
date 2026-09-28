/**
 * Login placeholder — Issue #19 ships a thin placeholder so the route
 * resolves and the unauthenticated → /login redirect can be exercised.
 * Issue #20 (frontend-auth) implements the real form + verification code
 * flow + forgot-password.
 */

import { Link } from 'react-router-dom';

export default function LoginPage() {
  return (
    <main
      style={{
        minHeight: '100vh',
        display: 'grid',
        placeItems: 'center',
        padding: '24px',
      }}
    >
      <div
        style={{
          maxWidth: 360,
          padding: '24px',
          border: '1px solid var(--border-color)',
          borderRadius: 12,
          background: 'var(--surface-bg)',
          textAlign: 'center',
        }}
      >
        <h1 style={{ marginTop: 0 }}>登录</h1>
        <p style={{ color: 'var(--body-text-muted)' }}>
          Issue #20 将上线完整的登录 / 注册 / 找回密码流程。
        </p>
        <p>
          <Link to="/register">去注册</Link>
          {' · '}
          <Link to="/">返回首页</Link>
        </p>
      </div>
    </main>
  );
}