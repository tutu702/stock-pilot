/**
 * AI conversations API — typed wrappers (Issue #22 frontend, SPEC §4.9).
 *
 *   GET    /ai/conversations?scene=&page=            → { items: Conversation[] }
 *   POST   /ai/conversations { scene, title?, stock_context? } → Conversation
 *   GET    /ai/conversations/:id/messages?before_ts= → { conversation, messages }
 *   PATCH  /ai/conversations/:id                     → Conversation
 *   DELETE /ai/conversations/:id                     → 204
 *   POST   /ai/conversations/:id/stream/stop         → 204
 *
 * The SSE streaming endpoint (`POST /ai/conversations/:id/stream`) is NOT
 * wrapped here — it returns `text/event-stream` and is consumed by
 * `hooks/useAIStream.ts` via `consumeSSE` in `api/sse.ts`.
 *
 * Backend dependency (Issue #12) is not yet implemented; the page renders
 * a graceful warning when 404 bubbles up. The contract here is locked to
 * SPEC §4.9 so the FE wires up the moment the backend lands.
 */

import { api } from './client';

/** Per SPEC §4.9 — the 5 supported AI scenes. */
export type Scene = 'market' | 'stock' | 'industry' | 'strategy' | 'free';

export const SCENE_LABELS: Record<Scene, string> = {
  market: '大盘复盘',
  stock: '个股分析',
  industry: '行业研究',
  strategy: '策略生成',
  free: '自由提问',
};

export interface Conversation {
  id: string;
  title: string;
  scene: Scene;
  stock_context: string[];
  starred: boolean;
  created_at: string;
  updated_at: string;
}

export type MessageRole = 'user' | 'assistant' | 'tool' | 'system';
export type MessageStatus = 'pending' | 'streaming' | 'done' | 'error';

export interface Message {
  id: string;
  role: MessageRole;
  content: string;
  status: MessageStatus;
  references?: unknown[];
  created_at: string;
}

/** The message list of one conversation.
 *
 * The backend pages backwards with a `before_ts` cursor and returns the
 * rows newest-first — a caller that renders them in reading order has
 * to reverse the list. */
export interface ConversationMessages {
  items: Message[];
}

export interface StreamAttachment {
  type: 'stock';
  code: string;
}

export const conversationApi = {
  list: (params?: { scene?: Scene; page?: number }) =>
    api.get<{ items: Conversation[] }>('/ai/conversations', { query: params }),

  create: (body: {
    scene: Scene;
    title?: string;
    stock_context?: string[];
  }) => api.post<Conversation>('/ai/conversations', body),

  /** `before_ts` paginates older messages (cursor, not offset). */
  messages: (id: string, before_ts?: string) =>
    api.get<ConversationMessages>(
      `/ai/conversations/${encodeURIComponent(id)}/messages`,
      { query: before_ts ? { before_ts } : undefined },
    ),

  patch: (
    id: string,
    body: Partial<Pick<Conversation, 'title' | 'starred' | 'stock_context'>>,
  ) => api.patch<Conversation>(`/ai/conversations/${encodeURIComponent(id)}`, body),

  remove: (id: string) =>
    api.delete<void>(`/ai/conversations/${encodeURIComponent(id)}`),

  /** Cancel an in-flight stream. The backend marks the assistant message
   *  as `error` and keeps the partial content (SPEC §4.9 / Issue #12). */
  stop: (id: string) =>
    api.post<void>(`/ai/conversations/${encodeURIComponent(id)}/stream/stop`),
};