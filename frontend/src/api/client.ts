/**
 * API client (Issue #19).
 *
 * Thin wrapper over `fetch` that:
 *   1. prefixes every path with `VITE_API_PREFIX`
 *   2. injects the bearer token from the session store
 *   3. parses the SPEC §4.1 error envelope → ApiError
 *   4. on 401 / auth.token_expired → broadcasts an `auth:logout` event so
 *      AppShell can clear the store and route the user to /login.
 *      Full refresh-token rotation lands in Issue #20; for now any 401
 *      forces a hard logout.
 *
 * No external HTTP lib needed — fetch + AbortController is plenty for the
 * first milestone and keeps the bundle small.
 */

import { ApiError, parseApiError } from './error';
import { useSessionStore } from '../auth/store';

const API_PREFIX = import.meta.env.VITE_API_PREFIX ?? '/api/v1';

/** Custom event the app listens for when a 401 forces logout. */
export const AUTH_LOGOUT_EVENT = 'stock-pilot:auth-logout';

interface RequestOptions {
  method?: 'GET' | 'POST' | 'PATCH' | 'PUT' | 'DELETE';
  body?: unknown;
  /** Multipart form data (overrides JSON `body`). Use for file uploads. */
  formData?: FormData;
  /** Skip auth header (for /auth/login, /auth/register, etc.). */
  anonymous?: boolean;
  /** Abort the request via an external signal. */
  signal?: AbortSignal;
  /**
   * Abort the request after this many milliseconds.
   *
   * ★ 「请求永不结束」是最坏的失败形态 —— 按钮一直停在「生成中…」，
   *   用户既看不到错误、也点不动。**长任务必须自己带截止时间**。
   */
  timeoutMs?: number;
  /** Tag for `lastResponse` — used by tests. */
  label?: string;
  /**
   * Query-string params appended to the path (Issue #22 conversations list).
   *
   * `undefined` / `null` / `''` 的参数**不上线** —— 调用方可以放心地
   * 把可选参数直接传进来(「可选参数没给」不该拼出 `?date=`)。
   */
  query?: Record<string, string | number | boolean | undefined | null>;
}

async function request<T>(path: string, opts: RequestOptions = {}): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json' };
  let body: BodyInit | undefined;
  if (opts.formData) {
    // Don't set Content-Type — fetch will add the boundary.
    body = opts.formData;
  } else if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(opts.body);
  }

  if (!opts.anonymous) {
    const token = useSessionStore.getState().accessToken;
    if (token) headers['Authorization'] = `Bearer ${token}`;
  }

  let url = `${API_PREFIX}${path}`;
  if (opts.query) {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(opts.query)) {
      // Drop empty values so `?before_ts=` doesn't reach the wire.
      if (v === '' || v === null || v === undefined) continue;
      qs.set(k, String(v));
    }
    const serialised = qs.toString();
    if (serialised) url += (url.includes('?') ? '&' : '?') + serialised;
  }

  // ★ The timeout is a **deadline**, not a delay: it aborts the request
  //   and the caller gets a readable error instead of a hanging promise.
  const controller = new AbortController();
  const timer =
    opts.timeoutMs && opts.timeoutMs > 0
      ? setTimeout(() => controller.abort(new DOMException('timeout', 'TimeoutError')), opts.timeoutMs)
      : undefined;
  const onExternalAbort = () => controller.abort(opts.signal?.reason);
  if (opts.signal) {
    if (opts.signal.aborted) controller.abort(opts.signal.reason);
    else opts.signal.addEventListener('abort', onExternalAbort, { once: true });
  }

  let response: Response;
  try {
    response = await fetch(url, {
      method: opts.method ?? 'GET',
      headers,
      body,
      credentials: 'include',
      signal: controller.signal,
    });
  } catch (err) {
    if (timer) clearTimeout(timer);
    opts.signal?.removeEventListener('abort', onExternalAbort);
    if (opts.signal?.aborted) throw err;
    const isTimeout = (err as { name?: string })?.name === 'TimeoutError';
    throw new ApiError(0, {
      code: isTimeout ? 'client.timeout' : 'client.network_error',
      message: isTimeout
        ? `请求超时（${Math.round((opts.timeoutMs ?? 0) / 1000)} 秒无响应）—— 请稍后重试`
        : '网络请求失败，请检查后端服务是否在运行',
    });
  }
  if (timer) clearTimeout(timer);
  opts.signal?.removeEventListener('abort', onExternalAbort);

  // 204 No Content — no JSON to parse.
  if (response.status === 204) {
    return undefined as T;
  }

  const text = await response.text();
  const json = text ? safeJson(text) : null;

  if (!response.ok) {
    // 把原始正文一并传过去 —— 非 JSON 的响应体说明请求没到业务层
    // (反向代理自己回了 500), 那段文字是排查后端故障的第一手线索。
    const err = parseApiError(response.status, json, text);
    // 401 → force a hard logout. The auth store is cleared so the next
    // request comes back anonymous, and the AppShell redirects to /login.
    if (response.status === 401 || err.code === 'auth.token_expired') {
      useSessionStore.getState().clearSession();
      window.dispatchEvent(new CustomEvent(AUTH_LOGOUT_EVENT));
    }
    throw err;
  }

  return (json ?? {}) as T;
}

function safeJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

export const api = {
  get: <T>(path: string, opts?: Omit<RequestOptions, 'method' | 'body'>) =>
    request<T>(path, { ...opts, method: 'GET' }),
  post: <T>(path: string, body?: unknown, opts?: Omit<RequestOptions, 'method'>) =>
    request<T>(path, { ...opts, method: 'POST', body }),
  patch: <T>(path: string, body?: unknown, opts?: Omit<RequestOptions, 'method'>) =>
    request<T>(path, { ...opts, method: 'PATCH', body }),
  put: <T>(path: string, body?: unknown, opts?: Omit<RequestOptions, 'method'>) =>
    request<T>(path, { ...opts, method: 'PUT', body }),
  delete: <T>(path: string, opts?: Omit<RequestOptions, 'method' | 'body'>) =>
    request<T>(path, { ...opts, method: 'DELETE' }),
  /** Multipart form data upload — sets multipart body and skips JSON Content-Type. */
  upload: <T>(path: string, formData: FormData, opts?: Omit<RequestOptions, 'method' | 'body' | 'formData'>) =>
    request<T>(path, { ...opts, method: 'POST', formData }),
};

export { ApiError };
export { API_PREFIX };
