/**
 * Stock detail (P07) — Issue #21.
 *
 * Layout:
 *   ┌───────────────────────────────────────────────────────────┐
 *   │ 名称   代码          现价 ………  ★  🔍                       │
 *   ├───────────────────────────────────────────────────────────┤
 *   │ [分时] [K线] [基本面] [新闻] [筹码]                          │
 *   ├───────────────────────────────────────────────────────────┤
 *   │ tab content                                                │
 *   └───────────────────────────────────────────────────────────┘
 *
 * Tabs:
 *   分时     — intraday line via /stocks/:code/intraday
 *   K线      — Canvas chart with 6 periods + MA5/10/20/60 + zoom
 *   基本面   — /stocks/:code/fundamentals
 *   新闻     — placeholder (Issue #17)
 *   筹码     — placeholder (Issue #25)
 *
 * ★ toggles membership in the user's watchlist (POST/DELETE /watchlist).
 * 🔍 navigates to /home with a stock attachment the AI chat can pick up.
 */

import { useEffect, useMemo, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import KlineChart, { KlineIndicatorOverlay, sma } from '../components/KlineChart';
import { QuoteNumber } from '../components/QuoteNumber';
import { useQuote } from '../hooks/useQuote';
import {
  Fundamentals,
  KlineBar,
  KlinePeriod,
  stocksApi,
} from '../api/stocks';
import { watchlistApi } from '../api/watchlist';
import { useWatchlist } from '../lib/useSharedQueries';
import styles from './Stock.module.css';

type Tab = 'intraday' | 'kline' | 'fundamentals' | 'news' | 'chips';

const TABS: Array<{ key: Tab; label: string }> = [
  { key: 'intraday', label: '分时' },
  { key: 'kline', label: 'K线' },
  { key: 'fundamentals', label: '基本面' },
  { key: 'news', label: '新闻' },
  { key: 'chips', label: '筹码' },
];

const KLINE_PERIODS: KlinePeriod[] = ['1m', '5m', '15m', '30m', '1h', 'day', 'week', 'month'];

export default function StockPage() {
  const { code = '' } = useParams<{ code: string }>();
  return <StockDetailContent code={code} />;
}

/**
 * Inner content reused by both the `/stocks/:code` route and the modal
 * preview. `onClose` is rendered only in modal context (route context
 * relies on browser back).
 */
export function StockDetailContent({
  code,
  onClose,
}: {
  code: string;
  onClose?: () => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<Tab>('intraday');
  const [period, setPeriod] = useState<KlinePeriod>('day');
  const [indicators, setIndicators] = useState<Set<'ma5' | 'ma10' | 'ma20' | 'ma60'>>(
    new Set(['ma5', 'ma10', 'ma20', 'ma60']),
  );

  const { quote, detail, isLoading, isError, refetch } = useQuote(code, { pollMs: 3000 });

  // Watchlist toggle — based on `detail.is_watchlisted`. We don't try to
  // synthesise a separate mutation; we add or remove a single row keyed
  // on the stock code and let the server reconcile.
  //
  // `useWatchlist` returns the items array directly (not the list
  // response), so the star state reads `watchlist.data` as an array.
  const watchlist = useWatchlist();
  const watched = useMemo(
    () => (watchlist.data ?? []).some((it) => it.code === code),
    [watchlist.data, code],
  );
  const star = useMutation({
    mutationFn: async () => {
      if (watched) {
        const existing = (watchlist.data ?? []).find((it) => it.code === code);
        if (existing) await watchlistApi.remove(existing.id);
      } else {
        await watchlistApi.add({ code });
      }
    },
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['watchlist'] }),
  });

  // K-line fetch + indicator overlays.
  const kline = useQuery({
    queryKey: ['stocks', code, 'kline', period],
    queryFn: () => stocksApi.kline(code, { period }),
    enabled: tab === 'kline' && Boolean(code),
  });

  const intraday = useQuery({
    queryKey: ['stocks', code, 'intraday'],
    queryFn: () => stocksApi.intraday(code),
    enabled: tab === 'intraday' && Boolean(code),
  });

  const fundamentals = useQuery({
    queryKey: ['stocks', code, 'fundamentals'],
    queryFn: () => stocksApi.fundamentals(code),
    enabled: tab === 'fundamentals' && Boolean(code),
  });

  // Indicator overlays — derived from bars.
  const indicatorOverlays: KlineIndicatorOverlay[] = useMemo(() => {
    const bars = kline.data?.bars ?? [];
    const overlays: KlineIndicatorOverlay[] = [];
    if (indicators.has('ma5')) overlays.push({ key: 'ma5', color: '#1e5eff', values: sma(bars, 5) });
    if (indicators.has('ma10')) overlays.push({ key: 'ma10', color: '#f5a623', values: sma(bars, 10) });
    if (indicators.has('ma20')) overlays.push({ key: 'ma20', color: '#c8323a', values: sma(bars, 20) });
    if (indicators.has('ma60')) overlays.push({ key: 'ma60', color: '#117a3f', values: sma(bars, 60) });
    return overlays;
  }, [kline.data, indicators]);

  const intradaySeries = useMemo(() => intraday.data?.points ?? [], [intraday.data]);

  function aiSearch() {
    const attachment = encodeURIComponent(JSON.stringify({ type: 'stock', code }));
    navigate(`/home?attach=${attachment}`);
  }

  if (isLoading && !detail) {
    return <div className={styles.loading}>加载中…</div>;
  }
  if (isError) {
    return (
      <div className={styles.error}>
        <p>股票数据加载失败</p>
        <button type="button" onClick={() => refetch()}>重试</button>
        {onClose ? (
          <button type="button" onClick={onClose}>关闭</button>
        ) : (
          <Link to="/market">返回行情</Link>
        )}
      </div>
    );
  }

  return (
    <div className={styles.page}>
      <header className={styles.header}>
        <div className={styles.identity}>
          <div>
            <h1 className={styles.name}>{detail?.name ?? code}</h1>
            <div className={styles.code}>{detail?.code ?? code}</div>
          </div>
          <div className={styles.priceBlock}>
            <QuoteNumber value={quote?.price} change={quote?.change} mode="price" precision={2} />
            <div className={styles.changeRow}>
              <QuoteNumber value={quote?.change} mode="change" />
              <QuoteNumber value={quote?.change_pct} mode="change-pct" precision={2} />
            </div>
          </div>
        </div>
        <div className={styles.headerActions}>
          <button
            type="button"
            onClick={() => star.mutate()}
            className={watched ? styles.starOn : styles.starOff}
            aria-pressed={watched}
            aria-label={watched ? '取消自选' : '加入自选'}
          >
            {watched ? '★' : '☆'}
          </button>
          <button type="button" onClick={aiSearch} className={styles.aiBtn} aria-label="问 AI">
            🔍 问 AI
          </button>
          {onClose && (
            <button
              type="button"
              onClick={onClose}
              className={styles.closeBtn}
              aria-label="关闭"
              title="关闭"
              data-testid="stock-detail-close"
            >
              ✕
            </button>
          )}
        </div>
      </header>

      {quote && (
        <section className={styles.quoteStrip} data-testid="quote-strip">
          <QuoteStat label="今开" value={quote.open} mode="flat" />
          <QuoteStat label="昨收" value={quote.prev_close} mode="flat" />
          <QuoteStat label="最高" value={quote.high} mode="flat" />
          <QuoteStat label="最低" value={quote.low} mode="flat" />
          <QuoteStat label="成交量" value={quote.volume} mode="flat" precision={0} />
          <QuoteStat label="成交额" value={quote.amount} mode="flat" precision={0} />
          {quote.turnover_pct !== undefined && (
            <QuoteStat label="换手率" value={quote.turnover_pct} mode="flat" precision={2} suffix="%" />
          )}
          {quote.pe_ttm !== undefined && (
            <QuoteStat label="PE TTM" value={quote.pe_ttm} mode="flat" precision={2} />
          )}
          {quote.pb !== undefined && (
            <QuoteStat label="PB" value={quote.pb} mode="flat" precision={2} />
          )}
        </section>
      )}

      <nav className={styles.tabs} role="tablist">
        {TABS.map((t) => (
          <button
            key={t.key}
            role="tab"
            aria-selected={tab === t.key}
            className={`${styles.tab} ${tab === t.key ? styles.tabActive : ''}`}
            onClick={() => setTab(t.key)}
          >
            {t.label}
          </button>
        ))}
      </nav>

      <section className={styles.panel}>
        {tab === 'intraday' && (
          <IntradayPanel points={intradaySeries} loading={intraday.isLoading} error={intraday.isError} onRetry={intraday.refetch} />
        )}
        {tab === 'kline' && (
          <KlinePanel
            bars={kline.data?.bars ?? []}
            indicators={indicatorOverlays}
            period={period}
            onPeriodChange={setPeriod}
            enabledIndicators={indicators}
            onToggleIndicator={(k) => {
              const next = new Set(indicators);
              if (next.has(k)) next.delete(k);
              else next.add(k);
              setIndicators(next);
            }}
            loading={kline.isLoading}
            error={kline.isError}
            onRetry={kline.refetch}
          />
        )}
        {tab === 'fundamentals' && (
          <FundamentalsPanel data={fundamentals.data} loading={fundamentals.isLoading} error={fundamentals.isError} onRetry={fundamentals.refetch} />
        )}
        {tab === 'news' && <Placeholder label="新闻模块将在后续 Issue 中接入" />}
        {tab === 'chips' && <Placeholder label="筹码分布模块将在后续 Issue 中接入" />}
      </section>
    </div>
  );
}

