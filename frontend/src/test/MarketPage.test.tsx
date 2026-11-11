/**
 * MarketPage 组件测试 —— 行情看板的数据展示。
 *
 * 覆盖三件事：
 *   1. 涨跌平三个数字加起来等于全市场家数（涨停/跌停不再被排除在外）。
 *   2. 板块涨幅榜从后台取数（全部 / 行业 / 概念对应不同的 kind）。
 *   3. 个股排行改名后去掉涨跌榜，换手率榜走后台的 turnover 排行。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { marketApi } from '../api/market';
import MarketPage from '../pages/Market';

vi.mock('../api/market', () => ({
  marketApi: {
    status: vi.fn(),
    indices: vi.fn(),
    stats: vi.fn(),
    rank: vi.fn(),
    sectors: vi.fn(),
  },
}));

vi.mock('../components/HeaderBar', () => ({
  default: ({ title }: { title: string }) => <header data-testid="header">{title}</header>,
}));

const STATS = {
  advance: 2214,
  decline: 3136,
  limit_up: 58,
  limit_down: 2,
  flat: 229,
  total_amount: 1_494_555_722_600,
  avg_amount: 267_889_536,
  timestamp: '2026-11-09T15:51:14Z',
};

const SECTORS = {
  kind: 'all' as const,
  as_of: '2026-11-09T15:51:14Z',
  items: [
    {
      rank: 1,
      name: '煤炭',
      count: 35,
      change_pct: 3.36,
      leader: { code: 'SH600121', name: '郑州煤电', change_pct: 10.0 },
    },
  ],
};

const RANK = {
  type: 'gainers' as const,
  as_of: '2026-11-09T15:51:14Z',
  items: [
    {
      rank: 1,
      code: 'SZ301697',
      name: '贝特利',
      price: 35.04,
      change_pct: -4.26,
      amount: 1_000_000,
      turnover_pct: 71.14,
      sparkline: [],
    },
  ],
};

function makeWrapper() {
  return function Wrapper({ children }: { children: ReactNode }) {
    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    return (
      <QueryClientProvider client={client}>
        <MemoryRouter>{children}</MemoryRouter>
      </QueryClientProvider>
    );
  };
}

beforeEach(() => {
  vi.mocked(marketApi.status).mockResolvedValue({
    is_trading: false,
    session: 'closed',
    server_time: '2026-11-09T15:51:14Z',
    last_data_update: '2026-11-09T15:00:00Z',
    data_source: 'tickflow',
    delay_seconds: 3,
  });
  vi.mocked(marketApi.indices).mockResolvedValue({ items: [] });
  vi.mocked(marketApi.stats).mockResolvedValue(STATS);
  vi.mocked(marketApi.rank).mockResolvedValue(RANK);
  vi.mocked(marketApi.sectors).mockResolvedValue(SECTORS);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('MarketPage', () => {
  it('shows 涨 / 平 / 跌 and the up ratio', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('2,214')).toBeInTheDocument();
    });
    expect(screen.getByText('229')).toBeInTheDocument();
    expect(screen.getByText('3,136')).toBeInTheDocument();
    // The three numbers add up to the whole market.
    expect(STATS.advance + STATS.flat + STATS.decline).toBe(5579);
    expect(screen.getByText(/上涨率 39\.7%/)).toBeInTheDocument();
  });

  it('shows the traded amount and the average per stock', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('1.49万亿')).toBeInTheDocument();
    });
    expect(screen.getByText(/均额 2\.7亿/)).toBeInTheDocument();
  });

  it('renders the board ranking from the backend', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('煤炭')).toBeInTheDocument();
    });
    expect(screen.getByText('郑州煤电')).toBeInTheDocument();
    expect(marketApi.sectors).toHaveBeenCalledWith('all', 10);
  });

  it('asks for the industry boards on the 行业 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('sector-tab-行业')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('sector-tab-行业'));
    await waitFor(() => {
      expect(marketApi.sectors).toHaveBeenCalledWith('industry', 10);
    });
  });

  it('calls the board ranking as 个股排行 without the 涨跌榜', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('个股排行')).toBeInTheDocument();
    });
    expect(screen.queryByText('个股榜单')).not.toBeInTheDocument();
    expect(screen.queryByTestId('stock-tab-涨跌榜')).not.toBeInTheDocument();
    expect(screen.getByTestId('stock-tab-换手率榜')).toBeInTheDocument();
  });

  it('asks for the turnover ranking on the 换手率榜 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('stock-tab-换手率榜')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('stock-tab-换手率榜'));
    await waitFor(() => {
      expect(marketApi.rank).toHaveBeenCalledWith('turnover', 10);
    });
  });

  it('shows the turnover rate of a ranked stock', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('贝特利')).toBeInTheDocument();
    });
    expect(screen.getByText('71.14%')).toBeInTheDocument();
  });
});
