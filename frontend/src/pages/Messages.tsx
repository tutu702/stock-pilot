/**
 * Messages (P12) — Issue #25 (SPEC §4.10, Pen P12).
 *
 * Sections:
 *   1. Toolbar — category filter pills, select-all, "全部已读"
 *   2. List — checkbox + category + title + body excerpt + time
 *   3. Empty / pending state on 404/501 (backend Issue #18)
 *
 * Acceptance references (Issue #25 AC):
 *   AC §2 — unread badge updates without manual refresh
 *           (handled at the AppShell level via useMessagesUnread)
 *
 * Mark-read + read-all use the backend's PATCH /messages/:id and
 * POST /messages/read-all endpoints. The category filter is server-side
 * (matches the `?category=` query param).
 */

import { useEffect, useMemo, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  MESSAGE_CATEGORY_LABELS,
  MESSAGE_CATEGORY_ORDER,
  Message,
  MessageCategory,
  messagesApi,
} from '../api/messages';
import styles from './Messages.module.css';

const PAGE_SIZE = 30;

type FilterValue = MessageCategory | 'all';
const ALL: FilterValue = 'all';

export default function MessagesPage() {
  const [filter, setFilter] = useState<FilterValue>(ALL);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const queryClient = useQueryClient();

  // Reset selection when the user switches filters.
  useEffect(() => {
    setSelected(new Set());
  }, [filter]);

  const list = useQuery({
    queryKey: ['messages', 'list', filter],
    queryFn: () =>
      messagesApi.list({
        category: filter === ALL ? undefined : (filter as MessageCategory),
        page: 1,
        page_size: PAGE_SIZE,
      }),
    retry: false,
  });

  const items = useMemo<Message[]>(() => list.data?.items ?? [], [list.data]);
  const backendMissing = useMemo(() => {
    const err = list.error as ApiError | null;
    return Boolean(err && (err.status === 404 || err.status === 501));
  }, [list.error]);

  // ── Mutations ──────────────────────────────────────────────────
  const markRead = useMutation({
    mutationFn: (id: string) => messagesApi.markRead(id, true),
    onSuccess: (msg) => {
      queryClient.invalidateQueries({ queryKey: ['messages'] });
      // Patch the cache in place to avoid a flicker
      queryClient.setQueryData<{ items: Message[] }>(
        ['messages', 'list', filter],
        (prev) =>
          prev
            ? { ...prev, items: prev.items.map((m) => (m.id === msg.id ? msg : m)) }
            : prev,
      );
    },
  });

  const readAll = useMutation({
    mutationFn: () =>
      messagesApi.readAll(
        filter === ALL ? undefined : { category: filter as MessageCategory },
      ),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['messages'] });
      queryClient.invalidateQueries({ queryKey: ['messages', 'unread-count'] });
      setSelected(new Set());
    },
  });

  // ── Selection helpers ──────────────────────────────────────────
  const selectable = items.filter((m) => !m.is_read);
  const allSelected =
    selectable.length > 0 && selectable.every((m) => selected.has(m.id));

  const toggleOne = (id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleAll = () => {
    setSelected((prev) => {
      if (allSelected) return new Set();
      const next = new Set(prev);
      for (const m of selectable) next.add(m.id);
      return next;
    });
  };

  const onBatchMarkRead = () => {
    if (selected.size === 0) return;
    // Backend lacks a batch endpoint (SPEC §4.10). Fan out the PATCHes.
    Promise.all(Array.from(selected).map((id) => markRead.mutateAsync(id))).finally(() =>
      setSelected(new Set()),
    );
  };

  // Mark single message read on click — row click toggles read state,
  // checkbox toggles selection.
  const onRowClick = (m: Message) => {
    if (!m.is_read) markRead.mutate(m.id);
  };

  return (
    <div className={styles.page} data-testid="messages-page">
      <header className={styles.header}>
        <div>
          <h1 className={styles.title}>消息中心</h1>
          <p className={styles.subtitle}>
            价格预警 · 回测完成 · 系统通知 · 资讯命中
          </p>
        </div>
        <div className={styles.headerActions}>
          <button
            type="button"
            onClick={() => readAll.mutate()}
            disabled={readAll.isPending || items.every((m) => m.is_read)}
            className={styles.readAllBtn}
            data-testid="messages-read-all"
          >
            全部已读
          </button>
        </div>
      </header>

      <nav className={styles.filters} aria-label="消息分类">
        {MESSAGE_CATEGORY_ORDER.map((c) => (
          <button
            key={c}
            type="button"
            className={`${styles.filter} ${filter === c ? styles.filterActive : ''}`}
            onClick={() => setFilter(c)}
            data-testid={`messages-filter-${c}`}
          >
            {c === ALL ? '全部' : MESSAGE_CATEGORY_LABELS[c as MessageCategory]}
          </button>
        ))}
      </nav>

      {backendMissing ? (
        <EmptyState reason="backend-pending" onRetry={() => list.refetch()} />
      ) : items.length === 0 && !list.isLoading ? (
        <EmptyState reason="empty" onRetry={() => list.refetch()} />
      ) : (
        <>
          <div className={styles.toolbar}>
            <label className={styles.selectAll}>
              <input
                type="checkbox"
                checked={allSelected}
                onChange={toggleAll}
                disabled={selectable.length === 0}
                data-testid="messages-select-all"
              />
              <span>全选未读</span>
            </label>
            {selected.size > 0 && (
              <button
                type="button"
                onClick={onBatchMarkRead}
                className={styles.batchBtn}
                data-testid="messages-batch-read"
              >
                标记 {selected.size} 条已读
              </button>
            )}
          </div>
          <ul className={styles.list} data-testid="messages-list">
            {items.map((m) => (
              <li
                key={m.id}
                className={`${styles.row} ${!m.is_read ? styles.rowUnread : ''}`}
                onClick={() => onRowClick(m)}
                data-testid="messages-row"
                data-read={m.is_read}
              >
                <input
                  type="checkbox"
                  checked={selected.has(m.id)}
                  disabled={m.is_read}
                  onChange={() => toggleOne(m.id)}
                  onClick={(e) => e.stopPropagation()}
                  className={styles.rowCheckbox}
                  data-testid="messages-row-checkbox"
                />
                <span
                  className={`${styles.badge} ${styles[`badge_${m.category}`] ?? ''}`}
                >
                  {MESSAGE_CATEGORY_LABELS[m.category]}
                </span>
                <div className={styles.rowBody}>
                  <h3 className={styles.rowTitle}>{m.title}</h3>
                  {m.body && <p className={styles.rowExcerpt}>{m.body}</p>}
                </div>
                <time className={styles.rowTime}>{formatRelative(m.created_at)}</time>
                {!m.is_read && (
                  <span className={styles.unreadDot} aria-label="未读" />
                )}
              </li>
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

// ── Empty / pending state ─────────────────────────────────────────

function EmptyState({ reason, onRetry }: { reason: 'empty' | 'backend-pending'; onRetry: () => void }) {
  return (
    <div className={styles.empty} data-testid={`messages-empty-${reason}`}>
      <div className={styles.emptyIcon}>🔔</div>
      <p>
        {reason === 'backend-pending'
          ? '消息中心后端 (Issue #18) 尚未就绪，UI 占位已就绪。'
          : '当前分类下暂无消息'}
      </p>
      <button type="button" onClick={onRetry}>
        重试
      </button>
    </div>
  );
}

// ── Helpers ───────────────────────────────────────────────────────

function formatRelative(iso: string): string {
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    const diff = (Date.now() - d.getTime()) / 1000;
    if (diff < 60) return '刚刚';
    if (diff < 3600) return `${Math.floor(diff / 60)} 分钟前`;
    if (diff < 86_400) return `${Math.floor(diff / 3600)} 小时前`;
    if (diff < 7 * 86_400) return `${Math.floor(diff / 86_400)} 天前`;
    return d.toISOString().slice(0, 10);
  } catch {
    return iso;
  }
}