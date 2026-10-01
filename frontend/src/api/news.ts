/**
 * News API — typed wrappers (Issue #25 frontend, SPEC §4.10, PRD §5.8).
 *
 *   GET    /news?category=flash|almanac|report&page=&page_size=   → { items, page, page_size, total }
 *   GET    /news/:id                                              → NewsDetail
 *   POST   /news/subscriptions   { keyword, categories[] }        → Subscription
 *   GET    /news/subscriptions                                    → { items: Subscription[] }
 *   DELETE /news/subscriptions/:id                                → 204
 *
 * Backend dependency (Issue #17) is not yet implemented. The page
 * renders a graceful notice on 404/501; the UI lights up with zero
 * FE change once Issue #17 ships.
 *
 * The frontend is defensive: every list call tolerates an empty payload
 * (returns `{ items: [] }`) so a stubbed or stale backend still renders
 * the page chrome.
 */

import { api } from './client';

export type NewsCategory = 'flash' | 'almanac' | 'report';

export interface NewsItem {
  id: string;
  title: string;
  summary?: string;
  content?: string;
  category: NewsCategory;
  source?: string;
  published_at: string;
  linked_codes?: string[];
}

export interface NewsDetail extends NewsItem {
  /** ISO ts when the row was fetched. */
  fetched_at?: string;
}

export interface NewsListResponse {
  items: NewsItem[];
  page: number;
  page_size: number;
  total: number;
}

export interface NewsSubscription {
  id: string;
  keyword: string;
  categories: NewsCategory[];
  created_at: string;
}

export interface CreateSubscriptionRequest {
  keyword: string;
  categories: NewsCategory[];
}

export const NEWS_CATEGORY_LABELS: Record<NewsCategory, string> = {
  flash: '快讯',
  almanac: '公告',
  report: '研报',
};

export const NEWS_CATEGORY_ORDER: NewsCategory[] = ['flash', 'almanac', 'report'];

export const newsApi = {
  list: (params?: { category?: NewsCategory; page?: number; page_size?: number }) =>
    api.get<NewsListResponse>('/news', {
      query: {
        ...(params?.category ? { category: params.category } : {}),
        ...(params?.page != null ? { page: params.page } : {}),
        ...(params?.page_size != null ? { page_size: params.page_size } : {}),
      },
    }),

  detail: (id: string) => api.get<NewsDetail>(`/news/${encodeURIComponent(id)}`),

  subscriptions: () =>
    api.get<{ items: NewsSubscription[] }>('/news/subscriptions').catch(() => ({
      items: [] as NewsSubscription[],
    })),

  createSubscription: (body: CreateSubscriptionRequest) =>
    api.post<NewsSubscription>('/news/subscriptions', body),

  deleteSubscription: (id: string) =>
    api.delete<void>(`/news/subscriptions/${encodeURIComponent(id)}`),
};

/** Keyword length guard (AC: subscription modal enforces 1–20 chars). */
export function validateSubscriptionKeyword(keyword: string): string | null {
  const trimmed = keyword.trim();
  if (trimmed.length === 0) return '请输入订阅关键词';
  if (trimmed.length > 20) return '关键词长度需在 1-20 字符之间';
  return null;
}