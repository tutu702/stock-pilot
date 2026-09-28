// Placeholder API client. Issue #3 introduces the auth-aware client with
// token refresh, 401 → /login redirect, and structured error parsing.

const API_PREFIX = import.meta.env.VITE_API_PREFIX ?? '/api/v1';

export async function apiGet<T>(path: string): Promise<T> {
  const response = await fetch(`${API_PREFIX}${path}`, {
    credentials: 'include',
    headers: { Accept: 'application/json' },
  });
  if (!response.ok) {
    throw new Error(`${response.status} ${response.statusText}`);
  }
  return (await response.json()) as T;
}
