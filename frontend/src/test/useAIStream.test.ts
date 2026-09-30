/**
 * useAIStream tests — Issue #22 (SPEC §4.9).
 *
 * The hook owns the SSE lifecycle. We mock `fetch` to return a synthetic
 * `ReadableStream` so we can exercise the full state machine without
 * hitting the network.
 */

import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { renderHook, act } from '@testing-library/react';

import { useAIStream } from '../hooks/useAIStream';
import { __resetSessionForTests, useSessionStore } from '../auth/store';

/** Build a mock Response whose body is a ReadableStream that yields
 *  the supplied SSE chunks one at a time. */
function sseResponse(chunks: string[]): Response {
  const encoder = new TextEncoder();
  const stream = new ReadableStream<Uint8Array>({
    async start(controller) {
      for (const chunk of chunks) {
        controller.enqueue(encoder.encode(chunk));
        // Yield to the microtask queue so the hook's loop can drain.
        await new Promise((r) => setTimeout(r, 0));
      }
      controller.close();
    },
  });

  return new Response(stream, {
    status: 200,
    headers: { 'content-type': 'text/event-stream' },
  });
}

function jsonResponse(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

describe('useAIStream', () => {
  // vi.spyOn returns a MockInstance — the structural type is loose
  // enough that mocking just the methods we use avoids type churn.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  let fetchSpy: any;

  beforeEach(() => {
    fetchSpy = vi.spyOn(globalThis, 'fetch');
    // Issue a bearer token so the hook can build the auth header.
    useSessionStore.getState().setSession({
      accessToken: 'test-token',
      refreshToken: 'test-refresh',
      userId: 'user-1',
      email: 'test@example.com',
      nickname: 'tester',
    });
  });

  afterEach(() => {
    fetchSpy.mockRestore();
    __resetSessionForTests();
    vi.useRealTimers();
  });

  it('transitions idle → connecting → streaming → done and accumulates content', async () => {
    fetchSpy.mockResolvedValue(
      sseResponse([
        'event: message.start\ndata: {"messageId":"m1"}\n\n',
        'event: message.delta\ndata: {"content":"你好"}\n\n',
        'event: message.delta\ndata: {"content":"，世界"}\n\n',
        'event: message.done\ndata: {"messageId":"m1","totalTokens":7}\n\n',
        'event: done\ndata: {}\n\n',
      ]),
    );

    const { result } = renderHook(() => useAIStream());
    expect(result.current.state.status).toBe('idle');

    await act(async () => {
      await result.current.start({
        conversationId: 'conv-1',
        content: '你好',
      });
    });

    // Flush any pending RAF so the buffered content lands in state.
    await act(async () => {
      await new Promise((r) => requestAnimationFrame(() => r(null)));
    });

    expect(result.current.state.status).toBe('done');
    expect(result.current.state.assistantMessageId).toBe('m1');
    expect(result.current.state.totalTokens).toBe(7);
    expect(result.current.state.content).toBe('你好，世界');
  });

  it('stop() aborts the fetch and surfaces status: "stopped"', async () => {
    // Use a stream that enqueues one chunk and then stays open until
    // the abort fires. We open a separate reader here so we don't
    // depend on consumeSSE's internal reader for cancellation timing.
    const encoder = new TextEncoder();
    const holder: {
      controller: ReadableStreamDefaultController<Uint8Array> | null;
    } = { controller: null };
    const stream = new ReadableStream<Uint8Array>({
      start(controller) {
        holder.controller = controller;
        controller.enqueue(
          encoder.encode('event: message.delta\ndata: {"content":"hi"}\n\n'),
        );
      },
    });
    fetchSpy.mockResolvedValue(
      new Response(stream, {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      }),
    );

    const { result } = renderHook(() => useAIStream());

    // Kick off the stream WITHOUT awaiting it (start() will hang on
    // reader.read() since the source stays open). We just need the
    // state to settle into `streaming` so stop() has something to do.
    void act(() => {
      result.current.start({ conversationId: 'conv-1', content: 'q' });
    });

    // Wait for at least one delta to land and the hook to flip to
    // `streaming`. We poll the state so we don't race the consumer.
    await act(async () => {
      for (let i = 0; i < 50 && !result.current.isStreaming; i++) {
        await new Promise((r) => setTimeout(r, 10));
      }
    });
    expect(result.current.isStreaming).toBe(true);

    await act(async () => {
      await result.current.stop();
      // Stop() also POSTs /stream/stop — wait for that microtask
      // queue to drain before assertions.
      await new Promise((r) => setTimeout(r, 10));
    });

    expect(result.current.state.status).toBe('stopped');
    // Partial content is preserved so the bubble still shows the prefix.
    expect(result.current.state.content).toBe('hi');

    // Cleanup the open controller so vitest doesn't hang. The abort
    // path may have already closed it via reader.cancel(); swallow
    // the "already closed" error in that case.
    try {
      holder.controller?.close();
    } catch {
      /* already closed by reader.cancel() */
    }
  });

  it('surfaces an error envelope on a non-2xx response', async () => {
    fetchSpy.mockResolvedValue(
      jsonResponse(502, {
        code: 'upstream.llm_error',
        message: 'AI upstream unavailable',
      }),
    );

    const { result } = renderHook(() => useAIStream());
    await act(async () => {
      await result.current.start({
        conversationId: 'conv-1',
        content: 'q',
      });
    });

    expect(result.current.state.status).toBe('error');
    expect(result.current.state.errorCode).toBe('upstream.llm_error');
    expect(result.current.state.errorMessage).toBe('AI upstream unavailable');
  });

  it('handles a `message.done` event without a trailing `done` frame', async () => {
    fetchSpy.mockResolvedValue(
      sseResponse([
        'event: message.start\ndata: {"messageId":"m9"}\n\n',
        'event: message.delta\ndata: {"content":"a"}\n\n',
        'event: message.done\ndata: {"messageId":"m9","totalTokens":1}\n\n',
      ]),
    );

    const { result } = renderHook(() => useAIStream());
    await act(async () => {
      await result.current.start({ conversationId: 'c', content: 'q' });
    });

    await act(async () => {
      await new Promise((r) => requestAnimationFrame(() => r(null)));
    });

    // Some servers omit the trailing `done` frame — `message.done`
    // alone must be enough to transition the hook to a terminal state.
    expect(result.current.state.status).toBe('done');
    expect(result.current.state.assistantMessageId).toBe('m9');
    expect(result.current.state.totalTokens).toBe(1);
    expect(result.current.state.content).toBe('a');
  });

  it('parses an `error` event from the stream', async () => {
    fetchSpy.mockResolvedValue(
      sseResponse([
        'event: message.start\ndata: {"messageId":"m1"}\n\n',
        'event: error\ndata: {"code":"upstream.llm_rate_limit","message":"限流"}\n\n',
      ]),
    );

    const { result } = renderHook(() => useAIStream());
    await act(async () => {
      await result.current.start({ conversationId: 'c', content: 'q' });
    });

    expect(result.current.state.status).toBe('error');
    expect(result.current.state.errorCode).toBe('upstream.llm_rate_limit');
    expect(result.current.state.errorMessage).toBe('限流');
  });

  it('reset() returns the hook to the idle state', async () => {
    fetchSpy.mockResolvedValue(
      sseResponse([
        'event: message.delta\ndata: {"content":"x"}\n\n',
        'event: done\ndata: {}\n\n',
      ]),
    );

    const { result } = renderHook(() => useAIStream());
    await act(async () => {
      await result.current.start({ conversationId: 'c', content: 'q' });
    });

    expect(result.current.state.content).toBe('x');

    act(() => {
      result.current.reset();
    });

    expect(result.current.state.status).toBe('idle');
    expect(result.current.state.content).toBe('');
  });

  it('POSTs to /ai/conversations/:id/stream with the body and auth header', async () => {
    fetchSpy.mockResolvedValue(
      sseResponse(['event: done\ndata: {}\n\n']),
    );

    const { result } = renderHook(() => useAIStream());
    await act(async () => {
      await result.current.start({
        conversationId: 'conv-abc',
        content: '你好',
        attachments: [{ type: 'stock', code: 'SH600519' }],
      });
    });

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const [url, init] = fetchSpy.mock.calls[0] as [string, RequestInit];
    expect(url).toContain('/ai/conversations/conv-abc/stream');
    expect(init.method).toBe('POST');
    const headers = init.headers as Record<string, string>;
    expect(headers.Authorization).toBe('Bearer test-token');
    const body = JSON.parse(init.body as string);
    expect(body.content).toBe('你好');
    expect(body.attachments).toEqual([{ type: 'stock', code: 'SH600519' }]);
  });
});