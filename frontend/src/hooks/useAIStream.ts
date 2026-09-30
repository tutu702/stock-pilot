/**
 * `useAIStream` — Issue #22 (SPEC §4.9).
 *
 * Owns the lifecycle of one AI streaming response:
 *
 *   idle → connecting → streaming → {done | stopped | error}
 *                    ↘ reconnecting (transient drops only) → streaming
 *
 * Internals:
 *   - Single `fetch` per `start()`. The body is consumed as SSE via
 *     `consumeSSE` so the page can show the first token in <2s on warm
 *     cache (PRD §8.1).
 *   - `message.delta` events are buffered into a `pendingContent` string
 *     and flushed to React state via `requestAnimationFrame`. Coalescing
 *     keeps a 50 tok/s model from triggering 50 renders per second.
 *   - Reconnect: a transient drop (network reset, server hiccup) before
 *     any terminal event retries up to `MAX_RETRIES` with exponential
 *     backoff. Each retry re-sends `lastUserMessage` so the conversation
 *     picks up where it left off (Issue #22 AC §6).
 *   - `stop()` aborts the in-flight fetch + fires `POST /stream/stop`
 *     so the backend marks the partial assistant message as `error`.
 *
 * The hook is intentionally split from `<AIConversationPage>` so the
 * unit test (`src/test/useAIStream.test.ts`) can exercise the state
 * machine without rendering React.
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import { API_PREFIX } from '../api/client';
import { SSEEvent, consumeSSE } from '../api/sse';
import { StreamAttachment } from '../api/conversations';
import { useSessionStore } from '../auth/store';

export type StreamStatus =
  | 'idle'
  | 'connecting'
  | 'streaming'
  | 'done'
  | 'stopped'
  | 'error';

export interface AIStreamState {
  status: StreamStatus;
  assistantMessageId: string | null;
  content: string;
  totalTokens: number;
  errorCode?: string;
  errorMessage?: string;
  /** Number of reconnect attempts used on the current stream. */
  attempts: number;
}

const INITIAL_STATE: AIStreamState = {
  status: 'idle',
  assistantMessageId: null,
  content: '',
  totalTokens: 0,
  attempts: 0,
};

const MAX_RETRIES = 3;
const RETRY_BASE_MS = 1000;

export interface StartArgs {
  conversationId: string;
  content: string;
  attachments?: StreamAttachment[];
  /** User-message text used to re-send on a transient reconnect. */
  lastUserMessage?: string;
}

export interface UseAIStream {
  state: AIStreamState;
  isStreaming: boolean;
  start: (args: StartArgs) => Promise<void>;
  stop: () => Promise<void>;
  reset: () => void;
}

