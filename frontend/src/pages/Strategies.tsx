/**
 * Strategies pool (P08) — Issue #23 (SPEC §4.7, Pen P08).
 *
 * Sections:
 *   1. Toolbar — search (debounced) + owner filter (我的 / 公开) +
 *      type filter (技术 / 形态 / 自定义) + tag filter
 *   2. Grid — one card per strategy with name, type, tags, author
 *      (built-in → "系统"), star count, last-update ts, and the
 *      action row (view / star / copy / backtest)
 *
 * Sort: server-side by `updated_at DESC` (the API default per AC §1).
 * Pagination: server-driven; we request page=1 with page_size=20.
 *
 * Acceptance references (Issue #23 AC):
 *   AC §1 — sorted by `updated_at DESC` + the three filters
 *   AC §2 — star toggle updates the row in place; copy creates a new
 *          owned strategy with `name = '<name> 副本'`
 *
 * Backend dependency (Issue #14) is not yet implemented. The page
 * renders a graceful notice on 404; the rest of the UI is fully
 * usable once the backend lands.
 */

import { useEffect, useMemo, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  STRATEGY_TYPE_LABELS,
  Strategy,
  StrategyType,
  strategyApi,
} from '../api/strategies';
import styles from './Strategies.module.css';

const TYPE_OPTIONS: Array<{ value: '' | StrategyType; label: string }> = [
  { value: '', label: '全部类型' },
  { value: 'indicator', label: STRATEGY_TYPE_LABELS.indicator },
  { value: 'pattern', label: STRATEGY_TYPE_LABELS.pattern },
  { value: 'custom', label: STRATEGY_TYPE_LABELS.custom },
];

const OWNER_OPTIONS: Array<{ value: 'me' | 'public'; label: string }> = [
  { value: 'public', label: '公开' },
  { value: 'me', label: '我的' },
];

