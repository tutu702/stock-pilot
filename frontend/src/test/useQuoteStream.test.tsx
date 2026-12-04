/**
 * useQuoteStream 单测。
 *
 * 用 mock EventSource 验证 setQueryData + invalidate 调用。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { renderHook } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { useQuoteStream } from '../hooks/useQuoteStream';
import { QK, SSE_INVALIDATE_PREFIXES } from '../lib/queryKeys';
import type { ReactNode } from 'react';

// 会话里的 access token —— `EventSource` 不能带请求头, 鉴权走查询参数,
// 所以这个 token 决定连上去的 URL。
const { mockToken } = vi.hoisted(() => ({ mockToken: { value: null as string | null } }));

vi.mock('../auth/store', () => ({
  useSessionStore: {
    getState: () => ({ accessToken: mockToken.value }),
  },
}));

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
  mockToken.value = null;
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

  it('带上 access token —— EventSource 不能自定义请求头', () => {
    mockToken.value = 'tok-123';
    renderHook(() => useQuoteStream(), { wrapper: makeWrapper() });
    expect(MockEventSource.instances[0].url).toBe(
      '/api/v1/intraday/stream?token=tok-123',
    );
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

// ── 请求风暴的回归用例 ──────────────────────────────────────────────────────
// 行情事件很密(每个 tick 每只变了的票一条)。每条事件都 invalidate 一次 =
// 自选表被刷成请求风暴, 还会把 60 次/分钟的限流打爆 —— 连带个股详情都
// 拿不到数据(429)。所以: 只在「这只票在自选里」时失效, 并且合并成一次。
describe('useQuoteStream 的失效合并', () => {
  function quoteEvent(symbol: string) {
    return JSON.stringify({
      symbol,
      quote: {
        price: 10,
        change: 0.1,
        change_pct: 1,
        open: 9.9,
        prev_close: 9.9,
        high: 10.1,
        low: 9.8,
        volume: 100,
        amount: 1000,
        timestamp: '2026-10-02T10:00:00+08:00',
      },
    });
  }

  function wrapperWith(client: QueryClient) {
    return ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    );
  }

  it('一串事件只触发一次失效', async () => {
    vi.useFakeTimers();
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    // 自选里有这只票。
    client.setQueryData(QK.watchlist(), [
      { id: 'w1', code: '300285', symbol: 'SZ300285', name: '国瓷材料' },
    ]);
    const invalidate = vi.spyOn(client, 'invalidateQueries');

    renderHook(() => useQuoteStream(), { wrapper: wrapperWith(client) });
    const es = MockEventSource.instances[0];
    es.dispatch('open');
    for (let i = 0; i < 10; i += 1) {
      es.dispatch('quote.updated', quoteEvent('SZ300285'));
    }

    expect(invalidate).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1000);
    // 10 条事件 → 每个白名单前缀各失效一次(不是 10 轮)。
    expect(invalidate).toHaveBeenCalledTimes(SSE_INVALIDATE_PREFIXES.length);
  });

  it('不在自选里的票不触发自选表刷新', async () => {
    vi.useFakeTimers();
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    client.setQueryData(QK.watchlist(), [
      { id: 'w1', code: '300285', symbol: 'SZ300285', name: '国瓷材料' },
    ]);
    const invalidate = vi.spyOn(client, 'invalidateQueries');

    renderHook(() => useQuoteStream(), { wrapper: wrapperWith(client) });
    const es = MockEventSource.instances[0];
    es.dispatch('open');
    es.dispatch('quote.updated', quoteEvent('SH600519'));
    vi.advanceTimersByTime(1000);

    expect(invalidate).not.toHaveBeenCalled();
  });
});
