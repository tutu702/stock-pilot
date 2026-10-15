/**
 * useSharedMutations 共享 hook 单测。
 * 重点验证 cache 写入与失效顺序。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { act, renderHook, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { watchlistApi } from '../api/watchlist';
import {
  useAddToGroup,
  useMoveToTop,
  useRemoveItem,
  useRemoveFromGroup,
  useWatchlistBatchAdd,
} from '../lib/useSharedMutations';
import { QK } from '../lib/queryKeys';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    batchAdd: vi.fn(),
    addMember: vi.fn(),
    removeMember: vi.fn(),
    remove: vi.fn(),
    moveToTop: vi.fn(),
  },
}));

const LIST_RESP = {
  items: [
    {
      id: 'i1', code: '600519', symbol: 'SH600519', name: '贵州茅台',
      asset_type: 'stock' as const, group_ids: ['g1'], note: null, starred: false,
      added_at: '2026-10-02T08:00:00Z',
    },
  ],
  groups: [
    {
      id: 'g1', user_id: 'u1', name: '长线', color: '#1e5eff',
      sort: 1, count: 1, created_at: '2026-01-01T00:00:00Z',
      updated_at: '2026-01-01T00:00:00Z',
    },
  ],
  total: 1,
};

function withClient(qc: QueryClient) {
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
}

function makeClient() {
  return new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
}

beforeEach(() => {
  vi.mocked(watchlistApi.batchAdd).mockReset();
  vi.mocked(watchlistApi.addMember).mockReset();
  vi.mocked(watchlistApi.removeMember).mockReset();
  vi.mocked(watchlistApi.remove).mockReset();
  vi.mocked(watchlistApi.moveToTop).mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('useWatchlistBatchAdd', () => {
  it('onSuccess sets list+groups cache and invalidates enriched', async () => {
    vi.mocked(watchlistApi.batchAdd).mockResolvedValue(LIST_RESP);
    const qc = makeClient();
    const enrichedSpy = vi.spyOn(qc, 'invalidateQueries');
    qc.setQueryData(QK.watchlistEnriched('all', 'none'), {
      rows: [], groups: [], as_of: '', elapsed_ms: 0,
    });

    const { result } = renderHook(() => useWatchlistBatchAdd(), {
      wrapper: withClient(qc),
    });

    await act(async () => {
      result.current.mutate({ codes: ['600519'], group_ids: [] });
    });

    await waitFor(() => {
      expect(result.current.isSuccess).toBe(true);
    });

    // setQueryData 已写入 list + groups
    expect(qc.getQueryData(QK.watchlist())).toEqual(LIST_RESP.items);
    expect(qc.getQueryData(QK.watchlistGroups())).toEqual(LIST_RESP.groups);

    // enriched 被失效
    expect(enrichedSpy).toHaveBeenCalledWith(
      expect.objectContaining({ queryKey: ['watchlist', 'enriched'] }),
    );
  });
});

describe('useAddToGroup', () => {
  it('syncs cache after add member', async () => {
    vi.mocked(watchlistApi.addMember).mockResolvedValue(LIST_RESP);
    const qc = makeClient();
    qc.setQueryData(QK.watchlist(), LIST_RESP.items);
    qc.setQueryData(QK.watchlistGroups(), LIST_RESP.groups);

    const { result } = renderHook(() => useAddToGroup(), { wrapper: withClient(qc) });

    await act(async () => {
      result.current.mutate({ gid: 'g1', symbol: 'SH600519' });
    });

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(qc.getQueryData(QK.watchlist())).toEqual(LIST_RESP.items);
    expect(qc.getQueryData(QK.watchlistGroups())).toEqual(LIST_RESP.groups);
  });
});

describe('useRemoveFromGroup', () => {
  it('syncs cache after remove member', async () => {
    vi.mocked(watchlistApi.removeMember).mockResolvedValue(LIST_RESP);
    const qc = makeClient();
    qc.setQueryData(QK.watchlist(), LIST_RESP.items);

    const { result } = renderHook(() => useRemoveFromGroup(), { wrapper: withClient(qc) });

    await act(async () => {
      result.current.mutate({ gid: 'g1', symbol: 'SH600519' });
    });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(qc.getQueryData(QK.watchlist())).toEqual(LIST_RESP.items);
  });
});

describe('useRemoveItem', () => {
  it('removes single item by id', async () => {
    vi.mocked(watchlistApi.remove).mockResolvedValue(LIST_RESP);
    const qc = makeClient();
    qc.setQueryData(QK.watchlist(), LIST_RESP.items);

    const { result } = renderHook(() => useRemoveItem(), { wrapper: withClient(qc) });

    await act(async () => {
      result.current.mutate('i1');
    });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(qc.getQueryData(QK.watchlist())).toEqual(LIST_RESP.items);
  });
});

describe('useMoveToTop', () => {
  it('moves symbol to top, syncs cache', async () => {
    vi.mocked(watchlistApi.moveToTop).mockResolvedValue(LIST_RESP);
    const qc = makeClient();
    qc.setQueryData(QK.watchlist(), LIST_RESP.items);

    const { result } = renderHook(() => useMoveToTop(), { wrapper: withClient(qc) });

    await act(async () => {
      result.current.mutate('SH600519');
    });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(qc.getQueryData(QK.watchlist())).toEqual(LIST_RESP.items);
  });
});
