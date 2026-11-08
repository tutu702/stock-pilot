/**
 * Shared watchlist write hooks.
 *
 * Design notes:
 *   - Every mutation's `onSuccess` immediately calls
 *     `setQueryData(QK.watchlist(), items)` + `setQueryData(QK.watchlistGroups(), groups)`,
 *     no need to wait for an invalidate refetch.
 *   - In parallel, `invalidateQueries(['watchlist', 'enriched'])` triggers
 *     an enriched refetch.
 *
 * This set of hooks is shared by Watchlist / WatchlistImportDialog / Stock
 * detail, etc.
 */

import { useMutation, useQueryClient } from '@tanstack/react-query';

import {
  watchlistApi,
  type AddWatchlistRequest,
  type BatchAddRequest,
  type CreateGroupRequest,
  type PatchGroupRequest,
  type PatchWatchlistRequest,
} from '../api/watchlist';
import { toast } from '../components/Toast';
import { QK } from './queryKeys';

/** Write the backend response back into list + groups caches; invalidate enriched. */
function syncCache(
  qc: ReturnType<typeof useQueryClient>,
  data: { items: import('../api/watchlist').WatchlistItem[]; groups: import('../api/watchlist').WatchlistGroup[] },
) {
  qc.setQueryData(QK.watchlist(), data.items);
  qc.setQueryData(QK.watchlistGroups(), data.groups);
  qc.invalidateQueries({ queryKey: ['watchlist', 'enriched'], exact: false });
  qc.invalidateQueries({ queryKey: ['watchlist', 'kline-batch'], exact: false });
}

export function useWatchlistBatchAdd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: BatchAddRequest) => watchlistApi.batchAdd(body),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useAddToGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ gid, symbol }: { gid: string; symbol: string }) =>
      watchlistApi.addMember(gid, symbol),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useRemoveFromGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ gid, symbol }: { gid: string; symbol: string }) =>
      watchlistApi.removeMember(gid, symbol),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useRemoveItem() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => watchlistApi.remove(id),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useMoveToTop() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (symbol: string) => watchlistApi.moveToTop(symbol),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function usePatchItem() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, body }: { id: string; body: PatchWatchlistRequest }) =>
      watchlistApi.patch(id, body),
    onSuccess: (data) => {
      // patch returns a single item; update the matching row in the list cache.
      qc.setQueryData(QK.watchlist(), (old: any) => {
        if (!Array.isArray(old)) return old;
        return old.map((it: any) => (it.id === data.id ? data : it));
      });
      qc.invalidateQueries({ queryKey: ['watchlist', 'enriched'], exact: false });
    },
  });
}

export function useCreateGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: CreateGroupRequest) => watchlistApi.createGroup(body),
    onSuccess: (group) => {
      qc.setQueryData(QK.watchlistGroups(), (old: any) => {
        if (!Array.isArray(old)) return [group];
        return [...old, group];
      });
    },
  });
}

export function usePatchGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ id, body }: { id: string; body: PatchGroupRequest }) =>
      watchlistApi.patchGroup(id, body),
    onSuccess: (group) => {
      qc.setQueryData(QK.watchlistGroups(), (old: any) => {
        if (!Array.isArray(old)) return old;
        return old.map((g: any) =>
          // The PATCH response carries `count: 0` (the backend does not
          // re-aggregate on update) — keep the cached member count.
          g.id === group.id ? { ...group, count: g.count } : g,
        );
      });
    },
  });
}

export function useDeleteGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => watchlistApi.deleteGroup(id),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useClearGroup() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (id: string) => watchlistApi.clearGroup(id),
    onSuccess: (data) => syncCache(qc, data),
  });
}

export function useReorderGroups() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (ordered_ids: string[]) =>
      watchlistApi.reorderGroups(ordered_ids),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: QK.watchlistGroups() });
    },
  });
}

export function useImportCodes() {
  return useMutation({
    mutationFn: (text: string) => watchlistApi.importCodes(text),
    // importCodes only returns ImportResult, not the full list — the
    // caller is responsible for invoking useWatchlistBatchAdd after the
    // user confirms the import in the dialog.
    onSuccess: () => {
      // No proactive syncCache here; sync happens once useBatchAdd fires.
    },
  });
}

export function useAdd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (body: AddWatchlistRequest) => watchlistApi.add(body),
    onSuccess: (item) => {
      qc.setQueryData(QK.watchlist(), (old: any) => {
        if (!Array.isArray(old)) return [item];
        // Dedupe (replace if already present)
        const filtered = old.filter((it: any) => it.code !== item.code);
        return [item, ...filtered];
      });
      qc.invalidateQueries({ queryKey: ['watchlist', 'enriched'], exact: false });
    },
    onError: (err: unknown) => {
      // The backend rejects a duplicate add with 409 — surface it as a
      // toast rather than an unhandled rejection.
      const e = err as { code?: string; message?: string };
      if (e?.code === 'conflict.already_in_watchlist') {
        toast.info(e.message ?? '该股票已在自选中', '无需重复添加');
        return;
      }
      toast.error(e?.message ?? '添加失败');
    },
  });
}
