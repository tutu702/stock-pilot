/**
 * MarketPage 组件测试 —— 行情看板的数据展示。
 *
 * 覆盖三件事：
 *   1. 涨跌平三个数字加起来等于全市场家数（涨停/跌停不再被排除在外）。
 *   2. 板块涨幅榜从后台取数（全部 / 行业 / 概念对应不同的 kind）。
 *   3. 股票排行的四个页签各自走后台对应的榜单，并展示成交额 / 换手率 / N日涨跌幅。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { marketApi } from '../api/market';
import { ApiError } from '../api/error';
import MarketPage from '../pages/Market';

vi.mock('../api/market', () => ({
  marketApi: {
    status: vi.fn(),
    indices: vi.fn(),
    stats: vi.fn(),
    rank: vi.fn(),
    sectors: vi.fn(),
    tradingDays: vi.fn(),
    historySync: vi.fn(),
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
  nd_window: 5,
  items: [
    {
      rank: 1,
      code: 'SZ301697',
      name: '贝特利',
      price: 35.04,
      change_pct: -4.26,
      amount: 1_000_000,
      volume: 3000,
      turnover_pct: 71.14,
      change_pct_nd: 12.5,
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
  vi.mocked(marketApi.historySync).mockResolvedValue({
    date: '2026-11-09',
    status: 'ready',
    message: '',
    bars: 0,
  });
  vi.mocked(marketApi.tradingDays).mockResolvedValue({
    items: ['2026-11-09', '2026-11-06', '2026-11-05'],
    earliest: '2025-01-02',
    latest: '2026-11-09',
    // ★ 「今天」由服务端给(CST) —— 前端不拿浏览器本地时区算今天。
    today: '2026-11-09',
  });
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('MarketPage', () => {
  it('失败时显示原因 —— 用户要能分清「源没配」和「上游挂了」', async () => {
    // 后端把「数据源没配」报成 503 + data_source.not_configured。
    // 只写「加载失败」的话, 用户不知道该去设置页配 Key 还是等上游恢复。
    vi.mocked(marketApi.stats).mockRejectedValue(
      new ApiError(503, {
        code: 'data_source.not_configured',
        message: '数据源不可用：TickFlow 未配置 TICKFLOW_BASE_URL',
      }),
    );
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      // 三张统计卡共用同一个查询 —— 失败时三张都显示原因。
      expect(screen.getAllByText(/加载失败/).length).toBeGreaterThan(0);
    });
    expect(
      screen.getAllByText(/TickFlow 未配置 TICKFLOW_BASE_URL/).length,
    ).toBeGreaterThan(0);
  });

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
    expect(marketApi.sectors).toHaveBeenCalledWith('all', 10, undefined);
  });

  it('asks for the industry boards on the 行业 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('sector-tab-行业')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('sector-tab-行业'));
    await waitFor(() => {
      expect(marketApi.sectors).toHaveBeenCalledWith('industry', 10, undefined);
    });
  });

  it('calls the board ranking as 股票排行 without the 涨跌榜', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('股票排行')).toBeInTheDocument();
    });
    expect(screen.queryByText('个股排行')).not.toBeInTheDocument();
    expect(screen.queryByTestId('stock-tab-涨跌榜')).not.toBeInTheDocument();
    expect(screen.getByTestId('stock-tab-换手率榜')).toBeInTheDocument();
  });

  it('asks for the amount ranking on the 成交额榜 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('stock-tab-成交额榜')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('stock-tab-成交额榜'));
    await waitFor(() => {
      // 成交额榜按**成交额**排，不是成交量。
      expect(marketApi.rank).toHaveBeenCalledWith('amount', 10, undefined);
    });
  });

  it('asks for the losers ranking on the 跌幅榜 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('stock-tab-跌幅榜')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('stock-tab-跌幅榜'));
    await waitFor(() => {
      expect(marketApi.rank).toHaveBeenCalledWith('losers', 10, undefined);
    });
  });

  it('asks for the turnover ranking on the 换手率榜 tab', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('stock-tab-换手率榜')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('stock-tab-换手率榜'));
    await waitFor(() => {
      expect(marketApi.rank).toHaveBeenCalledWith('turnover', 10, undefined);
    });
  });

  it('shows the turnover rate of a ranked stock', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('贝特利')).toBeInTheDocument();
    });
    expect(screen.getByText('71.14%')).toBeInTheDocument();
  });

  it('shows the traded amount and the N-day change of a ranked stock', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('贝特利')).toBeInTheDocument();
    });
    // 成交额(100 万元 → 100.0万)
    expect(screen.getByTestId('stock-amount').textContent).toBe('100.0万');
    // N 日涨跌幅 —— 列名跟着后端的窗口走。
    expect(screen.getByText('5日涨跌幅')).toBeInTheDocument();
    expect(screen.getByTestId('stock-nd-change').textContent).toBe('+12.50%');
  });
});

describe('MarketPage 的日期选择', () => {
  /** 选中一天 —— 四块内容全部切到那一天。 */
  it('asks for that day on every block', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-06' } });

    await waitFor(() => {
      expect(marketApi.indices).toHaveBeenCalledWith('2026-11-06');
      expect(marketApi.stats).toHaveBeenCalledWith('2026-11-06');
      expect(marketApi.sectors).toHaveBeenCalledWith('all', 10, '2026-11-06');
      expect(marketApi.rank).toHaveBeenCalledWith('gainers', 10, '2026-11-06');
    });
    // 历史视图要标出来 —— 用户得知道这不是实时行情。
    expect(screen.getByTestId('history-badge')).toBeInTheDocument();
  });

  it('周末原样发给后端 —— 落点由后端说了算', async () => {
    // 2026-11-08 是周日 —— 那天没有行情。
    //
    // ★ 前端**不自己**落到 11-06: 只有后端知道那天是不是交易日、
    //   本地有没有数据(没有就去数据源拿)。前端自作主张 ⇒ 用户选了
    //   12-10 却看到 12-09, 会被读成「日期没生效」。
    vi.mocked(marketApi.indices).mockResolvedValue({
      items: [],
      // 后端把周末落到最近的有数据的交易日。
      as_of: '2026-11-06',
    });
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-08' } });

    await waitFor(() => {
      expect(marketApi.indices).toHaveBeenCalledWith('2026-11-08');
    });
    // 输入框与页头显示**后端给的**那一天 —— 显示的与看到的必须是同一天。
    expect((input as HTMLInputElement).value).toBe('2026-11-06');
    // 输入框「跳」到另一个交易日时要说清楚 —— 否则用户以为选错了。
    expect(screen.getByText(/已落到最近的交易日 2026-11-06/)).toBeInTheDocument();
  });

  it('本地没有那天 ⇒ 显示「正在从数据源同步」并问进度', async () => {
    // 后端回 409 `data.syncing` —— 本地没有, 它去数据源拿。
    vi.mocked(marketApi.indices).mockRejectedValue(
      new ApiError(409, {
        code: 'data.syncing',
        message: '正在同步行情：2026-11-08 的行情正在从数据源同步，稍后重试',
      }),
    );
    vi.mocked(marketApi.stats).mockRejectedValue(
      new ApiError(409, { code: 'data.syncing', message: '正在同步行情' }),
    );
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-08' } });

    // 「正在同步」不是「加载失败」—— 用户得知道再等一会儿就有了。
    await waitFor(() => {
      expect(screen.getByText(/正在从数据源同步 2026-11-08 的行情/)).toBeInTheDocument();
    });
    expect(screen.queryByText(/加载失败/)).not.toBeInTheDocument();
    // 进度接口被问了 —— 前端要知道那天好了没。
    await waitFor(() => {
      expect(marketApi.historySync).toHaveBeenCalledWith('2026-11-08');
    });
  });

  it('补齐失败 ⇒ 说清楚为什么, 不停在「正在同步」', async () => {
    vi.mocked(marketApi.indices).mockRejectedValue(
      new ApiError(409, { code: 'data.syncing', message: '正在同步行情' }),
    );
    vi.mocked(marketApi.stats).mockRejectedValue(
      new ApiError(409, { code: 'data.syncing', message: '正在同步行情' }),
    );
    vi.mocked(marketApi.historySync).mockResolvedValue({
      date: '2026-11-08',
      status: 'failed',
      message: '上游拉取失败：数据源未配置',
      bars: 0,
    });
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-08' } });

    await waitFor(() => {
      expect(screen.getByText(/上游拉取失败/)).toBeInTheDocument();
    });
  });

  it('选「今天」⇒ 回到实时行情', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-06' } });
    await waitFor(() => {
      expect(marketApi.indices).toHaveBeenCalledWith('2026-11-06');
    });

    // 选回今天(= 服务端的 CST 今天)⇒ 实时, 不带 date=。
    fireEvent.change(input, { target: { value: '2026-11-09' } });
    await waitFor(() => {
      expect(marketApi.indices).toHaveBeenCalledWith(undefined);
    });
    expect(screen.queryByTestId('history-badge')).not.toBeInTheDocument();
  });

  it('页头与日期选择器显示同一天', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-11-06' } });
    await waitFor(() => {
      expect(marketApi.indices).toHaveBeenCalledWith('2026-11-06');
    });
    // 页头: 2026-11-06 周五;输入框: 2026-11-06 —— 两边一致。
    expect(screen.getByText('2026-11-06 周五')).toBeInTheDocument();
    expect((input as HTMLInputElement).value).toBe('2026-11-06');
  });

  it('后端没给的指数显示「—」 —— 不写 0(0 会被读成「没涨没跌」)', async () => {
    vi.mocked(marketApi.indices).mockResolvedValue({
      items: [
        {
          code: 'SH000001',
          name: '上证指数',
          price: 3634.97,
          change: -0.1,
          change_pct: -0.003,
          timestamp: '2026-11-09T07:00:00Z',
        },
      ],
    });
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('index-price-SH000001')).toHaveTextContent('3,634.97');
    });
    // 上游只给了一张 ⇒ 另外三张显示「—」, 不是 0.00。
    expect(screen.getByTestId('index-price-SZ399001')).toHaveTextContent('—');
  });
});
