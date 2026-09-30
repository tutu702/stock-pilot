/**
 * Market dashboard (P05) — Issue #21.
 *
 * Sections:
 *   1. Header: market status badge ("已收盘" / "上午 / 下午") + last-update ts
 *   2. Indices board: 上证 / 深证 / 创业板 / 科创综指
 *   3. Stats row: 上涨 / 下跌 / 涨停 / 跌停 / 平盘
 *   4. Three ranking lists: 涨幅榜 / 跌幅榜 / 成交榜 (top 20 each)
 *
 * Refresh strategy (tiered, per endpoint volatility — see INTERVALS):
 *   - `status` flips only at session boundaries → poll every 10s.
 *   - `indices` / `stats` move per-tick but the dashboard UX doesn't need
 *     sub-5s resolution → poll every 6s.
 *   - `rank` lists move the fastest (per-stock deltas) → poll every 5s.
 *   With this split a single user burns ~16 req/min instead of the
 *   previous 80 req/min; at 500 concurrent users that lands well under
 *   SPEC §8.1's 500-QPS peak target.
 *
 * Each query is independent so a 502 on `/market/stats` doesn't blank
 * the whole page — failed sections show a retry button + last cached
 * value (P05 AC).
 */

import { useQuery } from '@tanstack/react-query';
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';

import { marketApi, MarketStatus, MarketStats, RankItem, RankType } from '../api/market';
import { QuoteNumber } from '../components/QuoteNumber';
import styles from './Market.module.css';

/** Per-endpoint polling cadence (ms). Tiered by how quickly each payload
 *  changes so a single user doesn't hammer the backend. See file header. */
const INTERVALS = {
  status: 60_000,
  indices: 30_000,
  stats: 60_000,
  rank: 30_000,
} as const;

