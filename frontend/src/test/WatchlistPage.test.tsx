/**
 * WatchlistPage 组件集成测试。
 * 验证 4 视图切换 + 列表渲染 + 空态。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { watchlistApi } from '../api/watchlist';
import WatchlistPage from '../pages/Watchlist';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    list: vi.fn(),
    enriched: vi.fn(),
    groups: vi.fn(),
    add: vi.fn(),
    batchAdd: vi.fn(),
    patch: vi.fn(),
    remove: vi.fn(),
    clearAll: vi.fn(),
    moveToTop: vi.fn(),
    createGroup: vi.fn(),
    patchGroup: vi.fn(),
    deleteGroup: vi.fn(),
    clearGroup: vi.fn(),
    reorderGroups: vi.fn(),
    addMember: vi.fn(),
    removeMember: vi.fn(),
    ocrStatus: vi.fn(),
    importCodes: vi.fn(),
    importCsv: vi.fn(),
    importImage: vi.fn(),
  },
}));

vi.mock('../components/HeaderBar', () => ({
  default: ({ title }: { title: string }) => <header data-testid="header">{title}</header>,
}));

// StockSearchBox hits `instrumentsApi.search` via @tanstack/react-query.
// Stub the API so we can simulate "search hit already in watchlist".
vi.mock('../api/instruments', () => ({
  instrumentsApi: {
    search: vi.fn().mockResolvedValue({
      results: [
        { symbol: 'SZ000636', name: '风华高科', code: '000636', asset_type: 'stock' },
        { symbol: 'SH600519', name: '贵州茅台', code: '600519', asset_type: 'stock' },
      ],
    }),
  },
}));

const ENRICHED_EMPTY = {
  rows: [],
  groups: [],
  as_of: '2026-10-02',
  elapsed_ms: 0,
};

const ENRICHED_WITH_ROWS = {
  rows: [
    {
      id: 'i1',
      code: '600519',
      symbol: 'SH600519',
      name: '贵州茅台',
      asset_type: 'stock' as const,
      group_ids: ['g1'],
      note: null,
      starred: false,
      added_at: '2026-09-30T08:00:00Z',
      rt_price: 1680.5,
      rt_pct: 0.012,
      close: 1660,
      change: 20.5,
      change_pct: 0.012,
      turnover_pct: 0.45,
      volume_ratio: null,
      change_speed: null,
      consecutive_limit_ups: 0,
      limit_up_price: 1826,
      pct_since_added: null,
      as_of: '2026-10-02',
    },
  ],
  groups: [
    {
      id: 'g1',
      user_id: 'u1',
      name: '长线',
      color: '#1e5eff',
      sort: 1,
      count: 1,
      created_at: '2026-01-01T00:00:00Z',
      updated_at: '2026-01-01T00:00:00Z',
    },
  ],
  as_of: '2026-10-02',
  elapsed_ms: 5,
};

function makeWrapper(initialPath = '/watchlist') {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[initialPath]}>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

beforeEach(() => {
  vi.mocked(watchlistApi.list).mockResolvedValue({ items: [], groups: [], total: 0 });
  vi.mocked(watchlistApi.groups).mockResolvedValue([]);
  vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_EMPTY);
});

afterEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
});

describe('WatchlistPage', () => {
  it('renders empty state when no items', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText(/暂无自选股/)).toBeInTheDocument();
    });
  });

  it('renders header title 自选股', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    expect(screen.getByTestId('header')).toHaveTextContent('自选股');
  });

  it('renders table rows when enriched has rows', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });
    // 表头
    expect(screen.getByText('代码')).toBeInTheDocument();
    expect(screen.getByText('名称')).toBeInTheDocument();
    expect(screen.getByText('涨跌幅')).toBeInTheDocument();
  });

  it('shows total count in hero', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByText(/共 1 只/)).toBeInTheDocument();
    });
  });

  it('renders hero stock search box for adding new watchlist items', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    expect(screen.getByTestId('hero-stock-search')).toBeInTheDocument();
    const input = screen.getByPlaceholderText(/搜索代码/);
    expect(input).toBeInTheDocument();
  });

  it('group-filter selects "all" by default', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper('/watchlist?group=all') });
    expect(screen.getByText('全部')).toHaveAttribute('aria-selected', 'true');
  });

  it('group-filter syncs from URL ?group=ungrouped', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper('/watchlist?group=ungrouped') });
    expect(screen.getByText('未分组')).toHaveAttribute('aria-selected', 'true');
  });

  it('view mode toggle renders 4 buttons', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    const viewButtons = screen.getAllByRole('button', { name: /^(▦|▤|☰|▮)$/ });
    expect(viewButtons).toHaveLength(4);
  });

  it('switches to card view on second view-button click', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    const viewButtons = screen.getAllByRole('button', { name: /^(▦|▤|☰|▮)$/ });
    viewButtons[1].click(); // 卡片
    await waitFor(() => {
      expect(viewButtons[1]).toHaveAttribute('aria-pressed', 'true');
    });
    expect(viewButtons[0]).toHaveAttribute('aria-pressed', 'false');
  });

  it('persists table view to localStorage', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    // 默认 table 模式
    await waitFor(() => {
      expect(localStorage.getItem('watchlistViewMode')).toBe('table');
    });
  });

  it('search dropdown shows ✓ for codes already in the watchlist and + otherwise', async () => {
    // Pre-populate watchlist with one of the two mocked search hits.
    vi.mocked(watchlistApi.list).mockResolvedValue({
      items: [
        {
          id: 'i1',
          code: '000636',
          symbol: 'SZ000636',
          name: '风华高科',
          asset_type: 'stock',
          group_ids: [],
          note: null,
          starred: false,
          added_at: '2026-01-01T00:00:00Z',
        } as any,
      ],
      groups: [],
      total: 1,
    });

    render(<WatchlistPage />, { wrapper: makeWrapper() });

    const input = screen.getByPlaceholderText(/搜索代码/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'fhgk' } });

    // Wait for search results to render (mocked instruments.search resolves)
    await waitFor(() => {
      expect(screen.getByTestId('stock-search-row-000636')).toBeInTheDocument();
    });

    // 000636 is in the watchlist → ✓ indicator (no click handler)
    expect(screen.getByTestId('stock-search-added-000636')).toBeInTheDocument();
    // 600519 is NOT in the watchlist → + add button
    expect(screen.getByTestId('stock-search-add-600519')).toBeInTheDocument();
    // The ✓ must not have an interactive role (it is informational, not a button)
    expect(screen.getByTestId('stock-search-added-000636').tagName.toLowerCase()).toBe('span');
  });
});
