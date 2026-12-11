/**
 * Typed SSE frame parser + stream consumer (Issue #22, SPEC §4.9).
 *
 * Reusable for any future `text/event-stream` endpoint (AI, news live
 * tickers, …). EventSource is intentionally NOT used here because:
 *   1. The AI stream endpoints are POSTs (`/recap/stream`,
 *      `/analysis/stock/stream`) — the body carries the prompt.
 *   2. `fetch` + `AbortController` lets the page call `POST /stream/stop`
 *      and abort the in-flight read in lockstep.
 *
 * Frame format (RFC: https://html.spec.whatwg.org/multipage/server-sent-events.html):
 *   event: message.delta
 *   data: {"content":"你好"}
 *
 *   event: done
 *   data: {}
 *
 * - Multi-line `data:` fields are joined with `\n`.
 * - Lines beginning with `:` are comments and discarded.
 * - A blank line ends the current frame.
 * - Unknown event names are still surfaced (forward-compat).
 */

export type SSEEvent =
  | { event: 'message.start'; data: { messageId: string } }
  | { event: 'message.delta'; data: { content: string } }
  | { event: 'message.done'; data: { messageId: string; totalTokens: number } }
  | { event: 'error'; data: { code: string; message: string } }
  | { event: 'done'; data: Record<string, never> }
  | { event: string; data: unknown };

/** Open a `text/event-stream` POST and return the raw response.
 *
 * `EventSource` cannot be used because every streaming endpoint in this
 * app takes a JSON body and needs the bearer token. The caller owns the
 * returned body and must consume it with {@link consumeSSE}.
 *
 * A non-2xx response is turned into an {@link ApiError} so the caller can
 * show the backend's stable error code.
 */
export async function openSSE(
  path: string,
  body: unknown,
  signal?: AbortSignal,
): Promise<Response> {
  // Imported lazily to keep this module free of a hard dependency on the
  // session store (the parser is unit-tested in isolation).
  const { useSessionStore } = await import('../auth/store');
  const { API_PREFIX } = await import('./client');

  const headers: Record<string, string> = {
    'Content-Type': 'application/json',
    Accept: 'text/event-stream',
  };
  const token = useSessionStore.getState().accessToken;
  if (token) headers['Authorization'] = `Bearer ${token}`;

  const response = await fetch(`${API_PREFIX}${path}`, {
    method: 'POST',
    headers,
    body: JSON.stringify(body ?? {}),
    credentials: 'include',
    signal,
  });

  if (!response.ok || !response.body) {
    const { parseApiError } = await import('./error');
    const text = await response.text().catch(() => '');
    let payload: unknown = null;
    try {
      payload = text ? JSON.parse(text) : null;
    } catch {
      payload = null;
    }
    // 把原始正文一并传过去 —— 非 JSON 的正文说明请求没到业务层
    // (反向代理自己回了 500), 那段文字是排查后端故障的第一手线索。
    throw parseApiError(response.status, payload, text);
  }

  return response;
}

export interface ParsedSSEFrame {
  event: string;
  data: unknown;
}

/**
 * Parse one raw SSE frame (the chunk between two blank lines, NOT
 * including the trailing blank line). Returns `null` if the input has
 * no `event:` / `data:` fields (e.g. a heartbeat with only comments).
 */
export function parseSSEFrame(frame: string): ParsedSSEFrame | null {
  let event: string | null = null;
  const dataLines: string[] = [];

  for (const rawLine of frame.split(/\r?\n/)) {
    if (rawLine === '') continue;
    // Comment — ignore (but allow blank fields after the colon).
    if (rawLine.startsWith(':')) continue;

    const colon = rawLine.indexOf(':');
    const field = colon === -1 ? rawLine : rawLine.slice(0, colon);
    // A single leading space after the colon is stripped (spec rule).
    const value =
      colon === -1
        ? ''
        : rawLine.slice(colon + 1).replace(/^ /, '');

    if (field === 'event') {
      event = value;
    } else if (field === 'data') {
      dataLines.push(value);
    }
    // id / retry fields are ignored — we don't auto-reconnect on the
    // stream level; the page-level reconnect loop in useAIStream owns
    // that responsibility.
  }

  if (event === null && dataLines.length === 0) return null;

  const dataText = dataLines.join('\n');
  // Per SPEC §4.9, every `data:` is JSON. If parsing fails we surface
  // the raw text so the caller can debug instead of silently dropping.
  let data: unknown;
  try {
    data = dataText === '' ? {} : JSON.parse(dataText);
  } catch {
    data = dataText;
  }

  return { event: event ?? 'message', data };
}

/**
 * Stream a POST response body (already opened by `fetch`). Calls `onEvent`
 * for each parsed frame. Throws on network error; the partial stream is
 * still surfaced to `onEvent` before the throw.
 *
 * `signal` lets callers abort the underlying stream mid-flight; on
 * abort the reader is cancelled and the function returns cleanly
 * (no throw).
 */
export async function consumeSSE(
  body: ReadableStream<Uint8Array>,
  onEvent: (e: SSEEvent) => void,
  signal?: AbortSignal,
): Promise<void> {
  const reader = body.getReader();
  const decoder = new TextDecoder('utf-8');
  let buffer = '';

  const onAbort = () => {
    try {
      reader.cancel().catch(() => {});
    } catch {
      /* ignore */
    }
  };
  if (signal) {
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort, { once: true });
  }

  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });

      // Frames are separated by a blank line. Anything still in the
      // buffer after the last blank line is an incomplete frame and
      // waits for the next chunk.
      let blankAt: number;
      while ((blankAt = buffer.indexOf('\n\n')) !== -1) {
        const raw = buffer.slice(0, blankAt);
        buffer = buffer.slice(blankAt + 2);
        const trimmed = raw.endsWith('\n') ? raw.slice(0, -1) : raw;
        const parsed = parseSSEFrame(trimmed);
        if (parsed) onEvent(parsed as SSEEvent);
      }
      // Also accept `\r\n\r\n` — some servers still emit CRLF.
      while ((blankAt = buffer.indexOf('\r\n\r\n')) !== -1) {
        const raw = buffer.slice(0, blankAt);
        buffer = buffer.slice(blankAt + 4);
        const parsed = parseSSEFrame(raw);
        if (parsed) onEvent(parsed as SSEEvent);
      }
    }

    // Drain trailing content (a frame without a final blank line is
    // spec-compliant as long as the connection closes).
    buffer += decoder.decode();
    if (buffer.trim().length > 0) {
      const parsed = parseSSEFrame(buffer.replace(/\n+$/, ''));
      if (parsed) onEvent(parsed as SSEEvent);
    }
  } finally {
    if (signal) signal.removeEventListener('abort', onAbort);
  }
}
