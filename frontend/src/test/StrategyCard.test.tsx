/**
 * Strategy pool + strategy card tests.
 *
 * The pool lists the strategies with their metadata; the card shows the
 * match count of a strategy, or a 「待计算」 hint when it has not run yet.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { strategyApi } from '../api/strategies';
import { watchlistApi } from '../api/watchlist';
import StrategiesPage from '../pages/Strategies';

vi.mock('../api/strategies', async () => {
  const actual = await vi.importActual<typeof import('../api/strategies')>(
    '../api/strategies',
  );
  return {
    ...actual,
    strategyApi: {
      list: vi.fn(),
      detail: vi.fn(),
      create: vi.fn(),
      update: vi.fn(),
      remove: vi.fn(),
      star: vi.fn(),
      unstar: vi.fn(),
      duplicate: vi.fn(),
      run: vi.fn(),
      runAll: vi.fn(),
      cached: vi.fn(),
      cachedSummary: vi.fn(),
      cachedResult: vi.fn(),
      saveConfig: vi.fn(),
      patchConfig: vi.fn(),
      resetConfig: vi.fn(),
      reload: vi.fn(),
      syncData: vi.fn(),
    },
  };
});

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    list: vi.fn(),
    add: vi.fn(),
  },
}));

const STRATEGY = {
  id: 'breakout_ma20',
  name: '放量突破 20 日均线',
  description: '创 20 日新高且放量',
  category: 'technical' as const,
  category_label: '技术',
  tags: ['突破', '量价'],
  author: '系统',
  source: 'builtin',
  is_public: true,
  can_edit: false,
  star_count: 2,
  starred: false,
  last_run_at: null,
  updated_at: '2026-11-10T00:00:00Z',
  asset_types: ['stock'],
  timeframes: ['1d'],
  research_only: false,
  params: [],
  scoring: { rsi14: 1 },
  scoring_directions: { rsi14: 'low' as const },
};

function renderPage() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
  return render(
    <MemoryRouter>
      <StrategiesPage />
    </MemoryRouter>,
    { wrapper },
  );
}

/** Open the 选股 tab — the card grid lives there. */
async function openScreenTab() {
  fireEvent.click(await screen.findByTestId('strategies-tab-screen'));
}

beforeEach(() => {
  vi.mocked(strategyApi.list).mockResolvedValue({
    items: [STRATEGY],
    load_errors: [],
  });
  vi.mocked(strategyApi.cachedSummary).mockResolvedValue({
    as_of: '2024-01-30',
    results: {},
    updated_at: null,
  });
  vi.mocked(strategyApi.cached).mockResolvedValue({
    as_of: '2024-01-30',
    results: {},
    updated_at: null,
  });
  vi.mocked(watchlistApi.list).mockResolvedValue({
    items: [],
    groups: [],
    total: 0,
  });
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('策略池', () => {
  it('lists the strategies with their metadata', async () => {
    renderPage();
    const row = await screen.findByTestId('strategy-pool-row-breakout_ma20');
    expect(row).toHaveTextContent('放量突破 20 日均线');
    expect(row).toHaveTextContent('技术');
    expect(row).toHaveTextContent('系统');
    expect(row).toHaveTextContent('突破');
  });

  it('filters the pool by the search box', async () => {
    vi.mocked(strategyApi.list).mockResolvedValue({
      items: [
        STRATEGY,
        { ...STRATEGY, id: 'other', name: 'MACD 金叉', tags: ['趋势'] },
      ],
      load_errors: [],
    });
    renderPage();
    await screen.findByTestId('strategy-pool-row-breakout_ma20');

    fireEvent.change(screen.getByTestId('strategies-search'), {
      target: { value: 'MACD' },
    });
    await waitFor(() => {
      expect(screen.queryByTestId('strategy-pool-row-breakout_ma20')).toBeNull();
    });
    expect(screen.getByTestId('strategy-pool-row-other')).toBeInTheDocument();
  });

  it('stars a strategy', async () => {
    vi.mocked(strategyApi.star).mockResolvedValue({
      strategy_id: STRATEGY.id,
      starred: true,
      star_count: 3,
    });
    renderPage();
    fireEvent.click(await screen.findByTestId('strategy-star-breakout_ma20'));
    await waitFor(() => {
      expect(strategyApi.star).toHaveBeenCalledWith('breakout_ma20');
    });
  });

  it('reports the files that failed to load', async () => {
    vi.mocked(strategyApi.list).mockResolvedValue({
      items: [STRATEGY],
      load_errors: [{ file: 'custom/broken.json', error: 'JSON 解析失败' }],
    });
    renderPage();
    const warning = await screen.findByTestId('strategies-load-errors');
    expect(warning).toHaveTextContent('custom/broken.json');
  });
});

describe('StrategyCard', () => {
  it('shows 「待计算」 when the strategy has never run', async () => {
    renderPage();
    await openScreenTab();
    expect(
      await screen.findByTestId('strategy-awaiting-breakout_ma20'),
    ).toBeInTheDocument();
    expect(screen.queryByTestId('strategy-total-breakout_ma20')).toBeNull();
  });

  it('shows the match count once the strategy has run', async () => {
    vi.mocked(strategyApi.cachedSummary).mockResolvedValue({
      as_of: '2024-01-30',
      results: { breakout_ma20: { total: 12, elapsed_ms: 30 } },
      updated_at: null,
    });
    renderPage();
    await openScreenTab();
    const total = await screen.findByTestId('strategy-total-breakout_ma20');
    expect(total).toHaveTextContent('12 只');
    expect(screen.queryByTestId('strategy-awaiting-breakout_ma20')).toBeNull();
  });

  it('runs the strategy when the card is clicked', async () => {
    vi.mocked(strategyApi.run).mockResolvedValue({
      strategy_id: 'breakout_ma20',
      as_of: '2024-01-30',
      rows: [
        {
          code: '600001',
          name: '测试一号',
          price: 30,
          change_pct: 3.2,
          amount: 1e8,
          turnover_pct: 2.1,
          market_cap: 3e9,
          score: 88.5,
          reasons: [],
        },
      ],
      total: 1,
      weights: { rsi14: 1 },
      elapsed_ms: 12,
    });

    renderPage();
    await openScreenTab();
    fireEvent.click(await screen.findByTestId('strategy-select-breakout_ma20'));

    await waitFor(() => {
      expect(strategyApi.run).toHaveBeenCalledWith({ strategy_id: 'breakout_ma20' });
    });
    expect(await screen.findByTestId('strategy-row-600001')).toBeInTheDocument();
  });
});
