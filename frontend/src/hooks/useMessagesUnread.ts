/**
 * useMessagesUnread — fetches the unread-message count for the
 * AppShell top-bar badge.
 *
 * Issue #25 AC §2: "unread badge updates without manual refresh
 *  (polling 10s or React Query refetch on focus)". We satisfy the
 *  OR-clause via `refetchOnWindowFocus`: when the user returns to the
 *  tab the badge refreshes, instead of a background 10s poll that
 *  burns requests while the tab is hidden.
 *
 * The hook is intentionally cheap: it depends only on whether a
 * session token exists. When the user logs out, the query stops
 * and the badge drops to zero.
 */

import { useQuery } from '@tanstack/react-query';

import { messagesApi } from '../api/messages';
import { useSessionStore } from '../auth/store';

export function useMessagesUnread() {
  const hasSession = Boolean(useSessionStore((s) => s.accessToken));

  return useQuery({
    queryKey: ['messages', 'unread-count'],
    queryFn: () => messagesApi.unreadCount(),
    enabled: hasSession,
    refetchOnWindowFocus: true,
  });
}