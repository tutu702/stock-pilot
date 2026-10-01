/**
 * News (P11) — Issue #25 (SPEC §4.10, Pen P11).
 *
 * Sections:
 *   1. Header — title + "订阅关键词" button
 *   2. Category tabs — 快讯 / 公告 / 研报 (server-side filter via `?category=`)
 *   3. List — paginated cards. Each card has title, summary, source,
 *      published_at, and "linked_codes" chips that route to P07.
 *   4. Subscription modal — keyword (1-20 chars) + multi-select categories.
 *   5. Empty state — friendly hint + retry button on 404/501 (backend pending).
 *
 * Acceptance references (Issue #25 AC):
 *   AC §1 — linked_code chips route to /stocks/:code
 *   AC §2 — subscription modal enforces keyword length 1–20 chars
 *
 * Backend dependency (Issue #17) is not yet implemented. The page
 * renders a graceful notice on 404/501; the UI lights up with zero
 * FE change once Issue #17 ships.
 */

import { FormEvent, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  CreateSubscriptionRequest,
  NEWS_CATEGORY_LABELS,
  NEWS_CATEGORY_ORDER,
  NewsCategory,
  NewsItem,
  NewsSubscription,
  newsApi,
  validateSubscriptionKeyword,
} from '../api/news';
import styles from './News.module.css';

const PAGE_SIZE = 20;

export default function NewsPage() {
  const [category, setCategory] = useState<NewsCategory>('flash');
  const [subsOpen, setSubsOpen] = useState(false);
  const queryClient = useQueryClient();

  // ── List ────────────────────────────────────────────────────────
  const list = useInfiniteQuery({
    queryKey: ['news', 'list', category],
    initialPageParam: 1,
    queryFn: ({ pageParam }) =>
      newsApi.list({ category, page: pageParam, page_size: PAGE_SIZE }),
    getNextPageParam: (last) => {
      const total = last?.total ?? 0;
      const consumed = (last?.page ?? 0) * (last?.page_size ?? PAGE_SIZE);
      return consumed < total ? (last?.page ?? 0) + 1 : undefined;
    },
    retry: false,
  });

  // Defensive coalesce: backend (#17) not yet shipped, the GET may 404.
  const items = useMemo<NewsItem[]>(() => {
    const flat = list.data?.pages?.flatMap((p) => p?.items ?? []) ?? [];
    return flat;
  }, [list.data]);

  const backendMissing = useMemo(() => {
    const err = list.error as ApiError | null;
    return Boolean(err && (err.status === 404 || err.status === 501));
  }, [list.error]);

  // ── Subscriptions (sidebar list) ───────────────────────────────
  const subs = useQuery({
    queryKey: ['news', 'subscriptions'],
    queryFn: () => newsApi.subscriptions(),
    retry: false,
  });

  const removeSub = useMutation({
    mutationFn: (id: string) => newsApi.deleteSubscription(id),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['news', 'subscriptions'] }),
  });

  return (
    <div className={styles.page} data-testid="news-page">
      <header className={styles.header}>
        <div>
          <h1 className={styles.title}>资讯</h1>
          <p className={styles.subtitle}>
            快讯 · 公告 · 研报，关联股票一键跳转
          </p>
        </div>
        <button
          type="button"
          className={styles.subscribeBtn}
          onClick={() => setSubsOpen(true)}
          data-testid="news-subscribe-open"
        >
          + 订阅关键词
        </button>
      </header>

      <nav className={styles.tabs} role="tablist" aria-label="资讯分类">
        {NEWS_CATEGORY_ORDER.map((cat) => (
          <button
            key={cat}
            role="tab"
            type="button"
            aria-selected={cat === category}
            className={`${styles.tab} ${cat === category ? styles.tabActive : ''}`}
            onClick={() => setCategory(cat)}
            data-testid={`news-tab-${cat}`}
          >
            {NEWS_CATEGORY_LABELS[cat]}
          </button>
        ))}
      </nav>

      {subs.data?.items && subs.data.items.length > 0 && (
        <section className={styles.subsBar}>
          <span className={styles.subsLabel}>当前订阅：</span>
          {subs.data.items.map((s) => (
            <span key={s.id} className={styles.subChip}>
              {s.keyword}
              <button
                type="button"
                className={styles.subRemove}
                aria-label={`取消订阅 ${s.keyword}`}
                onClick={() => removeSub.mutate(s.id)}
              >
                ×
              </button>
            </span>
          ))}
        </section>
      )}

      {backendMissing ? (
        <EmptyState onRetry={() => list.refetch()} reason="backend-pending" />
      ) : items.length === 0 && !list.isLoading ? (
        <EmptyState onRetry={() => list.refetch()} reason="empty" />
      ) : (
        <ul className={styles.list} data-testid="news-list">
          {items.map((it) => (
            <li key={it.id} className={styles.card}>
              <header className={styles.cardHeader}>
                <span className={`${styles.badge} ${styles[`badge_${it.category}`] ?? ''}`}>
                  {NEWS_CATEGORY_LABELS[it.category]}
                </span>
                <time className={styles.time}>{formatTime(it.published_at)}</time>
              </header>
              <h2 className={styles.cardTitle}>{it.title}</h2>
              {it.summary && <p className={styles.summary}>{it.summary}</p>}
              <footer className={styles.cardFooter}>
                {it.source && <span className={styles.source}>{it.source}</span>}
                {it.linked_codes && it.linked_codes.length > 0 && (
                  <div className={styles.chips}>
                    {it.linked_codes.map((code) => (
                      <Link
                        key={code}
                        to={`/stocks/${encodeURIComponent(code)}`}
                        className={styles.chip}
                        data-testid="news-linked-code"
                      >
                        {code}
                      </Link>
                    ))}
                  </div>
                )}
              </footer>
            </li>
          ))}
        </ul>
      )}

      {items.length > 0 && list.hasNextPage && (
        <div className={styles.loadMore}>
          <button
            type="button"
            onClick={() => list.fetchNextPage()}
            disabled={list.isFetchingNextPage}
            data-testid="news-load-more"
          >
            {list.isFetchingNextPage ? '加载中…' : '加载更多'}
          </button>
        </div>
      )}

      {subsOpen && (
        <SubscriptionModal
          existing={subs.data?.items ?? []}
          onClose={() => setSubsOpen(false)}
        />
      )}
    </div>
  );
}

