/**
 * `useQuote` 的轮询节奏单测。
 *
 * 盯两件事:
 *   1. **节奏是 4 次/分钟**(15 秒一次)—— 全项目统一的行情轮询档位;
 *   2. **端点报错时退避到 60 秒** —— 失败的接口不该被 4 次/分钟地捶,
 *      那正是 DevTools 里「大量频繁的请求」的来源;
 *   3. **请求不重叠** —— 下一轮在上一轮结束之后才排, 慢响应不会叠成堆。
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import type { ReactNode } from 'react';

import { ApiError } from '../api/error';
import { stocksApi } from '../api/stocks';
import { broadcastQuoteUpdate, useQuote } from '../hooks/useQuote';

vi.mock('../api/stocks', () => ({
  stocksApi: { detail: vi.fn() },
}));

const DETAIL = {
  code: '000518',
  name: '四环生物',
  market: 'SZ',
  industry: '',
  list_date: null,
  status: 'listed',
  quote: {
    price: 5.1,
    change: 0.1,
    change_pct: 2.0,
    open: 5.0,
    prev_close: 5.0,
    high: 5.2,
    low: 4.9,
    volume: 1000,
    amount: 50000,
    timestamp: '2026-12-03T03:00:00Z',
  },
  is_watchlisted: false,
  degraded: false,
};

function makeWrapper() {
  return function Wrapper({ children }: { children: ReactNode }) {
    // `retry: false` —— 让调用次数可预期(应用默认是 retry: 1)。
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    return <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  };
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  vi.useRealTimers();
  vi.clearAllMocks();
});

describe('useQuote 轮询', () => {
  it('15 秒一次 —— 4 次/分钟', async () => {
    vi.mocked(stocksApi.detail).mockResolvedValue(DETAIL as never);
    renderHook(() => useQuote('000518'), { wrapper: makeWrapper() });

    await waitFor(() => expect(stocksApi.detail).toHaveBeenCalledTimes(1));
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(3);
  });

  it('端点报错时退避到 60 秒 —— 不再 4 次/分钟地捶', async () => {
    vi.mocked(stocksApi.detail).mockRejectedValue(
      new ApiError(500, { code: 'internal', message: 'HTTP 500' }),
    );
    renderHook(() => useQuote('000518'), { wrapper: makeWrapper() });

    await waitFor(() => expect(stocksApi.detail).toHaveBeenCalledTimes(1));
    // 第一轮失败 → 15 秒后还有一次重试。
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(2);
    // 再失败 → 退避到 60 秒: 接下来的 15 秒里不再请求。
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(30_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(2);
    // 满 60 秒才有下一次。
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(3);
  });

  it('请求不重叠 —— 上一轮没回来就不排下一轮', async () => {
    // 初始值是空实现 —— TS 看不见「在回调里被赋值」, 不给初值会被窄化成 never。
    let release: () => void = () => {};
    vi.mocked(stocksApi.detail).mockImplementation(
      () =>
        new Promise((resolve) => {
          release = () => resolve(DETAIL as never);
        }),
    );
    renderHook(() => useQuote('000518'), { wrapper: makeWrapper() });

    await waitFor(() => expect(stocksApi.detail).toHaveBeenCalledTimes(1));
    // 上一轮还挂着 —— 推进两个轮询周期也不该有第二个请求。
    await vi.advanceTimersByTimeAsync(30_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(1);
    // 上一轮回来之后, 下一轮才排上。
    release();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(2);
  });

  it('pollMs: false —— 完全不轮询详情接口', async () => {
    vi.mocked(stocksApi.detail).mockResolvedValue(DETAIL as never);
    renderHook(() => useQuote('000518', { pollMs: false }), { wrapper: makeWrapper() });

    await waitFor(() => expect(stocksApi.detail).toHaveBeenCalledTimes(1));
    await vi.advanceTimersByTimeAsync(120_000);
    expect(stocksApi.detail).toHaveBeenCalledTimes(1);
  });

  it('实时推送用项目符号(SZ000518)也能命中裸码(000518)的页面', async () => {
    // ★ 后端推的是**项目符号**(`SZ000518`), 页面上的 code 常常是**裸码**
    //   (`000518`)。不归一就永远比不相等 —— 实时推送静默失效, 页面只剩
    //   轮询能更新报价(个股分析页关了轮询, 这里就断了)。
    vi.mocked(stocksApi.detail).mockResolvedValue(DETAIL as never);
    const { result } = renderHook(() => useQuote('000518'), { wrapper: makeWrapper() });

    await waitFor(() => expect(result.current.quote?.price).toBe(5.1));

    act(() => {
      broadcastQuoteUpdate({
        code: 'SZ000518',
        quote: { ...DETAIL.quote, price: 5.9 } as never,
      });
    });

    await waitFor(() => expect(result.current.quote?.price).toBe(5.9));
  });
});
