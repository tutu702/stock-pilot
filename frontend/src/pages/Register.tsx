/** Placeholder register route — see Login.tsx for the #20 roadmap. */
import { Link } from 'react-router-dom';

export default function RegisterPage() {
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
        <h1 style={{ marginTop: 0 }}>注册</h1>
        <p style={{ color: 'var(--body-text-muted)' }}>
          Issue #20 将上线完整的注册流程（含验证码）。
        </p>
        <p>
          <Link to="/login">已有账号？去登录</Link>
        </p>
      </div>
    </main>
  );
}