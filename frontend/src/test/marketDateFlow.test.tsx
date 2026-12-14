/**
 * 看板的日期选择 —— 端到端(组件 + 真实 api 层, 只 mock fetch)。
 *
 * ★ 组件测试(mock 掉 marketApi)证明「页面把日期交给了 api 层」;
 *   这个用例盯**真实请求地址**: 选了日期之后, 请求里必须带 date=,
 *   而且渲染出来的必须是**那一天**的数据 —— 「按日期拉取」这件事
 *   端到端成立才算数。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import MarketPage from '../pages/Market';

vi.mock('../components/HeaderBar', () => ({
  default: ({ title }: { title: string }) => <header>{title}</header>,
}));

/** 记下每次请求的地址, 用来断言「真的按日期拉了」。 */
const urls: string[] = [];

/** 浏览器本地的今天(测试里当「服务端给的今天」用)。 */
function browserToday(): string {
  const d = new Date();
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  return `${d.getFullYear()}-${mm}-${dd}`;
}

function bodyFor(url: string): unknown {
  if (url.includes('/market/history/sync')) {
    return { date: '2026-12-10', status: 'syncing', message: '正在同步', bars: 0 };
  }
  if (url.includes('/market/trading-days')) {
    return {
      items: ['2026-12-09', '2026-12-08', '2026-12-05'],
      earliest: '2026-07-22',
      latest: '2026-12-09',
      // 「今天」按**服务端**的 CST 给 —— 与浏览器本地时区无关。
      today: browserToday(),
    };
  }
  if (url.includes('/market/stats')) {
    // 实时: 4000 上涨; 历史: 439 上涨 —— 两个数必须不一样, 才看得出切了日期。
    const dated = url.includes('date=');
    return {
      advance: dated ? 439 : 4000,
      decline: dated ? 1884 : 700,
      limit_up: dated ? 22 : 30,
      limit_down: dated ? 2 : 5,
      flat: dated ? 40 : 100,
      total_amount: dated ? 582529409355 : 1227536391413,
      avg_amount: dated ? 246521121 : 219712975,
      timestamp: '2026-12-09T15:00:00+08:00',
    };
  }
  if (url.includes('/market/indices')) {
    return {
      items: [
        {
          code: 'SH000001',
          name: '上证指数',
          price: 3635.07,
          change: -4.52,
          change_pct: -0.12,
          timestamp: '2026-12-09T15:00:00+08:00',
        },
      ],
      // ★ 实时路径**没有** as_of(后端只在历史路径给落点) —— 别在这里
      //   伪造一个, 否则输入框一开始就是「历史那天」, 挑同一个日期时
      //   React 判定值没变 ⇒ onChange 不触发 ⇒ 测的是一个假故障。
      ...(url.includes('date=') ? { as_of: '2026-12-09' } : {}),
    };
  }
  if (url.includes('/market/rank')) {
    return { type: 'gainers', as_of: '2026-12-09T15:00:00+08:00', nd_window: 5, items: [] };
  }
  if (url.includes('/market/sectors')) {
    return { kind: 'all', as_of: '2026-12-09T15:00:00+08:00', items: [] };
  }
  return {
    is_trading: false,
    session: 'closed',
    server_time: '2026-12-10T05:00:00Z',
    last_data_update: '2026-12-10T05:00:00Z',
    data_source: 'tickflow',
    delay_seconds: 3,
  };
}

beforeEach(() => {
  urls.length = 0;
  vi.stubGlobal(
    'fetch',
    vi.fn(async (input: RequestInfo | URL) => {
      const url = String(input);
      urls.push(url);
      return new Response(JSON.stringify(bodyFor(url)), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    }),
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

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

describe('看板按日期拉取', () => {
  it('选了日期 ⇒ 请求带上 date= 且页面显示那一天的数据', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });

    // 先看实时: 上涨 4000。
    await waitFor(() => {
      expect(screen.getByText('4,000')).toBeInTheDocument();
    });
    expect(urls.some((u) => u.includes('/market/stats') && !u.includes('date='))).toBe(true);

    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-12-09' } });

    await waitFor(() => {
      expect(screen.getByText('439')).toBeInTheDocument();
    });
    // ★ 请求地址里必须带 date= —— 后端才知道要给哪一天。
    expect(urls.some((u) => u.includes('/market/stats?date=2026-12-09'))).toBe(true);
    expect(urls.some((u) => u.includes('/market/indices?date=2026-12-09'))).toBe(true);
    // 指数卡显示的是那一天的上证收盘。
    expect(screen.getByTestId('index-price-SH000001')).toHaveTextContent('3,635.07');
  });

  it('选「今天」⇒ 仍然是实时(不带 date=)', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('4,000')).toBeInTheDocument();
    });

    const input = await screen.findByTestId('market-date-input');
    urls.length = 0;
    fireEvent.change(input, { target: { value: browserToday() } });

    await new Promise((r) => setTimeout(r, 300));
    expect(urls.some((u) => u.includes('date='))).toBe(false);
    // 还是实时的数据。
    expect(screen.getByText('4,000')).toBeInTheDocument();
  });

  it('选了本地还没有的那天 ⇒ 照样按那一天去拉(后端去数据源拿)', async () => {
    // 本地宽表只到 2026-12-09 —— 用户选 12-10 是**合法**的
    // (上游有那天的日线), 前端不许把它偷偷换成 12-09。
    render(<MarketPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText('4,000')).toBeInTheDocument();
    });

    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-12-10' } });

    await waitFor(() => {
      expect(
        urls.some((u) => u.includes('/market/stats?date=2026-12-10')),
      ).toBe(true);
    });
    // ★ 请求里就是用户选的那一天 —— 没有被换成 12-09。
    expect(urls.some((u) => u.includes('date=2026-12-09'))).toBe(false);
  });

  it('页头与日期选择器显示同一天', async () => {
    render(<MarketPage />, { wrapper: makeWrapper() });
    const input = await screen.findByTestId('market-date-input');
    fireEvent.change(input, { target: { value: '2026-12-09' } });
    await waitFor(() => {
      expect(screen.getByText('439')).toBeInTheDocument();
    });
    // ★ 输入框显示 2026-12-09, 页头也必须是 2026-12-09 ——
    //   两边不一致会被读成「日期没生效」。
    expect((input as HTMLInputElement).value).toBe('2026-12-09');
    expect(screen.getByText('2026-12-09 周三')).toBeInTheDocument();
  });
});
