/**
 * `useRecapStream` — the AI market-recap stream.
 *
 * Owns the lifecycle of one recap generation:
 *
 *   idle → streaming → { done | error }
 *
 * The backend sends `recap.meta` first (the emotion light + the summary
 * line), then the report body as `message.delta` frames, then
 * `message.done` / `error` / `done`. The heartbeat `ping` frames keep the
 * connection alive while the model thinks — they are ignored here.
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import { RecapMeta } from '../api/recap';
import { openSSE, consumeSSE, SSEEvent } from '../api/sse';

export type RecapStreamStatus = 'idle' | 'streaming' | 'done' | 'error';

export interface RecapStreamState {
  status: RecapStreamStatus;
  meta: RecapMeta | null;
  /** The Markdown body generated so far. */
  content: string;
  error: string | null;
}

const INITIAL: RecapStreamState = {
  status: 'idle',
  meta: null,
  content: '',
  error: null,
};

export interface StartRecapArgs {
  /** The trading day to recap — omit for the latest day with data. */
  asOf?: string;
  /** The user's extra question — merged into the prompt. */
  focus?: string;
}

export interface UseRecapStream {
  state: RecapStreamState;
  isStreaming: boolean;
  start: (args: StartRecapArgs) => Promise<void>;
  reset: () => void;
}

export function useRecapStream(): UseRecapStream {
  const [state, setState] = useState<RecapStreamState>(INITIAL);
  const abortRef = useRef<AbortController | null>(null);

  // The panel lives in a scene-switched rail — unmounting must not
    // leave an SSE connection draining in the background.
    useEffect(
    () => () => {
      abortRef.current?.abort();
      abortRef.current = null;
    },
    [],
  );

  const reset = useCallback(() => {
    abortRef.current?.abort();
    abortRef.current = null;
    setState(INITIAL);
  }, []);

  const start = useCallback(async (args: StartRecapArgs) => {
    abortRef.current?.abort();
    const controller = new AbortController();
    abortRef.current = controller;

    setState({ status: 'streaming', meta: null, content: '', error: null });

    try {
      const response = await openSSE(
        '/recap/stream',
        { as_of: args.asOf ?? null, focus: args.focus ?? '' },
        controller.signal,
      );
      const body = response.body;
      if (!body) throw new Error('空响应');

      await consumeSSE(body, (event: SSEEvent) => {
        switch (event.event) {
          case 'recap.meta': {
            const meta = event.data as RecapMeta;
            setState((prev) => ({ ...prev, meta }));
            break;
          }
          case 'message.delta': {
            const data = event.data as { content?: string };
            if (typeof data?.content === 'string') {
              setState((prev) => ({ ...prev, content: prev.content + data.content }));
            }
            break;
          }
          case 'message.done': {
            setState((prev) => ({ ...prev, status: 'done' }));
            break;
          }
          case 'error': {
            const data = event.data as { code?: string; message?: string };
            setState((prev) => ({
              ...prev,
              status: 'error',
              error: data?.message ?? '复盘生成失败',
            }));
            break;
          }
          case 'done': {
            setState((prev) => ({
              ...prev,
              status: prev.status === 'error' ? 'error' : 'done',
            }));
            break;
          }
          default:
            // `ping` and unknown events — ignore (forward-compat).
            break;
        }
      }, controller.signal);

      setState((prev) =>
        prev.status === 'streaming' ? { ...prev, status: 'done' } : prev,
      );
    } catch (err) {
      if (controller.signal.aborted) return;
      setState((prev) => ({
        ...prev,
        status: 'error',
        error: err instanceof Error ? err.message : '复盘生成失败',
      }));
    }
  }, []);

  return {
    state,
    isStreaming: state.status === 'streaming',
    start,
    reset,
  };
}