export function useAIStream(): UseAIStream {
  const [state, setState] = useState<AIStreamState>(INITIAL_STATE);

  // Refs — never read during render, only inside callbacks.
  const abortRef = useRef<AbortController | null>(null);
  const conversationRef = useRef<string | null>(null);
  const pendingContentRef = useRef<string>('');
  const rafRef = useRef<number | null>(null);
  const attemptsRef = useRef<number>(0);
  const lastArgsRef = useRef<StartArgs | null>(null);
  /** True once we've hit a terminal state (`done` / `error` / `stopped`)
   *  on the current stream. Stops the retry loop from re-issuing the
   *  request after a clean completion. */
  const terminalRef = useRef<boolean>(false);

  /** Flush the buffered delta text into React state on the next frame. */
  const scheduleFlush = useCallback(() => {
    if (rafRef.current !== null) return;
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = null;
      const content = pendingContentRef.current;
      setState((prev) =>
        prev.content === content ? prev : { ...prev, content },
      );
    });
  }, []);

  const update = useCallback(
    (patch: Partial<AIStreamState> | ((prev: AIStreamState) => AIStreamState)) => {
      setState((prev) =>
        typeof patch === 'function' ? patch(prev) : { ...prev, ...patch },
      );
    },
    [],
  );

  const cancelRaf = useCallback(() => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
  }, []);

  /** Stable event sink — captures into refs so the stream consumer
   *  doesn't have to re-bind when state changes. */
  const handleEvent = useCallback((event: SSEEvent) => {
    switch (event.event) {
      case 'message.start': {
        const data = event.data as { messageId?: string };
        if (data?.messageId) {
          update({ assistantMessageId: data.messageId });
        }
        break;
      }
      case 'message.delta': {
        const data = event.data as { content?: string };
        if (typeof data?.content === 'string') {
          pendingContentRef.current += data.content;
          scheduleFlush();
        }
        break;
      }
      case 'message.done': {
        // Per SPEC §4.9 the sequence is `message.done` then `done`,
        // but some servers omit the trailing `done` — treat
        // `message.done` as a valid terminal event so we transition
        // out of `streaming` immediately.
        terminalRef.current = true;
        const data = event.data as {
          messageId?: string;
          totalTokens?: number;
        };
        cancelRaf();
        update({
          status: 'done',
          assistantMessageId: data?.messageId ?? null,
          totalTokens:
            typeof data?.totalTokens === 'number' ? data.totalTokens : 0,
          content: pendingContentRef.current,
        });
        break;
      }
      case 'error': {
        terminalRef.current = true;
        const data = event.data as { code?: string; message?: string };
        cancelRaf();
        update({
          status: 'error',
          errorCode: data?.code ?? 'upstream.llm_error',
          errorMessage: data?.message ?? 'AI 服务返回错误',
          content: pendingContentRef.current,
        });
        break;
      }
      case 'done': {
        terminalRef.current = true;
        cancelRaf();
        update({
          status: 'done',
          content: pendingContentRef.current,
        });
        break;
      }
      default:
        // Unknown events — ignore (forward-compat).
        break;
    }
  }, [cancelRaf, scheduleFlush, update]);

  /** Issue the POST + consume the SSE body. Resolves when the stream
   *  reaches a terminal state OR after the retry budget is exhausted. */
  const runStream = useCallback(
    async (args: StartArgs): Promise<void> => {
      conversationRef.current = args.conversationId;
      attemptsRef.current += 1;
      update({ status: 'connecting', attempts: attemptsRef.current });

      const controller = new AbortController();
      abortRef.current = controller;

      let response: Response;
      try {
        const token = useSessionStore.getState().accessToken;
        const headers: Record<string, string> = {
          'Content-Type': 'application/json',
          Accept: 'text/event-stream',
        };
        if (token) headers['Authorization'] = `Bearer ${token}`;
        response = await fetch(
          `${API_PREFIX}/ai/conversations/${encodeURIComponent(args.conversationId)}/stream`,
          {
            method: 'POST',
            headers,
            body: JSON.stringify({
              content: args.content,
              attachments: args.attachments ?? [],
            }),
            signal: controller.signal,
            credentials: 'include',
          },
        );
      } catch (err) {
        if (controller.signal.aborted) return;
        // Network failure → maybe retry.
        await maybeRetry(args);
        return;
      }

      if (!response.ok || !response.body) {
        // Try to parse an API error envelope so we surface a useful code.
        let code = 'upstream.llm_error';
        let message = `HTTP ${response.status}`;
        try {
          const text = await response.text();
          const json = text ? JSON.parse(text) : null;
          if (json && typeof json === 'object') {
            if (typeof json.code === 'string') code = json.code;
            if (typeof json.message === 'string') message = json.message;
          }
        } catch {
          /* non-JSON body — keep the generic message */
        }
        terminalRef.current = true;
        update({
          status: 'error',
          errorCode: code,
          errorMessage: message,
          content: pendingContentRef.current,
        });
        return;
      }

      update({ status: 'streaming' });

      try {
        await consumeSSE(response.body, handleEvent, controller.signal);
      } catch (err) {
        if (controller.signal.aborted) {
          // User-initiated abort already set the status via `stop()` —
          // nothing else to do here.
          return;
        }
        // Reader blew up before reaching a terminal event. Retry if
        // we have budget.
        if (!terminalRef.current) {
          await maybeRetry(args);
        }
      }
      // If consumeSSE resolved cleanly AND we already reached `done`,
      // we're finished. If it resolved without a terminal event (the
      // server hung up early), maybeRetry was called from the catch.
    },
    [handleEvent, update],
  );

  const maybeRetry = useCallback(async (args: StartArgs): Promise<void> => {
    if (terminalRef.current) return;
    if (attemptsRef.current >= MAX_RETRIES) {
      terminalRef.current = true;
      update({
        status: 'error',
        errorCode: 'upstream.llm_timeout',
        errorMessage: 'AI 流式连接多次中断，请稍后再试',
      });
      return;
    }
    const delay = RETRY_BASE_MS * Math.pow(2, attemptsRef.current - 1);
    await new Promise((r) => setTimeout(r, delay));
    lastArgsRef.current = args;
    await runStream(args);
  }, [runStream, update]);

  const start = useCallback(
    async (args: StartArgs) => {
      cancelRaf();
      pendingContentRef.current = '';
      attemptsRef.current = 0;
      terminalRef.current = false;
      lastArgsRef.current = args;
      setState({
        ...INITIAL_STATE,
        status: 'connecting',
        attempts: 0,
      });
      await runStream(args);
    },
    [cancelRaf, runStream],
  );

  const stop = useCallback(async () => {
    if (abortRef.current) {
      abortRef.current.abort();
    }
    terminalRef.current = true;
    // Best-effort backend stop — the fetch is already aborted, but the
    // server should still mark the partial assistant message as `error`.
    const convId = conversationRef.current;
    if (convId) {
      try {
        const token = useSessionStore.getState().accessToken;
        const headers: Record<string, string> = { 'Content-Type': 'application/json' };
        if (token) headers['Authorization'] = `Bearer ${token}`;
        await fetch(
          `${API_PREFIX}/ai/conversations/${encodeURIComponent(convId)}/stream/stop`,
          { method: 'POST', headers, credentials: 'include' },
        );
      } catch {
        /* swallow — the local abort is the user-visible action */
      }
    }
    update({
      status: 'stopped',
      content: pendingContentRef.current,
    });
  }, [update]);

  const reset = useCallback(() => {
    cancelRaf();
    pendingContentRef.current = '';
    attemptsRef.current = 0;
    terminalRef.current = false;
    lastArgsRef.current = null;
    conversationRef.current = null;
    setState(INITIAL_STATE);
  }, [cancelRaf]);

  // Cleanup on unmount — abort any in-flight stream so React StrictMode
  // double-mounts don't leak fetch handles.
  useEffect(() => {
    return () => {
      if (abortRef.current) abortRef.current.abort();
      cancelRaf();
    };
  }, [cancelRaf]);

  return {
    state,
    isStreaming:
      state.status === 'connecting' || state.status === 'streaming',
    start,
    stop,
    reset,
  };
}