/** Friendly 401/403/404/500 error pages (Issue #19 AC). */

import { Link, useNavigate } from 'react-router-dom';

interface ErrorProps {
  status: number;
  title: string;
  description: string;
  ctaLabel?: string;
  ctaTo?: string;
}

function ErrorPage({ status, title, description, ctaLabel = '返回首页', ctaTo = '/' }: ErrorProps) {
  const navigate = useNavigate();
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
          maxWidth: 480,
          textAlign: 'center',
          padding: '32px',
          background: 'var(--surface-bg)',
          border: '1px solid var(--border-color)',
          borderRadius: 16,
          boxShadow: 'var(--shadow-sm)',
        }}
      >
        <div
          style={{
            fontSize: 72,
            fontWeight: 700,
            lineHeight: 1,
            color: 'var(--color-primary-500)',
            marginBottom: 16,
          }}
          aria-hidden="true"
        >
          {status}
        </div>
        <h1 style={{ marginTop: 0 }}>{title}</h1>
        <p style={{ color: 'var(--body-text-muted)', marginBottom: 24 }}>{description}</p>
        <button
          type="button"
          onClick={() => navigate(ctaTo)}
          style={{
            padding: '8px 16px',
            background: 'var(--color-primary-500)',
            color: 'white',
            border: 'none',
            borderRadius: 8,
            fontSize: 14,
          }}
        >
          {ctaLabel}
        </button>
        <p style={{ marginTop: 16, fontSize: 12 }}>
          <Link to="/login">登录</Link>
          {' · '}
          <Link to="/health">健康检查</Link>
        </p>
      </div>
    </main>
  );
}

export function UnauthorizedPage() {
  return (
    <ErrorPage
      status={401}
      title="未登录或登录已过期"
      description="请重新登录后再访问该页面。"
      ctaLabel="去登录"
      ctaTo="/login"
    />
  );
}

export function ForbiddenPage() {
  return (
    <ErrorPage
      status={403}
      title="无权访问"
      description="您没有访问该资源的权限。如有疑问，请联系管理员。"
    />
  );
}

export function NotFoundPage() {
  return (
    <ErrorPage
      status={404}
      title="页面不存在"
      description="您访问的页面已被搬走或从未存在。"
    />
  );
}

export function ServerErrorPage() {
  return (
    <ErrorPage
      status={500}
      title="服务器开小差"
      description="后端服务暂时无法响应，请稍后重试。"
      ctaLabel="刷新重试"
      ctaTo="/health"
    />
  );
}