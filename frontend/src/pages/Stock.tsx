/**
 * Stock detail (P07) — Issue #21.
 *
 * Layout:
 *   ┌───────────────────────────────────────────────────────────┐
 *   │ 名称   代码          现价 ………  ★  🔍                       │
 *   ├───────────────────────────────────────────────────────────┤
 *   │ [关键价位] [分时] [K线] [基本面] [新闻] [筹码]               │
 *   ├───────────────────────────────────────────────────────────┤
 *   │ tab content                                                │
 *   └───────────────────────────────────────────────────────────┘
 *
 * Tabs:
 *   关键价位 — 日 K + 11 类关键价位(成交密集区/枢轴点/前高前低/通道…)
 *   分时     — intraday line via /stocks/:code/intraday
 *   K线      — Canvas chart with 6 periods + MA5/10/20/60 + zoom
 *   基本面   — /stocks/:code/fundamentals
 *   新闻     — placeholder (Issue #17)
 *   筹码     — placeholder (Issue #25)
 *
 * ★ toggles membership in the user's watchlist (POST/DELETE /watchlist).
 * 🔍 navigates to /home with a stock attachment the AI chat can pick up.
 */

import { useMemo, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { QuoteNumber } from '../components/QuoteNumber';
import KeyLevelsPanel from '../components/stock/KeyLevelsPanel';
import QuoteWindow from '../components/stock/QuoteWindow';
import type { DateRange } from '../components/stock/DateRangePicker';
import { useQuote } from '../hooks/useQuote';
import { Fundamentals, stocksApi } from '../api/stocks';
import { ApiError } from '../api/error';
import { watchlistApi } from '../api/watchlist';
import { useWatchlist } from '../lib/useSharedQueries';
import { toBareCode } from '../lib/board';
import { stockAttachmentParam } from '../lib/stockAttachment';
import styles from './Stock.module.css';

type Tab = 'quote' | 'levels' | 'fundamentals' | 'news';

/** 把查询异常变成一句人话。 */
function errText(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  if (e instanceof Error) return e.message;
  return '未知错误';
}

/** `YYYY-MM-DD` of the day `months` months ago. */
function monthsAgo(months: number): string {
  const date = new Date();
  date.setMonth(date.getMonth() - months);
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

const TABS: Array<{ key: Tab; label: string }> = [
  { key: 'quote', label: '行情' },
  { key: 'levels', label: '关键价位' },
  { key: 'fundamentals', label: '基本面' },
  { key: 'news', label: '新闻' },
];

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
  const [tab, setTab] = useState<Tab>('quote');
  // The window is shared by the quote window and the key level analysis.
  // It opens on the last six months — long enough for the trend lines,
  // short enough for the candles to stay readable.
  const [range, setRange] = useState<DateRange>({ from: monthsAgo(6), to: '' });

  const { quote, detail, isLoading, isError, error, refetch } = useQuote(code, {
    // 4 次/分钟 —— 与全项目的行情轮询节奏一致(见 useQuote 的说明)。
    // 3 秒一次 = 每分钟 20 次, 一个人开两个页面就把限流吃掉了。
    pollMs: 15_000,
  });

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

  const fundamentals = useQuery({
    queryKey: ['stocks', code, 'fundamentals'],
    queryFn: () => stocksApi.fundamentals(code),
    enabled: tab === 'fundamentals' && Boolean(code),
  });

  function aiSearch() {
    // ★ 工作台是**首页**(路由表里的 index 路由)—— 没有 `/home` 这条路由,
    //   跳过去只会落到 catch-all 的 404 页。
    const attachment = stockAttachmentParam({
      type: 'stock',
      code: toBareCode(code),
      name: detail?.name ?? '',
    });
    navigate(`/?attach=${attachment}`);
  }

  if (isLoading && !detail) {
    return <div className={styles.loading}>加载中…</div>;
  }
  if (isError) {
    return (
      <div className={styles.error}>
        {/* 失败原因要说出来 —— 「源没配」和「上游挂了」的处理方式完全不同。 */}
        <p className={styles.errorText} title={errText(error)}>
          股票数据加载失败：{errText(error)}
        </p>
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
            <div className={styles.priceRow}>
              <QuoteNumber value={quote?.price} change={quote?.change} mode="price" precision={2} />
              <QuoteNumber value={quote?.change} mode="change" />
              <QuoteNumber value={quote?.change_pct} mode="change-pct" precision={2} />
              {/* ★ 换手率后端给的是 `null`(Option → null), 不是 undefined ——
                  用 `!= null` 判空。写成 `!== undefined` 的话 null 会被放行,
                  紧接着 `null.toFixed(2)` 就把整个页面炸成白屏。 */}
              {quote?.turnover_pct != null && (
                <span className={styles.turnover}>换手 {quote.turnover_pct.toFixed(2)}%</span>
              )}
            </div>
            {detail?.degraded && (
              <span
                className={styles.degradedBadge}
                title="上游行情不可用 —— 显示的是最后一次已知报价"
              >
                数据滞后
              </span>
            )}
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
        {tab === 'quote' && (
          <QuoteWindow code={code} range={range} onRangeChange={setRange} />
        )}
        {tab === 'levels' && (
          <KeyLevelsPanel code={code} close={quote?.price} range={range} onRangeChange={setRange} />
        )}
        {tab === 'fundamentals' && (
          <FundamentalsPanel data={fundamentals.data} loading={fundamentals.isLoading} error={fundamentals.isError} onRetry={fundamentals.refetch} />
        )}
        {tab === 'news' && <Placeholder label="新闻模块将在后续 Issue 中接入" />}
      </section>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Tab panels
// ---------------------------------------------------------------------------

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
    <div className={styles.fundamentals} data-testid="fundamentals-panel">
      <header className={styles.fundamentalsHead}>
        <span className={styles.fundamentalsName}>{data.name}</span>
        {data.industry && <span className={styles.fundamentalsMeta}>{data.industry}</span>}
        {data.listing_date && (
          <span className={styles.fundamentalsMeta}>上市 {data.listing_date}</span>
        )}
        {data.period_end && (
          <span className={styles.fundamentalsMeta}>
            报告期 {data.period_end}
            {data.announce_date ? ` · 公告 ${data.announce_date}` : ''}
          </span>
        )}
      </header>

      <FundamentalsSection title="估值">
        <FundFact label="现价" value={data.price?.toFixed(2)} />
        <FundFact label="市盈率 PE" value={data.pe?.toFixed(2)} />
        <FundFact label="市净率 PB" value={data.pb?.toFixed(2)} />
        <FundFact label="市销率 PS" value={data.ps?.toFixed(2)} />
        <FundFact label="总市值" value={fmtAmount(data.market_cap)} />
        <FundFact label="流通市值" value={fmtAmount(data.float_cap)} />
      </FundamentalsSection>

      <FundamentalsSection title="盈利能力">
        <FundFact label="ROE" value={fmtPercent(data.roe)} tone={data.roe} />
        <FundFact label="ROA" value={fmtPercent(data.roa)} tone={data.roa} />
        <FundFact label="毛利率" value={fmtPercent(data.gross_margin)} />
        <FundFact label="净利率" value={fmtPercent(data.net_margin)} />
      </FundamentalsSection>

      <FundamentalsSection title="成长能力">
        <FundFact label="营收同比" value={fmtPercent(data.revenue_yoy)} tone={data.revenue_yoy} />
        <FundFact
          label="净利同比"
          value={fmtPercent(data.net_income_yoy)}
          tone={data.net_income_yoy}
        />
      </FundamentalsSection>

      <FundamentalsSection title="每股指标">
        <FundFact label="每股收益 EPS" value={data.eps?.toFixed(3)} />
        <FundFact label="每股净资产 BPS" value={data.bps?.toFixed(3)} />
        <FundFact label="每股经营现金流" value={data.ocfps?.toFixed(3)} />
      </FundamentalsSection>

      <FundamentalsSection title="资产负债">
        <FundFact label="资产负债率" value={fmtPercent(data.debt_to_asset_ratio)} />
        <FundFact label="总资产" value={fmtAmount(data.total_assets)} />
        <FundFact label="总负债" value={fmtAmount(data.total_liabilities)} />
        <FundFact label="净资产" value={fmtAmount(data.total_equity)} />
      </FundamentalsSection>

      <FundamentalsSection title="利润与现金流">
        <FundFact label="营业收入" value={fmtAmount(data.revenue)} />
        <FundFact label="净利润" value={fmtAmount(data.net_income)} />
        <FundFact label="经营现金流" value={fmtAmount(data.net_operating_cash_flow)} />
        <FundFact label="资本开支" value={fmtAmount(data.capex)} />
        <FundFact label="总股本" value={fmtCount(data.total_shares)} />
        <FundFact label="流通股本" value={fmtCount(data.float_shares)} />
      </FundamentalsSection>
    </div>
  );
}

function FundamentalsSection({
  title,
  children,
}: {
  title: string;
  children: React.ReactNode;
}) {
  return (
    <section className={styles.fundamentalsSection}>
      <h3 className={styles.fundamentalsTitle}>{title}</h3>
      <div className={styles.fundamentalsGrid}>{children}</div>
    </section>
  );
}

function FundFact({
  label,
  value,
  tone,
}: {
  label: string;
  value?: string;
  /** A signed number — decides the colour of the value. */
  tone?: number | null;
}) {
  const color =
    tone === undefined || tone === null || tone === 0
      ? undefined
      : tone > 0
        ? 'var(--up)'
        : 'var(--down)';
  return (
    <div className={styles.factCard}>
      <div className={styles.factLabel}>{label}</div>
      <div className={styles.factValue} style={color ? { color } : undefined}>
        {value ?? '—'}
      </div>
    </div>
  );
}

/** `1.23亿` / `4567万` — the amounts are in yuan. */
function fmtAmount(v?: number | null): string | undefined {
  if (v === undefined || v === null || !Number.isFinite(v)) return undefined;
  const abs = Math.abs(v);
  if (abs >= 1e8) return `${(v / 1e8).toFixed(2)}亿`;
  if (abs >= 1e4) return `${(v / 1e4).toFixed(2)}万`;
  return v.toFixed(2);
}

/** The share counts are in 股. */
function fmtCount(v?: number | null): string | undefined {
  if (v === undefined || v === null || !Number.isFinite(v)) return undefined;
  if (Math.abs(v) >= 1e8) return `${(v / 1e8).toFixed(2)}亿股`;
  if (Math.abs(v) >= 1e4) return `${(v / 1e4).toFixed(2)}万股`;
  return `${v.toFixed(0)}股`;
}

function fmtPercent(v?: number | null): string | undefined {
  if (v === undefined || v === null || !Number.isFinite(v)) return undefined;
  return `${v.toFixed(2)}%`;
}

function Placeholder({ label }: { label: string }) {
  return <div className={styles.placeholder}>{label}</div>;
}
