/**
 * Tiny page used by Issue #26 e2e smoke to confirm the SPA ↔ backend
 * proxy actually works end-to-end.
 */

import { useQuery } from '@tanstack/react-query';
import { api, ApiError } from '../api/client';

type Health = { status: string; service: string; version: string };

async function fetchHealth(): Promise<Health> {
  return api.get<Health>('/health', { anonymous: true });
}

export default function HealthProbePage() {
  const { data, error, isLoading } = useQuery({
    queryKey: ['health'],
    queryFn: fetchHealth,
  });

  if (isLoading) return <p>健康检查中…</p>;
  if (error) {
    const message =
      error instanceof ApiError ? `${error.code}: ${error.message}` : String(error);
    return <p style={{ color: 'var(--down)' }}>后端不可达: {message}</p>;
  }

  return (
    <pre
      style={{
        background: 'var(--surface-bg)',
        padding: 16,
        borderRadius: 8,
        border: '1px solid var(--border-color)',
      }}
    >
      <code>{JSON.stringify(data, null, 2)}</code>
    </pre>
  );
}