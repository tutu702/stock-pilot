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
      poolSelection: vi.fn(),
      savePoolSelection: vi.fn(),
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

/**
 * Open the strategy pool dialog.
 *
 * ★ The pool is a **dialog**, not a page tab (方案 §10.3): the header's
 *   "策略池 N" button opens it, and the card grid is always on the page.
 */
async function openPool() {
  fireEvent.click(await screen.findByTestId('strategies-pool'));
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
  // 从来没勾过 = 按整个池处理（与旧行为一致）。
  vi.mocked(strategyApi.poolSelection).mockResolvedValue(null);
  vi.mocked(strategyApi.savePoolSelection).mockResolvedValue({
    key: 'strategy.pool',
    value: [],
  });
  vi.mocked(strategyApi.runAll).mockResolvedValue({
    as_of: '2024-01-30',
    results: {},
    errors: [],
  });
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('策略池', () => {
  it('lists the strategies with their metadata', async () => {
    renderPage();
    await openPool();
    const row = await screen.findByTestId('pool-row-breakout_ma20');
    expect(row).toHaveTextContent('放量突破 20 日均线');
    expect(row).toHaveTextContent('创 20 日新高且放量');
    // ★ 行里**只有名称 + 描述**（来源 / 分类 / 标签 / id / 作者 / 时间都去掉了）。
    expect(row).not.toHaveTextContent('技术');
    expect(row).not.toHaveTextContent('系统');
    expect(row).not.toHaveTextContent('breakout_ma20');
  });

  it('drops the source and group filters', async () => {
    renderPage();
    await openPool();
    await screen.findByTestId('pool-row-breakout_ma20');
    expect(screen.queryByTestId('pool-source-all')).toBeNull();
    expect(screen.queryByTestId('pool-group-all')).toBeNull();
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
    await openPool();
    await screen.findByTestId('pool-row-breakout_ma20');

    fireEvent.change(screen.getByTestId('pool-search'), {
      target: { value: 'MACD' },
    });
    await waitFor(() => {
      expect(screen.queryByTestId('pool-row-breakout_ma20')).toBeNull();
    });
    expect(screen.getByTestId('pool-row-other')).toBeInTheDocument();
  });

  it('shows nothing but the name and the description in a row', async () => {
    renderPage();
    await openPool();
    const row = await screen.findByTestId('pool-row-breakout_ma20');
    // ★ 行里**只有名称 + 描述** —— 悬停也不再冒出「选股 / 收藏 / 复制 /
    //   删除」：悬停才出现的东西等于藏起来，用户既不知道有、也点不准。
    expect(row.querySelector('[data-testid^="pool-run-"]')).toBeNull();
    expect(row.querySelector('[data-testid^="pool-star-"]')).toBeNull();
    expect(row.querySelector('[data-testid^="pool-duplicate-"]')).toBeNull();
    expect(row.querySelector('[data-testid^="pool-delete-"]')).toBeNull();
    expect(row).not.toHaveTextContent('选股');
    expect(row).not.toHaveTextContent('复制');
    // 名称本身是「打开详情」的入口（收藏 / 复制 / 删除 都在详情页）。
    expect(row.querySelector('[data-testid="pool-open-breakout_ma20"]')).not.toBeNull();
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
    fireEvent.click(await screen.findByTestId('strategy-select-breakout_ma20'));

    await waitFor(() => {
      expect(strategyApi.run).toHaveBeenCalledWith({ strategy_id: 'breakout_ma20' });
    });
    expect(await screen.findByTestId('strategy-row-600001')).toBeInTheDocument();
  });
});

/**
 * ★ 勾选 = 扫描范围（方案 §10.3）—— 策略池里勾了什么，**策略列表页
 *   就只显示什么**，点「完成」后后台按这个范围算命中的个股。
 */
describe('策略池与策略列表页同步', () => {
  const OTHER = { ...STRATEGY, id: 'macd_cross', name: 'MACD 金叉' };

  beforeEach(() => {
    vi.mocked(strategyApi.list).mockResolvedValue({
      items: [STRATEGY, OTHER],
      load_errors: [],
    });
  });

  it('shows only the strategies the pool picked', async () => {
    vi.mocked(strategyApi.poolSelection).mockResolvedValue(['breakout_ma20']);
    renderPage();

    expect(await screen.findByTestId('strategy-card-breakout_ma20')).toBeInTheDocument();
    // ★ 没勾的策略**不在列表页** —— 列表页显示的就是扫描范围。
    expect(screen.queryByTestId('strategy-card-macd_cross')).toBeNull();
    expect(screen.getByTestId('strategies-scope')).toHaveTextContent('已选 1 项');
  });

  it('computes exactly the picked strategies when the pool is confirmed', async () => {
    vi.mocked(strategyApi.poolSelection).mockResolvedValue(['breakout_ma20', 'macd_cross']);
    renderPage();
    await screen.findByTestId('strategy-card-breakout_ma20');

    await openPool();
    fireEvent.click(await screen.findByTestId('pool-check-macd_cross'));
    fireEvent.click(screen.getByTestId('pool-confirm'));

    await waitFor(() => {
      expect(strategyApi.runAll).toHaveBeenCalledWith({
        timeframe: '1d',
        strategy_ids: ['breakout_ma20'],
      });
    });
    // 勾选要**存到服务端** —— 刷新/换设备后列表页还是这个范围。
    expect(strategyApi.savePoolSelection).toHaveBeenCalledWith(['breakout_ma20']);
  });

  it('says why a strategy failed to compute', async () => {
    vi.mocked(strategyApi.poolSelection).mockResolvedValue(['breakout_ma20']);
    vi.mocked(strategyApi.runAll).mockResolvedValue({
      as_of: '2024-01-30',
      results: { breakout_ma20: { total: 12, elapsed_ms: 30 } },
      errors: [{ strategy_id: 'macd_cross', error: '策略运行时不可用：No module named polars' }],
    });
    renderPage();
    await screen.findByTestId('strategy-card-breakout_ma20');

    await openPool();
    fireEvent.click(screen.getByTestId('pool-confirm'));

    const notice = await screen.findByTestId('strategies-notice');
    // ★ 「待计算」而没有原因 = 用户只能猜 —— 失败必须说人话。
    expect(notice).toHaveTextContent('失败');
    expect(notice).toHaveTextContent('No module named polars');
  });

  it('shows the hits the backend computed for the picked strategies', async () => {
    vi.mocked(strategyApi.poolSelection).mockResolvedValue(['breakout_ma20']);
    vi.mocked(strategyApi.runAll).mockResolvedValue({
      as_of: '2024-01-30',
      results: { breakout_ma20: { total: 1, elapsed_ms: 30 } },
      errors: [],
    });
    vi.mocked(strategyApi.cached).mockResolvedValue({
      as_of: '2024-01-30',
      results: {
        breakout_ma20: {
          total: 1,
          elapsed_ms: 30,
          trade_date: '2024-01-30',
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
        },
      },
      updated_at: null,
    });
    renderPage();
    await screen.findByTestId('strategy-card-breakout_ma20');

    await openPool();
    fireEvent.click(screen.getByTestId('pool-confirm'));

    // ★ 后台算出来的命中个股要落在表里（不是只有一句「已计算」）。
    expect(await screen.findByTestId('strategy-row-600001')).toBeInTheDocument();
    // 合并视图按**那一天 + 那个范围**取。
    expect(strategyApi.cached).toHaveBeenCalledWith({
      date: '2024-01-30',
      strategy_ids: ['breakout_ma20'],
    });
  });
});