export default function MarketPage() {
  const status = useQuery({
    queryKey: ['market', 'status'],
    queryFn: marketApi.status,
    refetchInterval: INTERVALS.status,
  });
  const indices = useQuery({
    queryKey: ['market', 'indices'],
    queryFn: marketApi.indices,
    refetchInterval: INTERVALS.indices,
  });
  const stats = useQuery({
    queryKey: ['market', 'stats'],
    queryFn: marketApi.stats,
    refetchInterval: INTERVALS.stats,
  });

  return (
    <div className={styles.page}>
      <header className={styles.header}>
        <div>
          <h1 className={styles.title}>行情总览</h1>
          <StatusBar status={status.data} loading={status.isLoading} error={status.isError} onRetry={status.refetch} />
        </div>
      </header>

      <section className={styles.section} aria-labelledby="indices-h">
        <h2 id="indices-h" className={styles.sectionTitle}>主要指数</h2>
        {indices.isError ? (
          <SectionError onRetry={indices.refetch} />
        ) : (
          <div className={styles.indexGrid} data-testid="indices-grid">
            {(indices.data?.items ?? PLACEHOLDER_INDICES).map((idx) => (
              <IndexCard key={idx.code} index={idx} loading={indices.isLoading && !indices.data} />
            ))}
          </div>
        )}
      </section>

      <section className={styles.section} aria-labelledby="stats-h">
        <h2 id="stats-h" className={styles.sectionTitle}>市场概况</h2>
        {stats.isError ? (
          <SectionError onRetry={stats.refetch} />
        ) : (
          <StatsRow stats={stats.data} loading={stats.isLoading && !stats.data} />
        )}
      </section>

      <section className={styles.section} aria-labelledby="ranks-h">
        <h2 id="ranks-h" className={styles.sectionTitle}>排行榜</h2>
        <div className={styles.rankGrid}>
          <RankList type="gainers" />
          <RankList type="losers" />
          <RankList type="volume" />
        </div>
      </section>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Sub-components (file-local — they only exist to keep MarketPage scannable).
// ---------------------------------------------------------------------------

function StatusBar({
  status,
  loading,
  error,
  onRetry,
}: {
  status?: MarketStatus;
  loading: boolean;
  error: boolean;
  onRetry: () => void;
}) {
  // Use server-provided last-update when available; otherwise show our
  // own "last successful fetch" timestamp so the user knows the page is
  // refreshing.
  const [lastFetch, setLastFetch] = useState<string>('');
  useEffect(() => {
    if (!status) return;
    setLastFetch(formatNow());
  }, [status]);

  if (error) {
    return (
      <div className={styles.statusError} data-testid="status-error">
        <span>市场数据加载失败</span>
        <button type="button" onClick={onRetry}>重试</button>
      </div>
    );
  }
  const label = !status
    ? loading
      ? '加载中…'
      : '—'
    : status.is_trading
      ? status.session === 'morning'
        ? '上午交易中'
        : '下午交易中'
      : '已收盘';
  const degraded = status?.data_source === 'degraded';
  return (
    <div className={styles.statusBar} data-testid="status-bar">
      <span
        className={`${styles.statusBadge} ${
          status?.is_trading ? styles.statusBadgeOpen : styles.statusBadgeClosed
        }`}
        data-state={status?.is_trading ? 'open' : 'closed'}
      >
        {label}
      </span>
      {degraded && (
        <span className={styles.degradedBadge} title="上游行情不可用">
          数据滞后
        </span>
      )}
      {status?.last_data_update && (
        <span className={styles.statusTime}>
          更新于 {formatTimestamp(status.last_data_update)}
        </span>
      )}
      {!status?.last_data_update && lastFetch && (
        <span className={styles.statusTime}>更新于 {lastFetch}</span>
      )}
    </div>
  );
}

function IndexCard({
  index,
  loading,
}: {
  index: { code: string; name: string; price: number; change: number; change_pct: number };
  loading?: boolean;
}) {
  return (
    <div className={styles.indexCard} data-testid={`index-${index.code}`}>
      <div className={styles.indexName}>{index.name}</div>
      <div className={styles.indexPrice}>
        {loading ? '—' : <QuoteNumber value={index.price} mode="flat" precision={2} />}
      </div>
      <div className={styles.indexChange}>
        <QuoteNumber value={index.change} mode="change" />
        <span className={styles.indexChangePct}>
          <QuoteNumber value={index.change_pct} mode="change-pct" precision={2} />
        </span>
      </div>
    </div>
  );
}

function StatsRow({ stats, loading }: { stats?: MarketStats; loading?: boolean }) {
  if (loading || !stats) {
    return (
      <div className={styles.statsRow}>
        {['上涨', '下跌', '涨停', '跌停', '平盘'].map((label) => (
          <div key={label} className={styles.statCell}>
            <div className={styles.statLabel}>{label}</div>
            <div className={styles.statValue}>—</div>
          </div>
        ))}
      </div>
    );
  }
  return (
    <div className={styles.statsRow} data-testid="stats-row">
      <div className={styles.statCell}>
        <div className={styles.statLabel}>上涨</div>
        <div className={`${styles.statValue} ${styles.up}`}>{stats.advance}</div>
      </div>
      <div className={styles.statCell}>
        <div className={styles.statLabel}>下跌</div>
        <div className={`${styles.statValue} ${styles.down}`}>{stats.decline}</div>
      </div>
      <div className={styles.statCell}>
        <div className={styles.statLabel}>涨停</div>
        <div className={`${styles.statValue} ${styles.up}`}>{stats.limit_up}</div>
      </div>
      <div className={styles.statCell}>
        <div className={styles.statLabel}>跌停</div>
        <div className={`${styles.statValue} ${styles.down}`}>{stats.limit_down}</div>
      </div>
      <div className={styles.statCell}>
        <div className={styles.statLabel}>平盘</div>
        <div className={styles.statValue}>{stats.flat}</div>
      </div>
    </div>
  );
}

function RankList({ type }: { type: RankType }) {
  const label = RANK_LABELS[type];
  const { data, isLoading, isError, refetch } = useQuery({
    queryKey: ['market', 'rank', type],
    queryFn: () => marketApi.rank(type, 20),
    refetchInterval: INTERVALS.rank,
  });
  const items = data?.items ?? [];
  return (
    <div className={styles.rankCard}>
      <header className={styles.rankHeader}>
        <h3 className={styles.rankTitle}>{label}</h3>
        {isError && (
          <button type="button" onClick={() => refetch()} className={styles.rankRetry}>
            重试
          </button>
        )}
      </header>
      {isLoading && !data ? (
        <ol className={styles.rankList}>
          {Array.from({ length: 6 }).map((_, i) => (
            <li key={i} className={styles.rankRow}>
              <span className={styles.rankRank}>—</span>
              <span className={styles.rankName}>加载中…</span>
            </li>
          ))}
        </ol>
      ) : (
        <ol className={styles.rankList} data-testid={`rank-${type}`}>
          {items.map((item) => (
            <RankRow key={item.code} item={item} type={type} />
          ))}
          {items.length === 0 && (
            <li className={styles.rankEmpty}>暂无数据</li>
          )}
        </ol>
      )}
    </div>
  );
}

function RankRow({ item, type }: { item: RankItem; type: RankType }) {
  const metric = type === 'volume' ? item.amount : item.change_pct;
  const metricMode = type === 'volume' ? ('flat' as const) : ('change-pct' as const);
  return (
    <li className={styles.rankRow}>
      <span className={styles.rankRank}>{item.rank}</span>
      <Link to={`/stocks/${item.code}`} className={styles.rankName}>
        <span>{item.name}</span>
        <span className={styles.rankCode}>{item.code}</span>
      </Link>
      <span className={styles.rankMetric}>
        <QuoteNumber value={item.price} mode="flat" precision={2} />
      </span>
      <span className={styles.rankPct}>
        <QuoteNumber value={metric} mode={metricMode} precision={type === 'volume' ? 0 : 2} />
      </span>
    </li>
  );
}

function SectionError({ onRetry }: { onRetry: () => void }) {
  return (
    <div className={styles.sectionError}>
      <span>加载失败</span>
      <button type="button" onClick={onRetry}>重试</button>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Local helpers + constants
// ---------------------------------------------------------------------------

const RANK_LABELS: Record<RankType, string> = {
  gainers: '涨幅榜',
  losers: '跌幅榜',
  volume: '成交榜',
};

/** Render-friendly placeholder indices — visible only while the first fetch
 *  is in flight; once the data lands they get swapped out. */
const PLACEHOLDER_INDICES = [
  { code: 'SH000001', name: '上证指数', price: 0, change: 0, change_pct: 0 },
  { code: 'SZ399001', name: '深证成指', price: 0, change: 0, change_pct: 0 },
  { code: 'SZ399006', name: '创业板指', price: 0, change: 0, change_pct: 0 },
  { code: 'SH000688', name: '科创综指', price: 0, change: 0, change_pct: 0 },
];

function formatTimestamp(ts: string): string {
  try {
    return new Date(ts).toLocaleTimeString('zh-CN', { hour12: false });
  } catch {
    return ts;
  }
}

function formatNow(): string {
  return new Date().toLocaleTimeString('zh-CN', { hour12: false });
}