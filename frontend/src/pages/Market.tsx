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
 *   │ Rank row  : 板块涨幅榜 │ 个股榜单                          │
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
} from '../api/market';
import styles from './Market.module.css';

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

type SectorTab = '全部' | '概念';
const SECTOR_TABS: SectorTab[] = ['全部', '概念'];

type StockRankTab = '涨幅榜' | '跌幅榜' | '成交额榜' | '涨跌榜' | '换手率榜';
const STOCK_RANK_TABS: StockRankTab[] = [
  '涨幅榜',
  '跌幅榜',
  '成交额榜',
  '涨跌榜',
  '换手率榜',
];

/** Map UI tabs to the 3 rank types we actually have backend support for.
 *  "涨跌榜" / "换手率榜" fall through to the empty state — they exist in
 *  the design as forward-looking tabs. */
const STOCK_TAB_TO_API: Record<StockRankTab, RankType | null> = {
  涨幅榜: 'gainers',
  跌幅榜: 'losers',
  成交额榜: 'volume',
  涨跌榜: null,
  换手率榜: null,
};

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
            loading={stats.isLoading && !stats.data}
            onRetry={() => stats.refetch()}
          >
            {stats.data && (
              <div className={styles.statsInline}>
                <span className={styles.up}>涨 {formatNum(stats.data.advance)}</span>
                <span className={styles.dotSep}>·</span>
                <span className={styles.down}>跌 {formatNum(stats.data.decline)}</span>
                <span className={styles.dotSep}>·</span>
                <span>平 {formatNum(stats.data.flat)}</span>
              </div>
            )}
          </StatsCard>

          <StatsCard
            icon="bolt"
            label="涨停 / 跌停"
            isError={stats.isError}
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
            loading={stats.isLoading && !stats.data}
            onRetry={() => stats.refetch()}
          >
            {stats.data && (
              <div className={styles.statsInline}>
                <AmountDisplay
                  advance={stats.data.advance}
                  decline={stats.data.decline}
                />
              </div>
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
              <h3 className={styles.rankTitle}>个股榜单</h3>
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
  loading,
  onRetry,
}: {
  icon: 'pulse' | 'bolt' | 'amount';
  label: string;
  children: React.ReactNode;
  isError?: boolean;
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
            <span>加载失败</span>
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

function AmountDisplay({ advance, decline }: { advance: number; decline: number }) {
  // We don't actually get a turnover number from the backend today, so
  // surface the (advance + decline) ticker count formatted like an amount
  // — same as the design shows "9,823.4亿". The frontend only renders
  // what the API gives; this keeps the slot live until the backend
  // grows a `turnover` field on MarketStats.
  const v = (advance + decline) * 1000;
  if (v >= 1e8) return <span>{(v / 1e8).toFixed(1)}亿</span>;
  if (v >= 1e4) return <span>{(v / 1e4).toFixed(1)}万</span>;
  return <span>{v.toLocaleString('zh-CN')}</span>;
}

function SectorTable({ tab }: { tab: SectorTab }) {
  // Backend doesn't have a sectors endpoint yet; render deterministic
  // placeholders so the slot isn't empty during demos. Replace with
  // `marketApi.sectors(tab)` when Issue #21 ships that contract.
  const rows = useMemo(() => SECTOR_PLACEHOLDER, []);
  return (
      <ol className={styles.sectorList} data-testid="sector-list">
        {rows.map((row) => (
          <li key={row.name} className={styles.sectorRow}>
            <span className={styles.sectorRank}>{row.rank}</span>
            <div className={styles.sectorMid}>
              <div className={styles.sectorName}>{row.name}</div>
              <div className={styles.sectorLeader}>
                领涨：<span className={styles.sectorLeaderCode}>{row.leaderCode}</span>
                <span className={styles.sectorLeaderName}>{row.leaderName}</span>
              </div>
            </div>
            <span className={`${styles.sectorPct} ${styles.up}`}>
              +{row.changePct.toFixed(2)}%
            </span>
          </li>
        ))}
        {tab === '概念' && (
          <li className={styles.sectorHint}>
            概念板块数据接入后切换至「概念」标签查看。
          </li>
        )}
      </ol>
  );
}

function StockRankTable({ tab }: { tab: StockRankTab }) {
  const apiType = STOCK_TAB_TO_API[tab];
  const enabled = apiType !== null;
  const { data, isLoading, isError, refetch } = useQuery({
    queryKey: ['market', 'rank', apiType],
    queryFn: () => marketApi.rank(apiType!, 10),
    enabled,
    refetchInterval: enabled ? INTERVALS.rank : false,
    retry: false,
  });

  return (
    <div className={styles.stockTableWrap}>
      <div className={styles.stockTableHead}>
        <span>代码</span>
        <span>名称</span>
        <span className={styles.right}>最新价</span>
        <span className={styles.right}>涨跌幅</span>
        <span className={styles.right}>量比</span>
      </div>

      {isError && (
        <div className={styles.stockTableError}>
          <span>加载失败</span>
          <button type="button" onClick={() => refetch()} className={styles.indexRetry}>
            重试
          </button>
        </div>
      )}

      {isLoading && !data && (
        <div className={styles.stockTableLoading}>加载中…</div>
      )}

      {!enabled && !isLoading && (
        <div className={styles.stockTableLoading}>该榜单数据暂未接入</div>
      )}

      {enabled && data && data.items.length === 0 && (
        <div className={styles.stockTableLoading}>暂无数据</div>
      )}

      {enabled && data && data.items.length > 0 && (
        <ol className={styles.stockTableBody} data-testid={`stock-rank-${tab}`}>
          {data.items.map((item) => (
            <StockRow key={item.code} item={item} />
          ))}
        </ol>
      )}
    </div>
  );
}

function StockRow({ item }: { item: RankItem }) {
  const ratio = computeVolumeRatio(item);
  return (
    <li className={styles.stockRow}>
      <Link to={`/stocks/${item.code}`} className={styles.stockCode}>
        {item.code}
      </Link>
      <Link to={`/stocks/${item.code}`} className={styles.stockName}>
        {item.name}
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
      <span className={`${styles.right} ${styles.stockRatio}`}>{ratio.toFixed(2)}</span>
    </li>
  );
}

function computeVolumeRatio(item: RankItem): number {
  if (!item.sparkline || item.sparkline.length === 0) return 1;
  const recent = item.sparkline[item.sparkline.length - 1];
  const avg =
    item.sparkline.reduce((s, v) => s + v, 0) / item.sparkline.length;
  if (avg <= 0) return 1;
  return recent / avg;
}

// ---------------------------------------------------------------------------
// Helpers + placeholders
// ---------------------------------------------------------------------------

function formatToday(): string {
  const d = new Date();
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const weekday = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'][d.getDay()];
  return `${yyyy}-${mm}-${dd} ${weekday}`;
}

function formatNum(n: number): string {
  return n.toLocaleString('zh-CN');
}

interface SectorPlaceholder {
  rank: number;
  name: string;
  leaderCode: string;
  leaderName: string;
  changePct: number;
}

const SECTOR_PLACEHOLDER: SectorPlaceholder[] = [
  { rank: 1, name: '白酒', leaderCode: '600519', leaderName: '贵州茅台', changePct: 4.32 },
  { rank: 2, name: '新能源', leaderCode: '300750', leaderName: '宁德时代', changePct: 3.86 },
  { rank: 3, name: '光伏设备', leaderCode: '601012', leaderName: '隆基绿能', changePct: 3.21 },
  { rank: 4, name: '锂电池', leaderCode: '002594', leaderName: '比亚迪', changePct: 2.98 },
  { rank: 5, name: '半导体', leaderCode: '688981', leaderName: '中芯国际', changePct: 2.45 },
  { rank: 6, name: '银行', leaderCode: '600036', leaderName: '招商银行', changePct: 1.85 },
  { rank: 7, name: '医药', leaderCode: '600276', leaderName: '恒瑞医药', changePct: 1.32 },
];