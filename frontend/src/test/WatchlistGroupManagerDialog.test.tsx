/**
 * 管理分组弹窗交互测试。
 *
 * 覆盖：颜色盘、新建、重命名（名称 + 颜色）、行内删除确认、上下移动、
 * 侧边栏开关、名称校验。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { ComponentProps, ReactNode } from 'react';

import { WatchlistGroupManagerDialog } from '../components/watchlist/WatchlistGroupManagerDialog';
import { GROUP_COLORS } from '../lib/watchlist-group-colors';
import type { WatchlistGroup } from '../api/watchlist';

const GROUPS: WatchlistGroup[] = [
  {
    id: 'g1', user_id: 'u1', name: '科技', color: '#38bdf8',
    sort: 0, count: 3, created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  },
  {
    id: 'g2', user_id: 'u1', name: '医药', color: '#a78bfa',
    sort: 1, count: 0, created_at: '2026-01-01T00:00:00Z',
    updated_at: '2026-01-01T00:00:00Z',
  },
];

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
}

function renderDialog(
  groups: WatchlistGroup[] = GROUPS,
  overrides: Partial<ComponentProps<typeof WatchlistGroupManagerDialog>> = {},
) {
  const onToggleGroupsInNav = vi.fn();
  const utils = render(
    <WatchlistGroupManagerDialog
      groups={groups}
      groupsInNav={false}
      onToggleGroupsInNav={onToggleGroupsInNav}
      onClose={vi.fn()}
      {...overrides}
    />,
    { wrapper: makeWrapper() },
  );
  return { ...utils, onToggleGroupsInNav };
}

// The mutations are mocked at the API boundary, so the dialog's own
// handlers are observed through the api module.
vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    createGroup: vi.fn().mockResolvedValue({}),
    patchGroup: vi.fn().mockResolvedValue({}),
    deleteGroup: vi.fn().mockResolvedValue({ items: [], groups: [], total: 0 }),
    reorderGroups: vi.fn().mockResolvedValue({ ok: true }),
  },
}));

describe('WatchlistGroupManagerDialog', () => {
  it('renders the title, subtitle and both groups', () => {
    renderDialog();
    expect(screen.getByText('管理自选分组')).toBeInTheDocument();
    expect(screen.getByText('删除分组不会删除其中的股票')).toBeInTheDocument();
    expect(screen.getByText('科技')).toBeInTheDocument();
    expect(screen.getByText('医药')).toBeInTheDocument();
  });

  it('shows each group member count', () => {
    renderDialog();
    expect(screen.getByText('3 只')).toBeInTheDocument();
    expect(screen.getByText('0 只')).toBeInTheDocument();
  });

  it('renders the twelve palette swatches', () => {
    renderDialog();
    for (const c of GROUP_COLORS) {
      expect(screen.getByTestId(`group-color-${c.id}`)).toBeInTheDocument();
    }
  });

  it('toggles the sidebar switch', () => {
    const { onToggleGroupsInNav } = renderDialog();
    const sw = screen.getByTestId('groups-in-nav-switch');
    expect(sw).toHaveAttribute('aria-checked', 'false');
    fireEvent.click(sw);
    expect(onToggleGroupsInNav).toHaveBeenCalledWith(true);
  });

  it('disables the create button until a name is typed', () => {
    renderDialog();
    const btn = screen.getByTestId('group-create');
    expect(btn).toBeDisabled();
    fireEvent.change(screen.getByTestId('group-new-name'), {
      target: { value: '消费' },
    });
    expect(btn).not.toBeDisabled();
  });

  it('moves a group up and persists the new order', async () => {
    const { watchlistApi } = await import('../api/watchlist');
    renderDialog();
    fireEvent.click(screen.getByTestId('group-up-g2'));
    await waitFor(() => {
      expect(watchlistApi.reorderGroups).toHaveBeenCalledWith(['g2', 'g1']);
    });
  });

  it('disables moving the first group up and the last group down', () => {
    renderDialog();
    expect(screen.getByTestId('group-up-g1')).toBeDisabled();
    expect(screen.getByTestId('group-down-g2')).toBeDisabled();
    expect(screen.getByTestId('group-down-g1')).not.toBeDisabled();
  });

  it('renames a group inline', async () => {
    const { watchlistApi } = await import('../api/watchlist');
    renderDialog();
    fireEvent.click(screen.getByTestId('group-edit-g1'));
    const input = screen.getByTestId('group-rename-input-g1');
    fireEvent.change(input, { target: { value: '硬科技' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => {
      expect(watchlistApi.patchGroup).toHaveBeenCalledWith('g1', {
        name: '硬科技',
        color: '#38bdf8',
      });
    });
  });

  it('picks a new colour while renaming', async () => {
    const { watchlistApi } = await import('../api/watchlist');
    renderDialog();
    fireEvent.click(screen.getByTestId('group-edit-g1'));
    fireEvent.click(screen.getByTestId('group-edit-color-g1-amber'));
    const input = screen.getByTestId('group-rename-input-g1');
    fireEvent.change(input, { target: { value: '硬科技' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    await waitFor(() => {
      expect(watchlistApi.patchGroup).toHaveBeenCalledWith('g1', {
        name: '硬科技',
        color: '#fbbf24',
      });
    });
  });

  it('confirms a delete inline instead of using a native dialog', async () => {
    const { watchlistApi } = await import('../api/watchlist');
    renderDialog();
    fireEvent.click(screen.getByTestId('group-delete-g1'));
    // The row turns into a prompt — no native confirm() involved.
    expect(screen.getByText(/删除「科技」/)).toBeInTheDocument();
    expect(screen.getByText(/3 只股票将回到未分组/)).toBeInTheDocument();
    expect(watchlistApi.deleteGroup).not.toHaveBeenCalled();

    fireEvent.click(screen.getByTestId('group-delete-confirm-g1'));
    await waitFor(() => {
      expect(watchlistApi.deleteGroup).toHaveBeenCalledWith('g1');
    });
  });

  it('cancels the inline delete confirmation', () => {
    renderDialog();
    fireEvent.click(screen.getByTestId('group-delete-g1'));
    fireEvent.click(screen.getByTestId('group-delete-cancel-g1'));
    expect(screen.queryByText(/删除「科技」/)).not.toBeInTheDocument();
    expect(screen.getByText('科技')).toBeInTheDocument();
  });

  it('shows a validation error for an empty group name', () => {
    renderDialog();
    fireEvent.change(screen.getByTestId('group-new-name'), {
      target: { value: '   ' },
    });
    // The button stays disabled for a blank name — the error shows when
    // the user submits a name that only contains spaces.
    fireEvent.keyDown(screen.getByTestId('group-new-name'), { key: 'Enter' });
    expect(screen.getByTestId('group-error')).toHaveTextContent('请输入分组名称');
  });

  it('shows the group actions in one row', () => {
    renderDialog();
    const item = screen.getByTestId('group-item-g1');
    expect(within(item).getByTestId('group-up-g1')).toBeInTheDocument();
    expect(within(item).getByTestId('group-down-g1')).toBeInTheDocument();
    expect(within(item).getByTestId('group-edit-g1')).toBeInTheDocument();
    expect(within(item).getByTestId('group-delete-g1')).toBeInTheDocument();
  });
});
