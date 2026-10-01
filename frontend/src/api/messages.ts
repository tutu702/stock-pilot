/**
 * Messages API — typed wrappers (Issue #25 frontend, SPEC §4.10).
 *
 *   GET    /messages?category=&page=&page_size=                → { items, page, page_size, total }
 *   PATCH  /messages/:id  { is_read: true }                   → Message
 *   POST   /messages/read-all   { category?: ... }             → { updated: number }
 *
 * Backend dependency (Issue #18) is not yet implemented. The page
 * renders a graceful notice on 404/501; the UI lights up with zero
 * FE change once Issue #18 ships.
 *
 * The AppShell reads `/messages/unread-count` on mount and refetches
 * it when the window regains focus so the top-bar badge stays current
 * without a manual refresh (AC §2 of Issue #25, second OR-clause).
 */

import { api } from './client';

export type MessageCategory = 'price_alert' | 'backtest_done' | 'system_error' | 'news_hit';

export interface Message {
  id: string;
  category: MessageCategory;
  title: string;
  body?: string;
  is_read: boolean;
  /** Optional deep-link target — e.g. a stock code or backtest id. */
  link?: string;
  created_at: string;
}

export interface MessageListResponse {
  items: Message[];
  page: number;
  page_size: number;
  total: number;
}

export interface UnreadCountResponse {
  unread: number;
}

export interface ReadAllRequest {
  category?: MessageCategory;
}

export const MESSAGE_CATEGORY_LABELS: Record<MessageCategory, string> = {
  price_alert: '价格预警',
  backtest_done: '回测完成',
  system_error: '系统通知',
  news_hit: '资讯命中',
};

export const MESSAGE_CATEGORY_ORDER: (MessageCategory | 'all')[] = [
  'all',
  'price_alert',
  'backtest_done',
  'system_error',
  'news_hit',
];

export const messagesApi = {
  list: (params?: { category?: MessageCategory; page?: number; page_size?: number }) =>
    api.get<MessageListResponse>('/messages', {
      query: {
        ...(params?.category ? { category: params.category } : {}),
        ...(params?.page != null ? { page: params.page } : {}),
        ...(params?.page_size != null ? { page_size: params.page_size } : {}),
      },
    }),

  markRead: (id: string, isRead: boolean = true) =>
    api.patch<Message>(`/messages/${encodeURIComponent(id)}`, { is_read: isRead }),

  readAll: (body?: ReadAllRequest) =>
    api.post<{ updated: number }>('/messages/read-all', body ?? {}),

  /** Lightweight poll for the top-bar badge (Issue #25 AC §2). */
  unreadCount: () =>
    api
      .get<UnreadCountResponse>('/messages/unread-count')
      .catch(() => ({ unread: 0 })),
};