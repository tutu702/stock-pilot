/**
 * useMessagesUnread — polls the unread-message count every 10s and
 * exposes it for the AppShell top-bar badge.
 *
 * Issue #25 AC §2: "unread badge updates without manual refresh
 *  (polling 10s or React Query refetch on focus)".
 *
 * The hook is intentionally cheap: it depends only on whether a
 * session token exists. When the user logs out, the interval clears
 * and the badge drops to zero.
 */

import { useQuery } from '@tanstack/react-query';

import { messagesApi } from '../api/messages';
import { useSessionStore } from '../auth/store';

const POLL_INTERVAL_MS = 10_000;

export function useMessagesUnread() {
  const hasSession = Boolean(useSessionStore((s) => s.accessToken));

  return useQuery({
    queryKey: ['messages', 'unread-count'],
    queryFn: () => messagesApi.unreadCount(),
    enabled: hasSession,
    refetchInterval: POLL_INTERVAL_MS,
    refetchOnWindowFocus: true,
    staleTime: POLL_INTERVAL_MS / 2,
  });
}