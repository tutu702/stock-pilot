/**
 * `useStockAnalysisStream` — the AI stock-analysis stream.
 *
 * Same shape as the recap stream: `analysis.meta` first (the price-level
 * summary), then the report body as `message.delta` frames.
 */

import { useCallback, useEffect, useRef, useState } from 'react';

import { AnalysisMeta } from '../api/stockAnalysis';
import { openSSE, consumeSSE, SSEEvent } from '../api/sse';

export type StockAnalysisStatus = 'idle' | 'streaming' | 'done' | 'error';

export interface StockAnalysisStreamState {
  status: StockAnalysisStatus;
  meta: AnalysisMeta | null;
  /** The Markdown body generated so far. */
  content: string;
  error: string | null;
}

const INITIAL: StockAnalysisStreamState = {
  status: 'idle',
  meta: null,
  content: '',
  error: null,
};

export interface UseStockAnalysisStream {
  state: StockAnalysisStreamState;
  isStreaming: boolean;
  start: (args: { code: string; focus?: string }) => Promise<void>;
  reset: () => void;
}

export function useStockAnalysisStream(): UseStockAnalysisStream {
  const [state, setState] = useState<StockAnalysisStreamState>(INITIAL);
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

  const start = useCallback(
    async (args: { code: string; focus?: string }) => {
      abortRef.current?.abort();
      const controller = new AbortController();
      abortRef.current = controller;

      setState({ status: 'streaming', meta: null, content: '', error: null });

      try {
        const response = await openSSE(
          '/analysis/stock/stream',
          { code: args.code, focus: args.focus ?? '' },
          controller.signal,
        );
        const body = response.body;
        if (!body) throw new Error('空响应');

        await consumeSSE(
          body,
          (event: SSEEvent) => {
            switch (event.event) {
              case 'analysis.meta': {
                const meta = event.data as AnalysisMeta;
                setState((prev) => ({ ...prev, meta }));
                break;
              }
              case 'message.delta': {
                const data = event.data as { content?: string };
                if (typeof data?.content === 'string') {
                  setState((prev) => ({
                    ...prev,
                    content: prev.content + data.content,
                  }));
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
                  error: data?.message ?? '分析生成失败',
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
                break;
            }
          },
          controller.signal,
        );

        setState((prev) =>
          prev.status === 'streaming' ? { ...prev, status: 'done' } : prev,
        );
      } catch (err) {
        if (controller.signal.aborted) return;
        setState((prev) => ({
          ...prev,
          status: 'error',
          error: err instanceof Error ? err.message : '分析生成失败',
        }));
      }
    },
    [],
  );

  return {
    state,
    isStreaming: state.status === 'streaming',
    start,
    reset,
  };
}