function QuoteStat({
  label,
  value,
  mode,
  precision = 2,
  suffix,
}: {
  label: string;
  value: number | null | undefined;
  mode: 'flat' | 'change' | 'change-pct' | 'price';
  precision?: number;
  suffix?: string;
}) {
  return (
    <div className={styles.statItem}>
      <div className={styles.statLabel}>{label}</div>
      <div className={styles.statValue}>
        <QuoteNumber value={value} mode={mode} precision={precision} />
        {suffix && <span className={styles.suffix}>{suffix}</span>}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Tab panels
// ---------------------------------------------------------------------------

function IntradayPanel({
  points,
  loading,
  error,
  onRetry,
}: {
  points: { ts: string; price: number; avg_price: number }[];
  loading: boolean;
  error: boolean;
  onRetry: () => void;
}) {
  if (loading) return <div className={styles.placeholder}>加载分时数据…</div>;
  if (error) {
    return (
      <div className={styles.errorInline}>
        <span>分时数据加载失败</span>
        <button type="button" onClick={onRetry}>重试</button>
      </div>
    );
  }
  if (points.length === 0) {
    return <div className={styles.placeholder}>暂无分时数据</div>;
  }
  return (
    <div className={styles.intradayWrap}>
      <IntradaySparkline points={points} />
      <ol className={styles.intradayList}>
        {points.slice(-10).reverse().map((p) => (
          <li key={p.ts}>
            <span className={styles.muted}>{p.ts.slice(11, 16)}</span>
            <QuoteNumber value={p.price} mode="flat" precision={2} />
            <span className={styles.muted}>均价 {p.avg_price.toFixed(2)}</span>
          </li>
        ))}
      </ol>
    </div>
  );
}

function IntradaySparkline({ points }: { points: { price: number }[] }) {
  const width = 720;
  const height = 200;
  if (points.length < 2) {
    return <svg width={width} height={height} role="img" aria-label="分时图" />;
  }
  const min = Math.min(...points.map((p) => p.price));
  const max = Math.max(...points.map((p) => p.price));
  const span = max - min || 1;
  const step = width / (points.length - 1);
  const path = points.map((p, i) => {
    const x = i * step;
    const y = height - ((p.price - min) / span) * height;
    return `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`;
  }).join(' ');
  const open = points[0].price;
  const last = points[points.length - 1].price;
  const color = last >= open ? 'var(--up)' : 'var(--down)';
  return (
    <svg width="100%" viewBox={`0 0 ${width} ${height}`} role="img" aria-label="分时图" className={styles.intradaySvg}>
      <path d={path} fill="none" stroke={color} strokeWidth={1.5} />
    </svg>
  );
}

function KlinePanel({
  bars,
  indicators,
  period,
  onPeriodChange,
  enabledIndicators,
  onToggleIndicator,
  loading,
  error,
  onRetry,
}: {
  bars: KlineBar[];
  indicators: KlineIndicatorOverlay[];
  period: KlinePeriod;
  onPeriodChange: (p: KlinePeriod) => void;
  enabledIndicators: Set<'ma5' | 'ma10' | 'ma20' | 'ma60'>;
  onToggleIndicator: (k: 'ma5' | 'ma10' | 'ma20' | 'ma60') => void;
  loading: boolean;
  error: boolean;
  onRetry: () => void;
}) {
  // Preserve the user's zoom range when possible — the chart manages its
  // own range, but when `bars` change we keep the same fractional window.
  const [zoom, setZoom] = useState<{ from: number; to: number } | null>(null);
  useEffect(() => {
    // Reset on period change so the user gets a clean view; the chart
    // component already maintains internal range otherwise.
    setZoom(null);
  }, [period]);
  return (
    <div className={styles.klineWrap}>
      <div className={styles.klineToolbar}>
        <select
          value={period}
          onChange={(e) => onPeriodChange(e.target.value as KlinePeriod)}
          className={styles.select}
          aria-label="K线周期"
        >
          {KLINE_PERIODS.map((p) => (
            <option key={p} value={p}>{p.toUpperCase()}</option>
          ))}
        </select>
        <div className={styles.indicatorToggles}>
          {(['ma5', 'ma10', 'ma20', 'ma60'] as const).map((k) => (
            <label key={k} className={styles.indicatorToggle}>
              <input
                type="checkbox"
                checked={enabledIndicators.has(k)}
                onChange={() => onToggleIndicator(k)}
              />
              {k.toUpperCase()}
            </label>
          ))}
        </div>
      </div>
      {loading && <div className={styles.placeholder}>加载 K 线…</div>}
      {error && (
        <div className={styles.errorInline}>
          <span>K 线加载失败</span>
          <button type="button" onClick={onRetry}>重试</button>
        </div>
      )}
      {!loading && !error && bars.length > 0 && (
        <KlineChart
          bars={bars}
          indicators={indicators}
          range={zoom ?? undefined}
          onRangeChange={setZoom}
          height={360}
        />
      )}
      {!loading && !error && bars.length === 0 && (
        <div className={styles.placeholder}>暂无 K 线数据</div>
      )}
    </div>
  );
}

function FundamentalsPanel({
  data,
  loading,
  error,
  onRetry,
}: {
  data?: Fundamentals;
  loading: boolean;
  error: boolean;
  onRetry: () => void;
}) {
  if (loading) return <div className={styles.placeholder}>加载基本面数据…</div>;
  if (error) {
    return (
      <div className={styles.errorInline}>
        <span>基本面数据加载失败</span>
        <button type="button" onClick={onRetry}>重试</button>
      </div>
    );
  }
  if (!data) return <div className={styles.placeholder}>暂无数据</div>;
  return (
    <div className={styles.fundamentalsGrid}>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>主营业务</div>
        <div>{data.main_business}</div>
      </div>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>行业</div>
        <div>{data.industry}</div>
      </div>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>PE TTM</div>
        <div>{data.pe_ttm.toFixed(2)}</div>
      </div>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>PB</div>
        <div>{data.pb.toFixed(2)}</div>
      </div>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>ROE</div>
        <div>{data.roe.toFixed(2)}%</div>
      </div>
      <div className={styles.factCard}>
        <div className={styles.factLabel}>股息率</div>
        <div>{data.dividend_yield.toFixed(2)}%</div>
      </div>
      <div className={`${styles.factCard} ${styles.factCardWide}`}>
        <div className={styles.factLabel}>近 5 年利润增速</div>
        <div className={styles.growthList}>
          {data.profit_growth_5y.map((g, i) => (
            <span key={i}>
              <QuoteNumber value={g} mode="change-pct" precision={1} />
            </span>
          ))}
        </div>
      </div>
    </div>
  );
}

function Placeholder({ label }: { label: string }) {
  return <div className={styles.placeholder}>{label}</div>;
}