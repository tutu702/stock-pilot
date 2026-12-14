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
 *
 * ★ 日期选择: 选中某个**过去的交易日**后, 四块内容全部切到那一天的
 *   数据(后端从本地日线宽表取数)。历史数据不会变 ⇒ 轮询停掉。
 */

import { useEffect, useMemo, useState } from 'react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';

import HeaderBar from '../components/HeaderBar';
import { QuoteNumber } from '../components/QuoteNumber';
import DatePicker from '../components/market/DatePicker';
import {
  marketApi,
  MarketStatus,
  RankItem,
  RankType,
  SectorKind,
} from '../api/market';
import { ApiError } from '../api/error';
import { QK } from '../lib/queryKeys';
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

/** 有数据的交易日 —— 日期选择器的边界(后端给)。 */
const TRADING_DAY_LIMIT = 400;

/**
 * 补齐进度的轮询间隔(ms)。
 *
 * ★ 本地没有的那天, 后端会**去数据源拿** —— 上游限流下补全市场一天要
 *   一分多钟。看板不等它(回 409 `data.syncing`), 由前端问进度。
 */
const SYNC_POLL_MS = 4_000;

const INDEX_PLACEHOLDERS = [
  { code: 'SH000001', name: '上证指数', price: 0, change: 0, change_pct: 0, placeholder: true },
  { code: 'SZ399001', name: '深证成指', price: 0, change: 0, change_pct: 0, placeholder: true },
  { code: 'SZ399006', name: '创业板指', price: 0, change: 0, change_pct: 0, placeholder: true },
  { code: 'SH000688', name: '科创50', price: 0, change: 0, change_pct: 0, placeholder: true },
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
  // ── 日期选择 ────────────────────────────────────────────────────────
  // 用户**选**的那天(原样); 空串 = 没选(实时)。
  const [pickedDate, setPickedDate] = useState('');
  const queryClient = useQueryClient();
  const tradingDays = useQuery({
    queryKey: QK.marketTradingDays(),
    queryFn: () => marketApi.tradingDays(TRADING_DAY_LIMIT),
    // 交易日历很少变 —— 别每次进页面都问一遍。
    staleTime: 5 * 60_000,
    retry: false,
  });

  // ★ 「今天」以**服务端**为准(CST) —— 浏览器本地时区算出来的今天可能
  //   跟行情的今天不是同一天, 页头与日期选择器就会对不上。
  const today = tradingDays.data?.today ?? isoToday();
  // 请求哪一天 —— **原样**发给后端。
  //
  // ★ 前端不替后端决定「那天是不是交易日」「本地有没有数据」——
  //   本地没有时后端会**去数据源拿**(按天补齐)。前端自作主张落到
  //   「上一个有数据的交易日」的话, 用户选了 12-10 却看到 12-09 ——
  //   那会被读成「日期没生效」。
  const requested = pickedDate && pickedDate !== today ? pickedDate : undefined;
  // 看今天 ⇒ 实时行情(上游快照)。
  const isLive = requested === undefined;
  // key 里必须带日期 —— 实时与历史是两份不同的数据, 共用一个 key 会互相覆盖。
  const dayKey = requested ?? 'live';

  const status = useQuery({
    queryKey: QK.marketStatus(),
    queryFn: marketApi.status,
    // 历史视图与「今天开没开盘」无关 —— 不查, 也不轮询。
    enabled: isLive,
    refetchInterval: isLive ? INTERVALS.status : false,
    retry: false,
  });
  const indices = useQuery({
    queryKey: QK.marketIndices(dayKey),
    queryFn: () => marketApi.indices(requested),
    // 历史数据不会变 ⇒ 停掉轮询。
    refetchInterval: isLive ? INTERVALS.indices : false,
    retry: false,
  });
  const stats = useQuery({
    queryKey: QK.marketStats(dayKey),
    queryFn: () => marketApi.stats(requested),
    refetchInterval: isLive ? INTERVALS.stats : false,
    retry: false,
  });

  // ★ 那天的数据本地没有 ⇒ 后端去数据源拉, 看板回 409 `data.syncing`。
  const syncing =
    !isLive && (isSyncingError(indices.error) || isSyncingError(stats.error));

  // 补齐进度 —— 补全市场一天要一分多钟(上游限流), 看板**不吊着等**:
  // 回「正在同步」, 前端拿这个轻量接口问进度, 好了再让看板重取。
  const syncStatus = useQuery({
    queryKey: QK.marketSyncStatus(requested ?? ''),
    queryFn: () => marketApi.historySync(requested as string),
    enabled: Boolean(requested) && syncing,
    refetchInterval: syncing ? SYNC_POLL_MS : false,
    retry: false,
  });

  // 补齐有结果了 ⇒ 让看板重取(之前是 409, 重取才有数 / 才有真正的错)。
  //
  // ★ `failed` 也要重取 —— 重取之后看板拿到的是**真错**(409
  //   `data.insufficient` + 原因), 而不是一直显示「正在同步」。
  useEffect(() => {
    const state = syncStatus.data?.status;
    if (state === 'ready' || state === 'closed' || state === 'failed') {
      void queryClient.invalidateQueries({ queryKey: ['market'] });
    }
  }, [syncStatus.data?.status, queryClient]);

  const refreshAll = () => {
    void indices.refetch();
    void stats.refetch();
    void status.refetch();
  };

  const [sectorTab, setSectorTab] = useState<SectorTab>('全部');
  const [stockTab, setStockTab] = useState<StockRankTab>('涨幅榜');

  /** 用户改了日期 —— **原样**记下。落到哪个交易日由**后端**说了算。 */
  const handleDateChange = (raw: string) => {
    setPickedDate(raw);
  };

  // 指数卡片: 上游给的那几张 + 四张占位卡(缺的那张显示占位, 不留空格子)。
  const indexCards = useMemo(() => {
    const items = indices.data?.items ?? [];
    const byCode = new Map(items.map((i) => [i.code, i]));
    const extra = items.filter(
      (i) => !INDEX_PLACEHOLDERS.some((p) => p.code === i.code),
    );
    return [
      ...INDEX_PLACEHOLDERS.map((p) => byCode.get(p.code) ?? p),
      ...extra,
    ];
  }, [indices.data]);

  // 生效的那一天 —— **后端说了算**(它知道那天是不是交易日、本地有没有
  // 数据)。后端在历史路径给 `as_of`(= 落点), 前端照着显示。
  const effectiveDay = isLive
    ? today
    : (asDay(indices.data?.as_of) ?? requested ?? today);
  // 页头与日期选择器显示**同一个**日子 —— 显示的与看到的必须是同一天。
  const displayDate = formatDay(effectiveDay);
  const earliest = tradingDays.data?.earliest ?? undefined;
  // 用户选的是非交易日(周末/节假日)⇒ 已经落到最近的交易日 —— 说明一下,
  // 否则输入框「跳」到另一天会让人以为选错了。
  const corrected = !isLive && effectiveDay !== requested;
  // 补齐失败了 ⇒ 说清楚为什么(别一直停在「正在同步」)。
  const syncFailed = syncStatus.data?.status === 'failed';
  const hint = isLive
    ? undefined
    : syncFailed
      ? (syncStatus.data?.message ?? '补齐该日期的行情失败')
      : syncing
        ? `正在从数据源同步 ${requested} 的行情…`
        : corrected
          ? `已落到最近的交易日 ${effectiveDay}`
          : '历史行情';

  return (
    <div className={styles.page} data-testid="market-page">
      <HeaderBar title="市场看板" />

      <main className={styles.body}>
        <header className={styles.hero}>
          <div className={styles.heroLeft}>
            <h1 className={styles.heroTitle}>市场看板</h1>
            <span className={styles.heroDate}>{displayDate}</span>
            {isLive ? (
              status.data && <SessionBadge status={status.data} />
            ) : (
              <span className={styles.historyBadge} data-testid="history-badge">
                历史
              </span>
            )}
          </div>
          <div className={styles.heroRight}>
            <DatePicker
              value={effectiveDay}
              onChange={handleDateChange}
              today={today}
              min={earliest}
              max={today}
              hint={hint}
            />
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
          </div>
        </header>

        <section className={styles.indexRow} data-testid="indices-row">
          {indexCards.map((idx) => (
            <IndexCard
              key={idx.code}
              index={idx}
              loading={indices.isLoading && !indices.data}
              isError={indices.isError}
              syncing={syncing}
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
            syncing={syncing}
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
            syncing={syncing}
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
            syncing={syncing}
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
            <SectorTable tab={sectorTab} date={requested} live={isLive} syncing={syncing} />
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
            <StockRankTable tab={stockTab} date={requested} live={isLive} syncing={syncing} />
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
  syncing,
  onRetry,
}: {
  index: {
    code: string;
    name: string;
    price: number;
    change: number;
    change_pct: number;
    /** 后端没给这一张 ⇒ 显示「—」, 不写 0(0 会被读成「没涨没跌」)。 */
    placeholder?: boolean;
  };
  loading?: boolean;
  isError?: boolean;
  /** 那天的数据正在从数据源拉 —— 别显示成「加载失败」。 */
  syncing?: boolean;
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
  // 这一张没有数据(后端没给 / 还在加载)⇒ 显示「—」, 不写 0。
  const missing = loading || index.placeholder === true;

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
          {syncing ? (
            <span className={styles.indexRetry}>同步中…</span>
          ) : (
            <button type="button" onClick={onRetry} className={styles.indexRetry}>
              重试
            </button>
          )}
        </div>
      ) : (
        <>
          <div className={`${styles.indexPrice} ${tone}`} data-testid={`index-price-${index.code}`}>
            {missing ? '—' : index.price.toLocaleString('zh-CN', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}
          </div>
          <div className={`${styles.indexChange} ${tone}`}>
            {missing ? (
              '—'
            ) : (
              <>
                <QuoteNumber value={index.change} mode="change" precision={2} />
                <span className={styles.indexDot}>·</span>
                <QuoteNumber value={index.change_pct} mode="change-pct" precision={2} />
              </>
            )}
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
  syncing,
  onRetry,
}: {
  icon: 'pulse' | 'bolt' | 'amount';
  label: string;
  children: React.ReactNode;
  isError?: boolean;
  /** 失败原因 —— 让人知道是「源没配」还是「上游挂了」。 */
  error?: string;
  loading?: boolean;
  /** 那天的数据正在从数据源拉 —— 别显示成「加载失败」。 */
  syncing?: boolean;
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
            <span title={error}>
              {syncing ? '正在从数据源同步…' : `加载失败：${error}`}
            </span>
            {!syncing && (
              <button type="button" onClick={onRetry} className={styles.indexRetry}>
                重试
              </button>
            )}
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

function SectorTable({
  tab,
  date,
  live,
  syncing,
}: {
  tab: SectorTab;
  /** 看哪一天 —— `undefined` = 实时。 */
  date?: string;
  /** 实时视图 —— 数据会动, 要轮询。 */
  live: boolean;
  /** 那天的数据正在从数据源拉 —— 别显示成「加载失败」。 */
  syncing: boolean;
}) {
  const kind = SECTOR_TAB_TO_KIND[tab];
  const { data, isLoading, isError, error, refetch } = useQuery({
    queryKey: QK.marketSectors(kind, date ?? 'live'),
    queryFn: () => marketApi.sectors(kind, 10, date),
    // 历史数据不会变 ⇒ 停掉轮询。
    refetchInterval: live ? INTERVALS.rank : false,
    retry: false,
  });

  const rows = data?.items ?? [];

  return (
    <ol className={styles.sectorList} data-testid="sector-list">
      {isError && (
        <li className={styles.sectorHint}>
          {syncing ? '正在从数据源同步…' : `板块数据加载失败：${errText(error)}`}
          {!syncing && (
            <button type="button" onClick={() => refetch()} className={styles.indexRetry}>
              重试
            </button>
          )}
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

function StockRankTable({
  tab,
  date,
  live,
  syncing,
}: {
  tab: StockRankTab;
  /** 看哪一天 —— `undefined` = 实时。 */
  date?: string;
  /** 实时视图 —— 数据会动, 要轮询。 */
  live: boolean;
  /** 那天的数据正在从数据源拉 —— 别显示成「加载失败」。 */
  syncing: boolean;
}) {
  const apiType = STOCK_TAB_TO_API[tab];
  const { data, isLoading, isError, error, refetch } = useQuery({
    queryKey: QK.marketRank(apiType, date ?? 'live'),
    queryFn: () => marketApi.rank(apiType, 10, date),
    // 历史数据不会变 ⇒ 停掉轮询。
    refetchInterval: live ? INTERVALS.rank : false,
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
          <span title={errText(error)}>
            {syncing ? '正在从数据源同步…' : `加载失败：${errText(error)}`}
          </span>
          {!syncing && (
            <button type="button" onClick={() => refetch()} className={styles.indexRetry}>
              重试
            </button>
          )}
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

/**
 * 今天 —— `YYYY-MM-DD`(浏览器本地时区)。
 *
 * ★ 只是**兜底**: 服务端给了 CST 的「今天」(`/market/trading-days` ⇒
 *   `today`)就用那份 —— 浏览器在 CST 之前时区时, 本地日期跟行情的
 *   「今天」不是同一天, 页头与日期选择器就会对不上。
 */
function isoToday(): string {
  const d = new Date();
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  return `${yyyy}-${mm}-${dd}`;
}

/** `2026-12-09` → `2026-12-09 周三`。 */
function formatDay(iso: string): string {
  const [y, m, d] = iso.split('-').map(Number);
  if (!y || !m || !d) return iso;
  const date = new Date(y, m - 1, d);
  const weekday = ['周日', '周一', '周二', '周三', '周四', '周五', '周六'][date.getDay()];
  return `${iso} ${weekday}`;
}

/**
 * 后端给的落点 ⇒ `YYYY-MM-DD`。
 *
 * ★ 历史路径的 `as_of` 是**纯日期**(「生效的那一天」), 实时路径没有这个
 *   字段 —— 所以「有没有 as_of」本身就是「这是不是历史视图」的判据。
 */
function asDay(value?: string): string | undefined {
  if (!value) return undefined;
  return value.slice(0, 10);
}

/**
 * 这个错误是「正在从数据源同步」吗 —— 后端回 409 `data.syncing`。
 *
 * ★ 与「真的没有数据」(409 `data.insufficient`)分开: 前者要**继续轮询**,
 *   后者要显示错误。一律当成「加载失败」的话, 用户会以为那天永远没有数据。
 */
function isSyncingError(error: unknown): boolean {
  return error instanceof ApiError && error.code === 'data.syncing';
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


