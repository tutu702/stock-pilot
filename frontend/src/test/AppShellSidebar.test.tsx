/**
 * 侧边栏「自选」分组子菜单测试。
 *
 * 覆盖：开关关闭时不显示子菜单、开关打开时显示「全部」入口与分组、
 * 整行点击折叠/展开、涨跌幅渲染、当前分组高亮。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import AppShell from '../components/AppShell';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    groups: vi.fn(),
    groupStats: vi.fn(),
  },
}));

// The 「显示在侧边栏」 preference is read from the backend first and
// falls back to localStorage. The mock mirrors localStorage so a test
// can turn the switch off.
vi.mock('../api/client', () => ({
  api: {
    get: vi.fn(async () => ({
      key: 'watchlist.groups_in_nav',
      value: localStorage.getItem('stock-pilot.groupsInNav') === '1',
    })),
    put: vi.fn(),
  },
}));

vi.mock('../hooks/useMessagesUnread', () => ({
  useMessagesUnread: () => ({ data: { unread: 0 } }),
}));

const GROUPS = [
  {
    id: 'g1', user_id: 'u1', name: '科技', color: '#38bdf8',
    sort: 0, count: 3, created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  },
  {
    id: 'g2', user_id: 'u1', name: '医药', color: '#a78bfa',
    sort: 1, count: 2, created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  },
];

const STATS = {
  all: { count: 5, sampled: 5, pct: -0.0406 },
  ungrouped: { count: 0, sampled: 0, pct: null },
  g1: { count: 3, sampled: 3, pct: 0.0123 },
  g2: { count: 2, sampled: 2, pct: -0.021 },
};

function makeWrapper(path = '/') {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[path]}>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

beforeEach(async () => {
  // 这组用例测的是**展开的**侧边栏(子菜单只在展开时渲染)。窄窗口会自动
  // 收起(AppShell), jsdom 默认 1024 会踩到那条路径 —— 钉一个宽窗口。
  Object.defineProperty(window, 'innerWidth', {
    writable: true,
    configurable: true,
    value: 1440,
  });
  const { watchlistApi } = await import('../api/watchlist');
  vi.mocked(watchlistApi.groups).mockResolvedValue(GROUPS as never);
  vi.mocked(watchlistApi.groupStats).mockResolvedValue(STATS as never);
  localStorage.setItem('stock-pilot.groupsInNav', '1');
  // The group list is tucked away by default — most tests below want it
  // open, so they opt in explicitly.
  localStorage.setItem('stock-pilot.shell.watchlistGroupsOpen', '1');
});

afterEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
});

describe('AppShell 侧边栏自选分组', () => {
  it('renders the 全部 entry and every group', async () => {
    render(<AppShell />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
    });
    expect(screen.getByTestId('subnav-all')).toHaveTextContent('全部');
    expect(screen.getByTestId('subnav-group-g1')).toHaveTextContent('科技');
    expect(screen.getByTestId('subnav-group-g2')).toHaveTextContent('医药');
  });

  it('shows each group average change, red up / green down', async () => {
    render(<AppShell />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
    });
    // 全部 = -4.06%, 科技 = +1.23%, 医药 = -2.10%
    // The group stats arrive a tick after the sub-menu itself.
    await waitFor(() => {
      expect(screen.getByTestId('subnav-all')).toHaveTextContent('-4.06%');
    });
    expect(screen.getByTestId('subnav-group-g1')).toHaveTextContent('+1.23%');
    expect(screen.getByTestId('subnav-group-g2')).toHaveTextContent('-2.10%');
  });

  it('folds and unfolds the sub-menu when the 自选 row is clicked', async () => {
    render(<AppShell />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
    });

    const toggle = screen.getByTestId('nav-自选');
    expect(toggle).toHaveAttribute('aria-expanded', 'true');

    fireEvent.click(toggle);
    expect(screen.queryByTestId('watchlist-subnav')).not.toBeInTheDocument();
    expect(toggle).toHaveAttribute('aria-expanded', 'false');

    fireEvent.click(toggle);
    expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
  });

  it('highlights the group selected through the query string', async () => {
    render(<AppShell />, { wrapper: makeWrapper('/watchlist?group=g2') });
    await waitFor(() => {
      expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
    });
    // Only one entry is active at a time — the query string decides.
    expect(screen.getByTestId('subnav-group-g2')).toHaveAttribute('data-active', 'true');
    expect(screen.getByTestId('subnav-all')).toHaveAttribute('data-active', 'false');
    expect(screen.getByTestId('subnav-group-g1')).toHaveAttribute('data-active', 'false');
  });

  it('starts tucked away when the user has not chosen yet', async () => {
    localStorage.removeItem('stock-pilot.shell.watchlistGroupsOpen');
    render(<AppShell />, { wrapper: makeWrapper() });
    // The 自选 row becomes a disclosure toggle once the groups load.
    await waitFor(() => {
      expect(screen.getByTestId('nav-自选')).toHaveAttribute('aria-expanded');
    });
    // Collapsed by default — the sidebar keeps its compact shape.
    expect(screen.queryByTestId('watchlist-subnav')).not.toBeInTheDocument();
    const toggle = screen.getByTestId('nav-自选');
    expect(toggle).toHaveAttribute('aria-expanded', 'false');

    // Clicking the 自选 row opens the group list.
    fireEvent.click(toggle);
    expect(screen.getByTestId('watchlist-subnav')).toBeInTheDocument();
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
  });

  it('remembers an explicit collapse across reloads', async () => {
    localStorage.setItem('stock-pilot.shell.watchlistGroupsOpen', '0');
    render(<AppShell />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('nav-自选')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('watchlist-subnav')).not.toBeInTheDocument();
  });

  it('hides the sub-menu when the 显示在侧边栏 switch is off', async () => {
    localStorage.setItem('stock-pilot.groupsInNav', '0');
    render(<AppShell />, { wrapper: makeWrapper() });
    await waitFor(() => {
      expect(screen.getByTestId('nav-自选')).toBeInTheDocument();
    });
    // With the switch off the 自选 row stays a plain link — no disclosure.
    expect(screen.getByTestId('nav-自选')).not.toHaveAttribute('aria-expanded');
    expect(screen.queryByTestId('watchlist-subnav')).not.toBeInTheDocument();
  });
});