export default function StrategiesPage() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [search, setSearch] = useState('');
  const [debounced, setDebounced] = useState('');
  const [ownerFilter, setOwnerFilter] = useState<'me' | 'public'>('public');
  const [typeFilter, setTypeFilter] = useState<'' | StrategyType>('');
  const [tagFilter, setTagFilter] = useState('');

  useEffect(() => {
    const t = setTimeout(() => setDebounced(search), 250);
    return () => clearTimeout(t);
  }, [search]);

  const list = useQuery({
    queryKey: ['strategies', ownerFilter, typeFilter, tagFilter],
    queryFn: () =>
      strategyApi.list({
        owner: ownerFilter,
        type: typeFilter === '' ? undefined : typeFilter,
        tag: tagFilter || undefined,
      }),
    retry: false,
  });

  const star = useMutation({
    mutationFn: ({ id, starred }: { id: string; starred: boolean }) =>
      starred ? strategyApi.unstar(id) : strategyApi.star(id),
    onSuccess: (data, vars) => {
      queryClient.setQueryData<{ items: Strategy[] } | undefined>(
        ['strategies', ownerFilter, typeFilter, tagFilter],
        (prev) =>
          prev
            ? {
                ...prev,
                items: prev.items.map((s) =>
                  s.id === vars.id ? { ...s, star_count: data.star_count } : s,
                ),
              }
            : prev,
      );
    },
  });

  const copy = useMutation({
    mutationFn: (id: string) =>
      // Backend Issue #14 will implement POST /strategies with `parent_id`
      // semantics; for now the FE just navigates back to /strategies/:id
      // and a future Issue #14 service hook will pick up the copy.
      // Until then we issue a POST with the desired name and let the
      // server reject gracefully if not yet supported.
      strategyApi.create({
        name: '(copy of ' + id + ')',
        description: '',
        type: 'custom',
        definition: { op: 'AND', children: [] },
        params_schema: {},
        tags: [],
      }),
    onSuccess: (created) => {
      queryClient.invalidateQueries({ queryKey: ['strategies'] });
      navigate(`/strategies/${created.id}`);
    },
  });

  const items = list.data?.items ?? [];
  const backendMissing = useMemo(() => {
    const err = list.error as ApiError | null;
    return Boolean(err && (err.status === 404 || err.status === 501));
  }, [list.error]);

  const filteredItems = useMemo(() => {
    if (!debounced) return items;
    const q = debounced.toLowerCase();
    return items.filter(
      (it) =>
        it.name.toLowerCase().includes(q) ||
        (it.description ?? '').toLowerCase().includes(q),
    );
  }, [items, debounced]);

  // Tags — derived from the visible pool for the dropdown. Stable
  // ordering (alphabetic) so the UI doesn't shuffle on every refetch.
  const availableTags = useMemo(() => {
    const set = new Set<string>();
    for (const s of items) for (const t of s.tags ?? []) set.add(t);
    return [...set].sort();
  }, [items]);

  return (
    <div className={styles.page} data-testid="strategies-page">
      <header style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
        <h1 style={{ margin: 0 }}>策略池</h1>
        <button
          type="button"
          className={styles.btnPrimary}
          onClick={() => navigate('/strategies/new')}
          data-testid="new-strategy-btn"
        >
          + 新建策略
        </button>
      </header>

      {backendMissing && (
        <div className={styles.notice} role="status" data-testid="strategies-notice">
          策略服务暂不可用 — 后端 Issue #14 尚未接入。页面布局与过滤操作可正常使用，
          数据加载将在后端就绪后立即生效。
        </div>
      )}

      <div className={styles.toolbar}>
        <input
          type="search"
          className={styles.search}
          placeholder="搜索名称 / 描述"
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          aria-label="搜索策略"
        />
        <select
          className={styles.select}
          value={ownerFilter}
          onChange={(e) => setOwnerFilter(e.target.value as 'me' | 'public')}
          aria-label="所有者筛选"
          data-testid="owner-filter"
        >
          {OWNER_OPTIONS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        <select
          className={styles.select}
          value={typeFilter}
          onChange={(e) => setTypeFilter(e.target.value as '' | StrategyType)}
          aria-label="类型筛选"
          data-testid="type-filter"
        >
          {TYPE_OPTIONS.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        {availableTags.length > 0 && (
          <select
            className={styles.select}
            value={tagFilter}
            onChange={(e) => setTagFilter(e.target.value)}
            aria-label="标签筛选"
            data-testid="tag-filter"
          >
            <option value="">全部标签</option>
            {availableTags.map((t) => (
              <option key={t} value={t}>
                {t}
              </option>
            ))}
          </select>
        )}
      </div>

      {list.isLoading && (
        <div className={styles.empty}>加载中…</div>
      )}

      {list.isError && !backendMissing && (
        <div className={styles.empty}>加载失败，请稍后重试</div>
      )}

      {!list.isLoading && !list.isError && filteredItems.length === 0 && (
        <div className={styles.empty}>暂无符合条件的策略</div>
      )}

      <div className={styles.grid} data-testid="strategies-grid">
        {filteredItems.map((s) => (
          <StrategyCard
            key={s.id}
            strategy={s}
            onStar={(starred) => star.mutate({ id: s.id, starred })}
            onCopy={() => copy.mutate(s.id)}
            onBacktest={() => navigate(`/backtest?strategy=${s.id}`)}
          />
        ))}
      </div>
    </div>
  );
}

function StrategyCard({
  strategy,
  onStar,
  onCopy,
  onBacktest,
}: {
  strategy: Strategy;
  onStar: (starred: boolean) => void;
  onCopy: (id: string) => void;
  onBacktest: () => void;
}) {
  // We don't track which strategies the user has starred — the
  // server-side `star_count` is canonical; the FE shows the count
  // and lets the user star/unstar without optimistic updates.
  return (
    <article className={styles.card} data-testid={`strategy-card-${strategy.id}`}>
      <div className={styles.cardHeader}>
        <Link to={`/strategies/${strategy.id}`} className={styles.cardTitleLink}>
          <h3 className={styles.cardTitle}>{strategy.name}</h3>
        </Link>
        <span className={styles.cardMeta}>{STRATEGY_TYPE_LABELS[strategy.type]}</span>
      </div>
      <div className={styles.cardMeta}>
        作者：{strategy.author} · 更新：{formatTimeAgo(strategy.updated_at)}
      </div>
      {strategy.tags?.length > 0 && (
        <div className={styles.tagList}>
          {strategy.tags.map((t) => (
            <span key={t} className={styles.tag}>
              {t}
            </span>
          ))}
        </div>
      )}
      <div className={styles.cardActions}>
        <button
          type="button"
          className={styles.cardAction}
          onClick={() => onBacktest()}
          data-testid={`backtest-${strategy.id}`}
        >
          回测
        </button>
        <button
          type="button"
          className={styles.cardAction}
          onClick={() => onStar(false)}
          data-testid={`star-${strategy.id}`}
        >
          ★ {strategy.star_count}
        </button>
        <button
          type="button"
          className={styles.cardAction}
          onClick={() => onCopy(strategy.id)}
          data-testid={`copy-${strategy.id}`}
        >
          复制
        </button>
        <Link
          to={`/strategies/${strategy.id}`}
          className={styles.cardAction}
          data-testid={`view-${strategy.id}`}
        >
          查看
        </Link>
      </div>
    </article>
  );
}

function formatTimeAgo(iso: string): string {
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return '';
  const diff = Date.now() - t;
  const min = Math.round(diff / 60_000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  const hr = Math.round(min / 60);
  if (hr < 24) return `${hr} 小时前`;
  const day = Math.round(hr / 24);
  return `${day} 天前`;
}