/**
 * 「显示在侧边栏」偏好 — 是否把自选分组展开成左侧菜单的子菜单。
 *
 * 存在后端的 user_preference 里（KV JSON），跟列配置一样：
 * 后端优先，失败回退 localStorage。
 *
 * 用 React Query 承载，这样弹窗和侧边栏共享同一份缓存 ——
 * 在弹窗里拨动开关，侧边栏立刻跟着变。
 */

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { api } from '../api/client';
import { QK } from './queryKeys';

const PREF_KEY = 'watchlist.groups_in_nav';
const LS_KEY = 'stock-pilot.groupsInNav';

function readLocal(): boolean {
  try {
    return localStorage.getItem(LS_KEY) === '1';
  } catch {
    return false;
  }
}

function writeLocal(next: boolean) {
  try {
    localStorage.setItem(LS_KEY, next ? '1' : '0');
  } catch {
    /* ignore */
  }
}

/** Load the preference — backend first, localStorage as fallback. */
export async function loadGroupsInNav(): Promise<boolean> {
  try {
    const resp = await api.get<{ key: string; value: unknown } | null>(
      `/settings/preferences/${encodeURIComponent(PREF_KEY)}`,
    );
    if (resp && typeof resp.value === 'boolean') {
      writeLocal(resp.value);
      return resp.value;
    }
  } catch {
    // 404 / 网络错误 → 回退 localStorage
  }
  return readLocal();
}

/** Persist the preference — localStorage first, backend fire-and-forget. */
export async function saveGroupsInNav(next: boolean): Promise<void> {
  writeLocal(next);
  try {
    await api.put(`/settings/preferences/${encodeURIComponent(PREF_KEY)}`, {
      value: next,
    });
  } catch (e) {
    console.warn('[groups-in-nav] save to server failed:', e);
  }
}

/** Read the preference. The localStorage value seeds the first paint. */
export function useGroupsInNavQuery() {
  return useQuery({
    queryKey: QK.watchlistGroupsInNav(),
    queryFn: loadGroupsInNav,
    // Seed from localStorage so the sidebar renders the right shape
    // before the backend answers. `initialDataUpdatedAt: 0` marks the
    // seed as stale so the backend (the source of truth) is still
    // consulted on mount.
    initialData: readLocal,
    initialDataUpdatedAt: 0,
    staleTime: 60_000,
  });
}

/** Flip the preference and persist it. */
export function useSetGroupsInNav() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (next: boolean) => saveGroupsInNav(next),
    onSuccess: (_, next) => {
      qc.setQueryData(QK.watchlistGroupsInNav(), next);
    },
  });
}
