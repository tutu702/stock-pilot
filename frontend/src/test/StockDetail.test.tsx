/**
 * 个股详情(自选里点个股弹出的窗口) —— 失败与降级两种状态。
 *
 * 覆盖两件事：
 *   1. 加载失败时**要说出原因** —— 「源没配」和「上游挂了」的处理方式不同；
 *   2. 报价降级(上游拿不到, 退回最后一次已知报价)时显示「数据滞后」。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { ApiError } from '../api/error';
import { stocksApi } from '../api/stocks';
import { watchlistApi } from '../api/watchlist';
import { StockDetailContent } from '../pages/Stock';

const { navigateMock } = vi.hoisted(() => ({ navigateMock: vi.fn() }));

vi.mock('react-router-dom', async (importOriginal) => {
  const actual = await importOriginal<typeof import('react-router-dom')>();
  return { ...actual, useNavigate: () => navigateMock };
});

vi.mock('../api/stocks', () => ({
  stocksApi: {
    detail: vi.fn(),
    kline: vi.fn(),
    intraday: vi.fn(),
    fundamentals: vi.fn(),
    levels: vi.fn(),
  },
}));

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    list: vi.fn(),
    add: vi.fn(),
    remove: vi.fn(),
  },
}));

const DETAIL = {
  code: '300285',
  name: '国瓷材料',
  market: 'SZ' as const,
  industry: '',
  list_date: '2009-03-27',
  status: 'listed' as const,
  quote: {
    code: 'SZ300285',
    name: '国瓷材料',
    price: 35.04,
    change: 1.2,
    change_pct: 3.54,
    open: 34.0,
    prev_close: 33.84,
    high: 35.5,
    low: 33.9,
    volume: 30000,
    amount: 100_000_000,
    turnover_pct: 2.5,
    pe_ttm: 30,
    pb: 4.2,
    timestamp: '2026-12-03T03:00:00Z',
  },
  is_watchlisted: true,
  degraded: false,
};

function makeWrapper() {
  return function Wrapper({ children }: { children: ReactNode }) {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    return (
      <QueryClientProvider client={client}>
        <MemoryRouter>{children}</MemoryRouter>
      </QueryClientProvider>
    );
  };
}

beforeEach(() => {
  vi.mocked(watchlistApi.list).mockResolvedValue({
    items: [{ id: 'w1', code: '300285', symbol: 'SZ300285', name: '国瓷材料' }],
    groups: [],
    as_of: '2026-12-03T03:00:00Z',
    elapsed_ms: 1,
    tab_stats: {},
    data_source: 'tickflow',
  } as never);
  vi.mocked(stocksApi.kline).mockResolvedValue({
    code: '300285',
    bars: [],
    indicators: null,
    as_of: '2026-12-03T03:00:00Z',
  } as never);
  vi.mocked(stocksApi.intraday).mockResolvedValue([] as never);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('StockDetailContent', () => {
  it('加载失败时说清楚原因', async () => {
    vi.mocked(stocksApi.detail).mockRejectedValue(
      new ApiError(503, {
        code: 'data_source.not_configured',
        message: '数据源不可用：扶摇未配置 FUYAO_API_KEY',
      }),
    );
    render(<StockDetailContent code="300285" onClose={() => {}} />, {
      wrapper: makeWrapper(),
    });
    await waitFor(() => {
      expect(screen.getByText(/股票数据加载失败/)).toBeInTheDocument();
    });
    // 光写「加载失败」的话, 用户分不清是「源没配」还是「上游挂了」。
    expect(screen.getByText(/扶摇未配置 FUYAO_API_KEY/)).toBeInTheDocument();
  });

  it('报价降级时显示「数据滞后」', async () => {
    vi.mocked(stocksApi.detail).mockResolvedValue({ ...DETAIL, degraded: true });
    render(<StockDetailContent code="300285" onClose={() => {}} />, {
      wrapper: makeWrapper(),
    });
    await waitFor(() => {
      expect(screen.getByText('数据滞后')).toBeInTheDocument();
    });
    // 名字照常显示 —— 降级的是报价, 不是资料。
    expect(screen.getByText('国瓷材料')).toBeInTheDocument();
  });

  it('报价正常时不显示降级标记', async () => {
    vi.mocked(stocksApi.detail).mockResolvedValue(DETAIL);
    render(<StockDetailContent code="300285" onClose={() => {}} />, {
      wrapper: makeWrapper(),
    });
    await waitFor(() => {
      expect(screen.getByText('国瓷材料')).toBeInTheDocument();
    });
    expect(screen.queryByText('数据滞后')).not.toBeInTheDocument();
  });

  it('换手率是 null 时不炸 —— 后端 Option → null, 不是 undefined', async () => {
    // ★ 后端的 `turnover_pct` 是 `Option<f64>` —— 没有值时序列化成 **null**。
    //   之前前端写的是 `turnover_pct?: number`, 判断又只查 `!== undefined`,
    //   于是 null 被放行 → `null.toFixed(2)` → 渲染期抛错 → 整页白屏
    //   (ErrorBoundary: "Cannot read properties of null (reading 'toFixed')")。
    vi.mocked(stocksApi.detail).mockResolvedValue({
      ...DETAIL,
      quote: { ...DETAIL.quote, turnover_pct: null },
    });
    render(<StockDetailContent code="300285" onClose={() => {}} />, {
      wrapper: makeWrapper(),
    });
    await waitFor(() => {
      expect(screen.getByText('国瓷材料')).toBeInTheDocument();
    });
    // 没有换手率就不显示那一段 —— 而不是把整个页面炸掉。
    expect(screen.queryByText(/换手/)).not.toBeInTheDocument();
  });

  it('「问 AI」跳到工作台(首页路由)并带上这只票', async () => {
    // ★ 工作台是**首页**(路由表里的 index 路由)—— 没有 `/home` 这条路由,
    //   跳过去只会落到 catch-all 的 404 页(用户实测)。
    vi.mocked(stocksApi.detail).mockResolvedValue(DETAIL);
    render(<StockDetailContent code="300285" onClose={() => {}} />, {
      wrapper: makeWrapper(),
    });
    await waitFor(() => expect(screen.getByText('国瓷材料')).toBeInTheDocument());

    fireEvent.click(screen.getByLabelText('问 AI'));

    expect(navigateMock).toHaveBeenCalledTimes(1);
    const target = navigateMock.mock.calls[0][0] as string;
    expect(target.startsWith('/?attach=')).toBe(true);
    const payload = JSON.parse(decodeURIComponent(target.slice('/?attach='.length)));
    expect(payload).toEqual({ type: 'stock', code: '300285', name: '国瓷材料' });
  });
});
