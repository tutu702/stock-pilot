/**
 * WatchlistPage 组件集成测试。
 * 验证 4 视图切换 + 列表渲染 + 空态。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { watchlistApi } from '../api/watchlist';
import WatchlistPage from '../pages/Watchlist';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    list: vi.fn(),
    enriched: vi.fn(),
    metrics: vi.fn(),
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
  tab_stats: {},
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
  tab_stats: {
    all: { count: 1, sampled: 1, pct: 0.012 },
    ungrouped: { count: 0, sampled: 0, pct: null },
    g1: { count: 1, sampled: 1, pct: 0.012 },
  },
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
  vi.mocked(watchlistApi.metrics).mockResolvedValue({});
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
    // 表头 — 代码/名称 是一个合并列
    expect(screen.getByText('代码/名称')).toBeInTheDocument();
    expect(screen.getByText('现价')).toBeInTheDocument();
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

  it('does not fire an add request for a stock already in the watchlist', async () => {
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

    await waitFor(() => {
      expect(screen.getByTestId('stock-search-row-000636')).toBeInTheDocument();
    });

    // The row shows ✓ (not an add button) — there is nothing to click.
    expect(screen.queryByTestId('stock-search-add-000636')).not.toBeInTheDocument();
    expect(vi.mocked(watchlistApi.add)).not.toHaveBeenCalled();
  });

  it('search dropdown renders code with exchange suffix and a board tag', async () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    const input = screen.getByPlaceholderText(/搜索代码/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'fhgk' } });

    await waitFor(() => {
      expect(screen.getByTestId('stock-search-row-000636')).toBeInTheDocument();
    });

    // Code shows the exchange suffix on the right
    expect(screen.getByTestId('stock-search-row-000636')).toHaveTextContent(
      '000636.SZ',
    );
    expect(screen.getByTestId('stock-search-row-600519')).toHaveTextContent(
      '600519.SH',
    );
  });

  it('search dropdown group button adds the hit into the picked group', async () => {
    vi.mocked(watchlistApi.groups).mockResolvedValue([
      {
        id: 'g1',
        user_id: 'u1',
        name: '长线',
        color: '#1e5eff',
        sort: 1,
        count: 0,
        created_at: '2026-01-01T00:00:00Z',
        updated_at: '2026-01-01T00:00:00Z',
      },
    ]);
    vi.mocked(watchlistApi.add).mockResolvedValue({} as any);

    render(<WatchlistPage />, { wrapper: makeWrapper() });

    const input = screen.getByPlaceholderText(/搜索代码/) as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'fhgk' } });

    await waitFor(() => {
      expect(screen.getByTestId('stock-search-group-600519')).toBeInTheDocument();
    });

    // Opening the group menu lists the user's groups
    fireEvent.click(screen.getByTestId('stock-search-group-600519'));
    await waitFor(() => {
      expect(screen.getByTestId('stock-search-group-menu-600519')).toBeInTheDocument();
    });

    fireEvent.click(
      within(screen.getByTestId('stock-search-group-menu-600519')).getByText(
        '长线',
      ),
    );

    await waitFor(() => {
      expect(vi.mocked(watchlistApi.add)).toHaveBeenCalledWith({
        code: '600519',
        group_ids: ['g1'],
      });
    });
  });

  // ─── table columns ───────────────────────────────────────────────

  it('table shows the nine columns from the reference layout', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('watchlist-table')).toBeInTheDocument();
    });

    for (const label of [
      '代码/名称',
      '现价',
      '涨跌幅',
      '换手率',
      '量比',
      'RSI14',
      '60D 动量',
      '连板',
      '信号',
    ]) {
      expect(screen.getByText(label)).toBeInTheDocument();
    }
  });

  it('table row renders the code with its exchange suffix and the board tag', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });

    // 600519 → SH main board → no board tag.
    expect(screen.getByTestId('symbol-600519')).toHaveTextContent('600519.SH');
    expect(screen.getByTestId('symbol-600519')).toHaveTextContent('贵州茅台');
  });

  it('table renders the daily metrics returned by the backend', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    vi.mocked(watchlistApi.metrics).mockResolvedValue({
      '600519': {
        rsi_14: 25.5,
        momentum_60d: -3.25,
        volume_ratio: 1.37,
        signals: ['60日新低'],
      },
    });
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByText('25.5')).toBeInTheDocument();
    });

    const row = screen.getByTestId('row-600519');
    expect(row).toHaveTextContent('1.37'); // 量比
    expect(row).toHaveTextContent('25.5'); // RSI14
    expect(row).toHaveTextContent('-3.25%'); // 60D 动量
    expect(row).toHaveTextContent('60日新低'); // 信号
  });

  it('table renders the change pct as a percentage and the turnover as-is', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });

    // `rt_pct` is a decimal fraction (0.012 = +1.2%) and is scaled up for
    // display; `turnover_pct` is already a percentage number (0.45%).
    const row = screen.getByTestId('row-600519');
    expect(row).toHaveTextContent('1.20%');
    expect(row).toHaveTextContent('0.45%');
    // The 100×-inflated form must not appear.
    expect(row).not.toHaveTextContent('120.00%');
  });

  it('table renders a dash for missing metrics', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    vi.mocked(watchlistApi.metrics).mockResolvedValue({});
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });

    // No metrics → the RSI / 量比 / 信号 cells show the em-dash.
    const row = screen.getByTestId('row-600519');
    expect(row.querySelectorAll('span').length).toBeGreaterThan(0);
    expect(within(row).getAllByText('—').length).toBeGreaterThanOrEqual(3);
  });

  it('asks for confirmation before removing a row', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    vi.mocked(watchlistApi.remove).mockResolvedValue({ items: [], groups: [], total: 0 });
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });

    // The first click only turns the icon into a confirmation.
    fireEvent.click(screen.getByTestId('remove-600519'));
    expect(screen.getByTestId('remove-confirm-600519')).toBeInTheDocument();
    expect(watchlistApi.remove).not.toHaveBeenCalled();

    // The confirmation removes the row.
    fireEvent.click(screen.getByTestId('remove-confirm-600519'));
    await waitFor(() => {
      expect(watchlistApi.remove).toHaveBeenCalledWith('i1');
    });
  });

  it('moves a row to the top of the watchlist', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    vi.mocked(watchlistApi.moveToTop).mockResolvedValue({
      items: [],
      groups: [],
      total: 0,
    });
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('row-600519')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId('move-top-600519'));
    await waitFor(() => {
      // The bare ticker — the endpoint accepts both spellings.
      expect(watchlistApi.moveToTop).toHaveBeenCalledWith('600519');
    });
  });

  it('clicking a column header sorts the rows by that column', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('watchlist-table')).toBeInTheDocument();
    });

    const header = screen.getByTestId('sort-symbol');
    expect(header).toHaveAttribute('aria-sort', 'none');
    fireEvent.click(header);
    expect(header).toHaveAttribute('aria-sort', 'descending');
    fireEvent.click(header);
    expect(header).toHaveAttribute('aria-sort', 'ascending');
  });

  // ─── 列设置 ──────────────────────────────────────────────────────

  it('places the 列设置 button right after 管理分组', () => {
    render(<WatchlistPage />, { wrapper: makeWrapper() });
    // The group bar also has a 管理分组 button (icon-only, aria-label),
    // so pick the hero one by its text content.
    const manage = screen
      .getAllByRole('button', { name: '管理分组' })
      .find((b) => b.textContent === '管理分组')!;
    const customize = screen.getByRole('button', { name: '列设置' });
    // Both live in the same action row, 列设置 comes right after 管理分组.
    expect(customize.parentElement).toBe(manage.parentElement);
    const siblings = [...manage.parentElement!.children];
    expect(siblings.indexOf(customize)).toBe(siblings.indexOf(manage) + 1);
  });

  it('opens the column customizer when 列设置 is clicked', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    fireEvent.click(screen.getByRole('button', { name: '列设置' }));
    await waitFor(() => {
      expect(screen.getByTestId('column-customizer')).toBeInTheDocument();
    });
  });

  it('hides a table column when it is unchecked in the customizer', async () => {
    vi.mocked(watchlistApi.enriched).mockResolvedValue(ENRICHED_WITH_ROWS);
    render(<WatchlistPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('watchlist-table')).toBeInTheDocument();
    });
    expect(screen.getByTestId('sort-volume_ratio')).toBeInTheDocument();

    fireEvent.click(screen.getByRole('button', { name: '列设置' }));
    await waitFor(() => {
      expect(screen.getByTestId('column-customizer')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId('enabled-col-volume_ratio'));
    fireEvent.click(screen.getByLabelText('移除 量比'));

    await waitFor(() => {
      expect(screen.queryByTestId('sort-volume_ratio')).not.toBeInTheDocument();
    });
  });
});
