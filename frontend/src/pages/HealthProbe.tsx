import { useQuery } from '@tanstack/react-query';

const API_PREFIX = import.meta.env.VITE_API_PREFIX ?? '/api/v1';

type Health = { status: string; service: string; version: string };

async function fetchHealth(): Promise<Health> {
  const response = await fetch(`${API_PREFIX}/health`);
  if (!response.ok) {
    throw new Error(`backend health returned ${response.status}`);
  }
  return (await response.json()) as Health;
}

/** Tiny page used by Issue #26 e2e smoke to confirm the SPA ↔ backend
 *  proxy actually works end-to-end. */
export default function HealthProbePage() {
  const { data, error, isLoading } = useQuery({
    queryKey: ['health'],
    queryFn: fetchHealth,
  });

  if (isLoading) return <p>健康检查中…</p>;
  if (error) return <p className="down">后端不可达: {String(error)}</p>;

  return (
    <pre>
      <code>{JSON.stringify(data, null, 2)}</code>
    </pre>
  );
}
