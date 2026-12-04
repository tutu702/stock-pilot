/**
 * Market dashboard (P05) — Issue #21.
 *
 * Layout (per Pen P05 rev):
 *   ┌────────────────────────────────────────────────────────────┐
 *   │ HeaderBar: 市场看板 · 全局搜索 · 主题/铃/关于            │
 *   ├────────────────────────────────────────────────────────────┤
 *   │ Hero row  : 大标题 + 刷新行情                              │
 *   │ Index row : 上证 / 深证 / 创业板 / 科创50  (4 cards)      │
 *   │ Stats row : 全市市场涨跌 · 涨停/跌停 · 成交额             │
 *   │ Rank row  : 板块涨幅榜 │ 股票排行                          │
 *   └────────────────────────────────────────────────────────────┘
 *
 * Refresh strategy (tiered, per endpoint volatility — see INTERVALS):
 *   - `status` flips only at session boundaries → poll every 60s.
 *   - `indices` / `stats` move per-tick but the dashboard UX doesn't
 *     need sub-5s resolution → poll every 30s.
 *   - `rank` lists move the fastest (per-stock deltas) → poll every 30s.
 *
 * Each query is independent so a 502 on `/market/stats` doesn't blank
 * the whole page — failed sections show a retry button + last cached
 * value (P05 AC).
 */

import { useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { Link } from 'react-router-dom';

import HeaderBar from '../components/HeaderBar';
import { QuoteNumber } from '../components/QuoteNumber';
import {
  marketApi,
  MarketStatus,
  RankItem,
  RankType,
  SectorKind,
} from '../api/market';
import { ApiError } from '../api/error';
import styles from './Market.module.css';

/**
 * 把查询异常变成一句人话。
 *
 * 只写「加载失败」的话, 用户分不清是「数据源没配」还是「上游挂了」——
 * 而这两种的处理方式完全不同(去设置页配 Key vs 等上游恢复)。
 */
function errText(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  if (e instanceof Error) return e.message;
  return '未知错误';
}

/** Per-endpoint polling cadence (ms). Tiered by how quickly each payload
 *  changes so a single user doesn't hammer the backend. */
const INTERVALS = {
  status: 60_000,
  indices: 30_000,
  stats: 60_000,
  rank: 30_000,
} as const;

const INDEX_PLACEHOLDERS = [
  { code: 'SH000001', name: '上证指数', price: 0, change: 0, change_pct: 0 },
  { code: 'SZ399001', name: '深证成指', price: 0, change: 0, change_pct: 0 },
  { code: 'SZ399006', name: '创业板指', price: 0, change: 0, change_pct: 0 },
  { code: 'SH000688', name: '科创50', price: 0, change: 0, change_pct: 0 },
];

type SectorTab = '全部' | '行业' | '概念';
const SECTOR_TABS: SectorTab[] = ['全部', '行业', '概念'];

/** The board kind each tab asks the backend for. */
const SECTOR_TAB_TO_KIND: Record<SectorTab, SectorKind> = {
  全部: 'all',
  行业: 'industry',
  概念: 'concept',
};

type StockRankTab = '涨幅榜' | '跌幅榜' | '成交额榜' | '换手率榜';
const STOCK_RANK_TABS: StockRankTab[] = [
  '涨幅榜',
  '跌幅榜',
  '成交额榜',
  '换手率榜',
];

/** Map the UI tabs to the rank types the backend serves. */
const STOCK_TAB_TO_API: Record<StockRankTab, RankType> = {
  涨幅榜: 'gainers',
  跌幅榜: 'losers',
  // 成交额榜按**成交额**排 —— 与「成交量榜」不是一回事。
  成交额榜: 'amount',
  换手率榜: 'turnover',
};

/** N 日涨跌幅的窗口 —— 后端没给时用它兜底(与后端 ND_WINDOW 一致)。 */
const DEFAULT_ND_WINDOW = 5;

export default function MarketPage() {
  const status = useQuery({
    queryKey: ['market', 'status'],
    queryFn: marketApi.status,
    refetchInterval: INTERVALS.status,
    retry: false,
  });
  const indices = useQuery({
    queryKey: ['market', 'indices'],
    queryFn: marketApi.indices,
    refetchInterval: INTERVALS.indices,
    retry: false,
  });
  const stats = useQuery({
    queryKey: ['market', 'stats'],
    queryFn: marketApi.stats,
    refetchInterval: INTERVALS.stats,
    retry: false,
  });

  const refreshAll = () => {
    void indices.refetch();
    void stats.refetch();
    void status.refetch();
  };

  const [sectorTab, setSectorTab] = useState<SectorTab>('全部');
  const [stockTab, setStockTab] = useState<StockRankTab>('涨幅榜');

  const today = useMemo(() => formatToday(), []);

  return (
    <div className={styles.page} data-testid="market-page">
      <HeaderBar title="市场看板" />

      <main className={styles.body}>
        <header className={styles.hero}>
          <div className={styles.heroLeft}>
            <h1 className={styles.heroTitle}>市场看板</h1>
            <span className={styles.heroDate}>{today}</span>
            {status.data && <SessionBadge status={status.data} />}
          </div>
          <button
            type="button"
            className={styles.refreshBtn}
            onClick={refreshAll}
            data-testid="market-refresh"
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M3 12a9 9 0 0 1 15-6.7L21 8" />
              <path d="M21 4v4h-4" />
              <path d="M21 12a9 9 0 0 1-15 6.7L3 16" />
              <path d="M3 20v-4h4" />
            </svg>
            <span>刷新行情</span>
          </button>
        </header>

        <section className={styles.indexRow} data-testid="indices-row">
          {(indices.data?.items ?? INDEX_PLACEHOLDERS).map((idx) => (
            <IndexCard
              key={idx.code}
              index={idx}
              loading={indices.isLoading && !indices.data}
              isError={indices.isError}
              onRetry={() => indices.refetch()}
            />
          ))}
        </section>

        <section className={styles.statsRow} data-testid="stats-row">
          <StatsCard
            icon="pulse"
            label="全市市场涨跌"
            isError={stats.isError}
            error={errText(stats.error)}
            loading={stats.isLoading && !stats.data}
            onRetry={() => stats.refetch()}
          >
            {stats.data && (
              <>
                <div className={styles.statsInline}>
                  <span className={styles.up}>{formatNum(stats.data.advance)}</span>
                  <span className={styles.dotSep}>/</span>
                  <span>{formatNum(stats.data.flat)}</span>
                  <span className={styles.dotSep}>/</span>
                  <span className={styles.down}>{formatNum(stats.data.decline)}</span>
                </div>
                <div className={styles.statsHint}>
                  上涨率 {upRatio(stats.data)}
                </div>
              </>
            )}
          </StatsCard>

          <StatsCard
            icon="bolt"
            label="涨停 / 跌停"
            isError={stats.isError}
            error={errText(stats.error)}
            loading={stats.isLoading && !stats.data}
            onRetry={() => stats.refetch()}
          >
            {stats.data && (
              <div className={styles.statsInline}>
                <span className={styles.up}>{formatNum(stats.data.limit_up)}</span>
                <span className={styles.slashSep}>/</span>
                <span className={styles.down}>{formatNum(stats.data.limit_down)}</span>
              </div>
            )}
          </StatsCard>

          <StatsCard
            icon="amount"
            label="成交额"
            isError={stats.isError}
            error={errText(stats.error)}
            loading={stats.isLoading && !stats.data}
            onRetry={() => stats.refetch()}
          >
            {stats.data && (
              <>
                <div className={styles.statsInline}>
                  {formatAmount(stats.data.total_amount)}
                </div>
                <div className={styles.statsHint}>
                  均额 {formatAmount(stats.data.avg_amount)}
                </div>
              </>
            )}
          </StatsCard>
        </section>

        <section className={styles.rankRow}>
          <div className={styles.rankCard}>
            <header className={styles.rankHeader}>
              <h3 className={styles.rankTitle}>板块涨幅榜</h3>
              <div className={styles.tabs}>
                {SECTOR_TABS.map((tab) => (
                  <button
                    key={tab}
                    type="button"
                    className={`${styles.tab} ${
                      tab === sectorTab ? styles.tabActive : ''
                    }`}
                    onClick={() => setSectorTab(tab)}
                    aria-pressed={tab === sectorTab}
                    data-testid={`sector-tab-${tab}`}
                  >
                    {tab}
                  </button>
                ))}
              </div>
            </header>
            <SectorTable tab={sectorTab} />
          </div>

          <div className={styles.rankCard}>
            <header className={styles.rankHeader}>
              <h3 className={styles.rankTitle}>股票排行</h3>
              <div className={styles.tabs}>
                {STOCK_RANK_TABS.map((tab) => (
                  <button
                    key={tab}
                    type="button"
                    className={`${styles.tab} ${
                      tab === stockTab ? styles.tabActive : ''
                    }`}
                    onClick={() => setStockTab(tab)}
                    aria-pressed={tab === stockTab}
                    data-testid={`stock-tab-${tab}`}
                  >
                    {tab}
                  </button>
                ))}
              </div>
            </header>
            <StockRankTable tab={stockTab} />
          </div>
        </section>
      </main>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Sub-components
// ---------------------------------------------------------------------------

function SessionBadge({ status }: { status: MarketStatus }) {
  const label = status.is_trading
    ? status.session === 'morning'
      ? '上午交易中'
      : '下午交易中'
    : '已收盘';
  return (
    <span
      className={`${styles.sessionBadge} ${
        status.is_trading ? styles.sessionBadgeOpen : styles.sessionBadgeClosed
      }`}
      data-state={status.is_trading ? 'open' : 'closed'}
      data-testid="session-badge"
    >
      {label}
    </span>
  );
}

function IndexCard({
  index,
  loading,
  isError,
  onRetry,
}: {
  index: { code: string; name: string; price: number; change: number; change_pct: number };
  loading?: boolean;
  isError?: boolean;
  onRetry: () => void;
}) {
  const tone =
    index.change > 0 ? styles.up : index.change < 0 ? styles.down : '';
  const sparkTone =
    index.change > 0
      ? styles.sparkUp
      : index.change < 0
        ? styles.sparkDown
        : styles.sparkFlat;

  return (
    <div className={styles.indexCard} data-testid={`index-${index.code}`}>
      <div className={styles.indexHead}>
        <div className={styles.indexTitle}>
          <span className={styles.indexName}>{index.name}</span>
          <span className={styles.indexCode}>{index.code.replace(/^(SH|SZ)/, '')}</span>
        </div>
        <span className={styles.indexMarketTag}>A 股</span>
      </div>

      {isError ? (
        <div className={styles.indexError}>
          <span>—</span>
          <button type="button" onClick={onRetry} className={styles.indexRetry}>
            重试
          </button>
        </div>
      ) : (
        <>
          <div className={`${styles.indexPrice} ${tone}`} data-testid={`index-price-${index.code}`}>
            {loading ? '—' : index.price.toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
          </div>
          <div className={`${styles.indexChange} ${tone}`}>
            <QuoteNumber value={index.change} mode="change" precision={2} />
            <span className={styles.indexDot}>·</span>
            <QuoteNumber value={index.change_pct} mode="change-pct" precision={2} />
          </div>
          <div className={`${styles.indexSpark} ${sparkTone}`} aria-hidden="true" />
        </>
      )}
    </div>
  );
}

function StatsCard({
  icon,
  children,
  label,
  isError,
  error,
  loading,
  onRetry,
}: {
  icon: 'pulse' | 'bolt' | 'amount';
  label: string;
  children: React.ReactNode;
  isError?: boolean;
  /** 失败原因 —— 让人知道是「源没配」还是「上游挂了」。 */
  error?: string;
  loading?: boolean;
  onRetry: () => void;
}) {
  return (
    <div className={styles.statsCard} data-testid={`stats-${label}`}>
      <div className={`${styles.statsIcon} ${styles[`icon_${icon}`]}`} aria-hidden="true">
        {icon === 'pulse' && (
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
            <path d="M3 12h4l3-8 4 12 3-4h4" />
          </svg>
        )}
        {icon === 'bolt' && (
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
            <path d="M13 3L4 14h6l-2 8 9-11h-6l2-8z" />
          </svg>
        )}
        {icon === 'amount' && (
          <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
            <path d="M4 12a8 8 0 0 1 13-6l-2 2" />
            <path d="M17 4v4h-4" />
            <path d="M20 12a8 8 0 0 1-13 6l2-2" />
            <path d="M7 20v-4h4" />
          </svg>
        )}
      </div>
      <div className={styles.statsBody}>
        <div className={styles.statsLabel}>{label}</div>
        {isError ? (
          <div className={styles.statsError}>
            <span title={error}>加载失败：{error}</span>
            <button type="button" onClick={onRetry} className={styles.indexRetry}>
              重试
            </button>
          </div>
        ) : loading ? (
          <div className={styles.statsLoading}>—</div>
        ) : (
          children
        )}
      </div>
    </div>
  );
}

function SectorTable({ tab }: { tab: SectorTab }) {
  const kind = SECTOR_TAB_TO_KIND[tab];
  const { data, isLoading, isError, error, refetch } = useQuery({
    queryKey: ['market', 'sectors', kind],
    queryFn: () => marketApi.sectors(kind, 10),
    refetchInterval: INTERVALS.rank,
    retry: false,
  });

  const rows = data?.items ?? [];

  return (
    <ol className={styles.sectorList} data-testid="sector-list">
      {isError && (
        <li className={styles.sectorHint}>
          板块数据加载失败：{errText(error)}
          <button type="button" onClick={() => refetch()} className={styles.indexRetry}>
            重试
          </button>
        </li>
      )}
      {isLoading && !data && <li className={styles.sectorHint}>加载板块…</li>}
      {!isLoading && !isError && rows.length === 0 && (
        <li className={styles.sectorHint}>
          {tab === '概念' ? '上游暂无概念板块数据' : '暂无板块数据'}
        </li>
      )}
      {rows.map((row) => (
        <li key={`${row.name}-${row.rank}`} className={styles.sectorRow}>
          <span className={styles.sectorRank}>{row.rank}</span>
          <div className={styles.sectorMid}>
            <div className={styles.sectorName}>
              {row.name}
              <span className={styles.sectorCount}>{row.count}只</span>
            </div>
            <div className={styles.sectorLeader}>
              领涨：
              {row.leader ? (
                <Link to={`/stocks/${row.leader.code}`} className={styles.sectorLeaderCode}>
                  {row.leader.name || (
                    <span title="本地维表里没有这只标的的名称">—</span>
                  )}
                </Link>
              ) : (
                <span className={styles.sectorLeaderName}>—</span>
              )}
              {row.leader && (
                <span
                  className={`${styles.sectorLeaderPct} ${
                    row.leader.change_pct >= 0 ? styles.up : styles.down
                  }`}
                >
                  {row.leader.change_pct >= 0 ? '+' : ''}
                  {row.leader.change_pct.toFixed(2)}%
                </span>
              )}
            </div>
          </div>
          <span
            className={`${styles.sectorPct} ${
              row.change_pct >= 0 ? styles.up : styles.down
            }`}
          >
            {row.change_pct >= 0 ? '+' : ''}
            {row.change_pct.toFixed(2)}%
          </span>
        </li>
      ))}
    </ol>
  );
}

function StockRankTable({ tab }: { tab: StockRankTab }) {
  const apiType = STOCK_TAB_TO_API[tab];
  const { data, isLoading, isError, error, refetch } = useQuery({
    queryKey: ['market', 'rank', apiType],
    queryFn: () => marketApi.rank(apiType, 10),
    refetchInterval: INTERVALS.rank,
    retry: false,
  });

  // N 日涨跌幅的列名跟着后端走 —— 窗口改了不用改前端。
  const ndWindow = data?.nd_window ?? DEFAULT_ND_WINDOW;

  return (
    <div className={styles.stockTableWrap}>
      <div className={styles.stockTableHead}>
        <span>代码</span>
        <span>名称</span>
        <span className={styles.right}>最新价</span>
        <span className={styles.right}>涨跌幅</span>
        <span className={styles.right}>成交额</span>
        <span className={styles.right}>换手率</span>
        <span className={styles.right}>{ndWindow}日涨跌幅</span>
      </div>

      {isError && (
        <div className={styles.stockTableError}>
          <span title={errText(error)}>加载失败：{errText(error)}</span>
          <button type="button" onClick={() => refetch()} className={styles.indexRetry}>
            重试
          </button>
        </div>
      )}

      {isLoading && !data && (
        <div className={styles.stockTableLoading}>加载中…</div>
      )}

      {data && data.items.length === 0 && (
        <div className={styles.stockTableLoading}>
          {tab === '换手率榜'
            ? '暂无换手率数据 —— 换手率需要标的维表里的流通股本'
            : '暂无数据'}
        </div>
      )}

      {data && data.items.length > 0 && (
        <ol className={styles.stockTableBody} data-testid={`stock-rank-${tab}`}>
          {data.items.map((item) => (
            <StockRow key={item.code} item={item} ndWindow={ndWindow} />
          ))}
        </ol>
      )}
    </div>
  );
}

function StockRow({ item, ndWindow }: { item: RankItem; ndWindow: number }) {
  return (
    <li className={styles.stockRow}>
      <Link to={`/stocks/${item.code}`} className={styles.stockCode}>
        {item.code}
      </Link>
      <Link to={`/stocks/${item.code}`} className={styles.stockName}>
        {/* 名称补不到时显示「—」, 不要留一个空格子 —— 空格子看起来像
            「加载中」, 用户会一直等。标题里说明原因。 */}
        {item.name || (
          <span title="本地维表里没有这只标的的名称(新上市或同步缺失)">—</span>
        )}
      </Link>
      <span className={`${styles.stockPrice} ${styles.right}`}>
        {item.price.toFixed(2)}
      </span>
      <span
        className={`${styles.right} ${
          item.change_pct > 0 ? styles.up : item.change_pct < 0 ? styles.down : ''
        }`}
      >
        {item.change_pct >= 0 ? '+' : ''}
        {item.change_pct.toFixed(2)}%
      </span>
      <span className={`${styles.right} ${styles.stockAmount}`} data-testid="stock-amount">
        {formatAmount(item.amount)}
      </span>
      <span className={`${styles.right} ${styles.stockRatio}`} data-testid="stock-turnover">
        {item.turnover_pct === null || item.turnover_pct === undefined
          ? '—'
          : `${item.turnover_pct.toFixed(2)}%`}
      </span>
      <span
        className={`${styles.right} ${styles.stockRatio} ${
          (item.change_pct_nd ?? 0) > 0
            ? styles.up
            : (item.change_pct_nd ?? 0) < 0
              ? styles.down
              : ''
        }`}
        data-testid="stock-nd-change"
        title={`${ndWindow}日涨跌幅`}
      >
        {item.change_pct_nd === null || item.change_pct_nd === undefined
          ? '—'
          : `${item.change_pct_nd >= 0 ? '+' : ''}${item.change_pct_nd.toFixed(2)}%`}
      </span>
    </li>
  );
}

// ---------------------------------------------------------------------------
// Helpers + placeholders
// ---------------------------------------------------------------------------

/** `1.38万亿` / `535.0万` — the amounts are in yuan. */
function formatAmount(v: number): string {
  if (!Number.isFinite(v) || v <= 0) return '—';
  if (v >= 1e12) return `${(v / 1e12).toFixed(2)}万亿`;
  if (v >= 1e8) return `${(v / 1e8).toFixed(1)}亿`;
  if (v >= 1e4) return `${(v / 1e4).toFixed(1)}万`;
  return v.toLocaleString('zh-CN');
}

function formatToday(): string {
  const d = new Date();
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const weekday = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'][d.getDay()];
  return `${yyyy}-${mm}-${dd} ${weekday}`;
}

/** The share of the market that rose — `43.3%`. */
function upRatio(stats: { advance: number; decline: number; flat: number }): string {
  const total = stats.advance + stats.decline + stats.flat;
  if (!total) return '—';
  return `${((stats.advance / total) * 100).toFixed(1)}%`;
}

function formatNum(n: number): string {
  return n.toLocaleString('zh-CN');
}


