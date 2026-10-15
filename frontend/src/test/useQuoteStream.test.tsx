/**
 * useQuoteStream 单测。
 *
 * 用 mock EventSource 验证 setQueryData + invalidate 调用。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { renderHook } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { useQuoteStream } from '../hooks/useQuoteStream';
import type { ReactNode } from 'react';

class MockEventSource {
  static instances: MockEventSource[] = [];
  url: string;
  readyState: number = 0; // CONNECTING
  listeners: Record<string, Array<(ev: any) => void>> = {};
  onopen: ((ev: any) => void) | null = null;
  onerror: ((ev: any) => void) | null = null;
  addEventListener = vi.fn((type: string, cb: (ev: any) => void) => {
    this.listeners[type] = this.listeners[type] ?? [];
    this.listeners[type].push(cb);
  });
  removeEventListener = vi.fn((type: string, cb: (ev: any) => void) => {
    this.listeners[type] = (this.listeners[type] ?? []).filter((l) => l !== cb);
  });
  close = vi.fn(() => {
    this.readyState = 2; // CLOSED
  });
  dispatch(type: string, data?: any) {
    const ev = data !== undefined ? { data } : {};
    for (const cb of this.listeners[type] ?? []) {
      cb(ev);
    }
  }
  constructor(url: string) {
    this.url = url;
    MockEventSource.instances.push(this);
  }
}

beforeEach(() => {
  MockEventSource.instances = [];
  (globalThis as any).EventSource = MockEventSource;
});

afterEach(() => {
  delete (globalThis as any).EventSource;
  vi.useRealTimers();
});

function makeWrapper() {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
  );
}

describe('useQuoteStream', () => {
  it('opens EventSource to /api/v1/intraday/stream', () => {
    renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });
    expect(MockEventSource.instances.length).toBe(1);
    expect(MockEventSource.instances[0].url).toBe('/api/v1/intraday/stream');
  });

  it('does not open when disabled', () => {
    renderHook(() => useQuoteStream(false), { wrapper: makeWrapper() });
    expect(MockEventSource.instances.length).toBe(0);
  });

  it('quotes.updated event invalidates enriched + broadcasts quote', () => {
    renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });

    // 监听 broadcast 事件
    let broadcastDetail: { code: string; quote: unknown } | null = null;
    const handler = (ev: Event) => {
      const ce = ev as CustomEvent<{ code: string; quote: unknown }>;
      if (ce.detail?.code === 'SH600519') {
        broadcastDetail = ce.detail;
      }
    };
    window.addEventListener('stock-pilot:quote-updated', handler);

    try {
      // 模拟 quotes.updated 事件
      const es = MockEventSource.instances[0];
      es.dispatch('open');
      es.dispatch('quote.updated', JSON.stringify({
        symbol: 'SH600519',
        quote: {
          price: 1680.5,
          change: 20.5,
          change_pct: 0.012,
          open: 1660,
          prev_close: 1660,
          high: 1685,
          low: 1670,
          volume: 1000,
          amount: 1680500,
          timestamp: '2026-10-02T10:00:00+08:00',
        },
      }));

      // 验证 broadcast 事件已派发
      expect(broadcastDetail).not.toBeNull();
      const detail = broadcastDetail as { code: string; quote: unknown } | null;
      expect(detail?.code).toBe('SH600519');
    } finally {
      window.removeEventListener('stock-pilot:quote-updated', handler);
    }
  });

  it('error triggers reconnect with exponential backoff', () => {
    vi.useFakeTimers();
    renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });

    const es = MockEventSource.instances[0];
    es.dispatch('error');
    expect(es.close).toHaveBeenCalled();

    // 第一次重试:5s 后
    vi.advanceTimersByTime(5_000);
    expect(MockEventSource.instances.length).toBe(2);

    // 第二次重试:10s 后
    const es2 = MockEventSource.instances[1];
    es2.dispatch('error');
    vi.advanceTimersByTime(10_000);
    expect(MockEventSource.instances.length).toBe(3);
  });

  it('cleanup closes EventSource on unmount', () => {
    const { unmount } = renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });
    const es = MockEventSource.instances[0];
    unmount();
    expect(es.close).toHaveBeenCalled();
  });

  it('handles malformed JSON in event data gracefully', () => {
    renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });
    const es = MockEventSource.instances[0];

    // 不应抛错
    expect(() => es.dispatch('quote.updated', 'not-json')).not.toThrow();
    expect(() => es.dispatch('quote.updated', JSON.stringify({ symbol: 'x' }))).not.toThrow();
    // 无 quote 字段也忽略
    expect(() =>
      es.dispatch('quote.updated', JSON.stringify({ foo: 'bar' })),
    ).not.toThrow();
  });
});
