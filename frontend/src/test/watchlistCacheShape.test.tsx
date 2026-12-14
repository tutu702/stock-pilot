/**
 * 「一个 key = 一个形状」—— 自选列表的缓存形状钉死。
 *
 * ★ 事故：策略页自己开了一个 `['watchlist','list']` 的查询，存的是**整份
 *   响应**（`{items, groups, total}`），而共享 hook `useWatchlist` 用**同一个
 *   key** 存**条目数组**。React Query 按 key 共享缓存 ⇒ 两边互相覆盖：
 *   策略页先打开就把对象写进去 ⇒ 自选页随后读到对象 ⇒
 *   `(watchlist.data ?? []).map` 报「map is not a function」（错误边界接住）；
 *   反过来则是策略页的「已在自选」标记**静默**变空。
 *
 * ★ 所以这里钉的是**形状**，不是某一页的取值 —— 形状错了就是错的。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { watchlistApi } from '../api/watchlist';
import { QK } from '../lib/queryKeys';
import { useWatchlist } from '../lib/useSharedQueries';
import StrategiesPage from '../pages/Strategies';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    list: vi.fn(),
    add: vi.fn(),
    remove: vi.fn(),
  },
}));

vi.mock('../api/strategies', () => ({
  strategyApi: {
    list: vi.fn(),
    cachedSummary: vi.fn(),
    detail: vi.fn(),
    run: vi.fn(),
    runAll: vi.fn(),
    reload: vi.fn(),
    cached: vi.fn(),
    fromFactor: vi.fn(),
    aiGenerate: vi.fn(),
    dryRun: vi.fn(),
    saveCode: vi.fn(),
  },
}));

const ITEM = {
  id: 'w1',
  code: '600519',
  symbol: 'SH600519',
  name: '贵州茅台',
  asset_type: 'stock' as const,
  group_ids: [],
  note: null,
  starred: false,
  added_at: '2026-01-01T00:00:00Z',
};

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(watchlistApi.list).mockResolvedValue({
    items: [ITEM],
    groups: [],
    total: 1,
  });
});

function client() {
  return new QueryClient({ defaultOptions: { queries: { retry: false } } });
}

describe('自选列表的缓存形状', () => {
  it('共享 hook 存的是条目数组', async () => {
    const queryClient = client();
    function Probe() {
      const watchlist = useWatchlist();
      return (
        <span data-testid='shape'>
          {Array.isArray(watchlist.data) ? 'array' : 'other'}
        </span>
      );
    }
    render(
      <QueryClientProvider client={queryClient}>
        <Probe />
      </QueryClientProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId('shape').textContent).toBe('array');
    });
  });

  it('策略页不许把这个 key 写成另一种形状', async () => {
    const queryClient = client();
    const { strategyApi } = await import('../api/strategies');
    vi.mocked(strategyApi.list).mockResolvedValue({ items: [], load_errors: [] } as never);
    vi.mocked(strategyApi.cachedSummary).mockResolvedValue({ results: {} } as never);

    render(
      <QueryClientProvider client={queryClient}>
        <MemoryRouter>
          <StrategiesPage />
        </MemoryRouter>
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(queryClient.getQueryData(QK.watchlist())).toBeDefined();
    });
    // ★ 形状只有一份：数组。策略页原来往这个 key 写**整份响应**（对象），
    //   于是自选页的 `(data ?? []).map` 当场炸掉。
    expect(Array.isArray(queryClient.getQueryData(QK.watchlist()))).toBe(true);
  });
});