// ── Subscription Modal ─────────────────────────────────────────────

interface SubscriptionModalProps {
  existing: NewsSubscription[];
  onClose: () => void;
}

function SubscriptionModal({ existing, onClose }: SubscriptionModalProps) {
  const [keyword, setKeyword] = useState('');
  const [cats, setCats] = useState<NewsCategory[]>(['flash']);
  const [error, setError] = useState<string | null>(null);
  const queryClient = useQueryClient();
  const firstFieldRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    firstFieldRef.current?.focus();
  }, []);

  const create = useMutation({
    mutationFn: (body: CreateSubscriptionRequest) => newsApi.createSubscription(body),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['news', 'subscriptions'] });
      onClose();
    },
    onError: (err: ApiError) => {
      setError(err.message ?? '订阅失败');
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const k = keyword.trim();
    const v = validateSubscriptionKeyword(k);
    if (v) {
      setError(v);
      return;
    }
    if (cats.length === 0) {
      setError('请至少选择一个分类');
      return;
    }
    setError(null);
    create.mutate({ keyword: k, categories: cats });
  };

  const toggleCat = (c: NewsCategory) => {
    setCats((prev) =>
      prev.includes(c) ? prev.filter((x) => x !== c) : [...prev, c],
    );
  };

  const dup = existing.some(
    (s) => s.keyword.toLowerCase() === keyword.trim().toLowerCase(),
  );

  return (
    <div
      className={styles.modalBackdrop}
      role="dialog"
      aria-modal="true"
      aria-labelledby="news-sub-title"
      onClick={onClose}
      data-testid="news-subscribe-modal"
    >
      <div className={styles.modal} onClick={(e) => e.stopPropagation()}>
        <h2 className={styles.modalTitle} id="news-sub-title">
          订阅关键词
        </h2>
        <form onSubmit={onSubmit}>
          <label className={styles.fieldLabel}>
            <span>关键词（1–20 字符）</span>
            <input
              ref={firstFieldRef}
              type="text"
              value={keyword}
              maxLength={20}
              onChange={(e) => setKeyword(e.target.value)}
              className={styles.fieldInput}
              data-testid="news-sub-keyword"
            />
          </label>
          <fieldset className={styles.fieldGroup}>
            <legend className={styles.fieldLabel}>订阅分类</legend>
            <div className={styles.catRow}>
              {NEWS_CATEGORY_ORDER.map((c) => (
                <label key={c} className={styles.catChip}>
                  <input
                    type="checkbox"
                    checked={cats.includes(c)}
                    onChange={() => toggleCat(c)}
                    data-testid={`news-sub-cat-${c}`}
                  />
                  {NEWS_CATEGORY_LABELS[c]}
                </label>
              ))}
            </div>
          </fieldset>
          {dup && <div className={styles.modalNote}>该关键词已存在订阅</div>}
          {error && (
            <div className={styles.modalError} data-testid="news-sub-error">
              {error}
            </div>
          )}
          <div className={styles.modalActions}>
            <button
              type="button"
              onClick={onClose}
              className={styles.modalBtn}
            >
              取消
            </button>
            <button
              type="submit"
              disabled={create.isPending}
              className={`${styles.modalBtn} ${styles.modalBtnPrimary}`}
              data-testid="news-sub-submit"
            >
              {create.isPending ? '订阅中…' : '确认订阅'}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}

// ── Empty / pending state ─────────────────────────────────────────

function EmptyState({ onRetry, reason }: { onRetry: () => void; reason: 'empty' | 'backend-pending' }) {
  return (
    <div className={styles.empty} data-testid={`news-empty-${reason}`}>
      <div className={styles.emptyIcon}>📰</div>
      <p>
        {reason === 'backend-pending'
          ? '资讯模块后端 (Issue #17) 尚未就绪，UI 占位已就绪。'
          : '暂无资讯，下拉刷新看看？'}
      </p>
      <button type="button" onClick={onRetry}>
        重试
      </button>
    </div>
  );
}

// ── Helpers ───────────────────────────────────────────────────────

function formatTime(iso: string): string {
  try {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    const y = d.getFullYear();
    const m = String(d.getMonth() + 1).padStart(2, '0');
    const day = String(d.getDate()).padStart(2, '0');
    const hh = String(d.getHours()).padStart(2, '0');
    const mm = String(d.getMinutes()).padStart(2, '0');
    return `${y}-${m}-${day} ${hh}:${mm}`;
  } catch {
    return iso;
  }
}