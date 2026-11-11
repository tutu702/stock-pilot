/**
 * `QuoteWindow` — the 行情窗口: the daily K chart and the intraday chart
 * side by side, with the date range selector on top.
 *
 *   ┌ 区间 [2026-05-09] — [2026-11-07]  近1月 近3月 …  120 个交易日 ┐
 *   ├ 日 K ────────────────────┬ 分时 ─────────────────────────┤
 *   │  candles + MA + volume   │  minute line + VWAP + volume  │
 *   └──────────────────────────┴───────────────────────────────┘
 *
 * Clicking a daily candle moves the intraday chart to that trading day —
 * the two charts share one window, so the price line and the candle that
 * produced it stay next to each other.
 *
 * Under the price chart sits one indicator pane at a time — 成交量 / MACD /
 * RSI / KDJ / BOLL — with a readout above the chart describing the candle
 * under the pointer.
 */

import { useEffect, useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';

import type { IntradayPoint, KlineBar } from '../../api/stocks';
import { stocksApi } from '../../api/stocks';
import KlineChart, {
  type KlineIndicatorOverlay,
  type SubPane,
  type SubPaneSeries,
} from '../KlineChart';

import DateRangePicker, { type DateRange } from './DateRangePicker';
import IntradayChart from './IntradayChart';

import styles from './QuoteWindow.module.css';

const MA_KEYS = ['ma5', 'ma10', 'ma20', 'ma60'] as const;
type MaKey = (typeof MA_KEYS)[number];

const MA_COLORS: Record<MaKey, string> = {
  ma5: '#1e5eff',
  ma10: '#f5a623',
  ma20: '#c8323a',
  ma60: '#117a3f',
};

/** The panes the user can switch the sub-chart to. */
const PANES: Array<{ key: SubPane; label: string }> = [
  { key: 'volume', label: '成交量' },
  { key: 'macd', label: 'MACD' },
  { key: 'rsi', label: 'RSI' },
  { key: 'kdj', label: 'KDJ' },
  { key: 'boll', label: 'BOLL' },
];

/** Look-backs of the 量比 baseline. */
const RATIO_BASES = [1, 5, 10] as const;

interface Props {
  code: string;
  range: DateRange;
  onRangeChange: (range: DateRange) => void;
}

export default function QuoteWindow({ code, range, onRangeChange }: Props) {
  const [mas, setMas] = useState<Set<MaKey>>(new Set(MA_KEYS));
  const [panes, setPanes] = useState<SubPane[]>(['volume']);
  const [ratioBase, setRatioBase] = useState<number>(5);
  const [showRatio, setShowRatio] = useState(false);
  const [selectedDate, setSelectedDate] = useState<string | null>(null);
  const [hoveredBar, setHoveredBar] = useState<KlineBar | null>(null);

  const klineQ = useQuery({
    queryKey: ['stocks', code, 'kline', 'day', range.from, range.to],
    queryFn: () =>
      stocksApi.kline(code, {
        period: 'day',
        from: range.from || undefined,
        to: range.to || undefined,
      }),
    enabled: Boolean(code),
    staleTime: 60_000,
  });

  const bars = useMemo(() => klineQ.data?.bars ?? [], [klineQ.data]);
  const indicators = klineQ.data?.indicators;

  // The selected day defaults to the last bar of the window and follows
  // the window when the user picks another range.
  useEffect(() => {
    if (!bars.length) {
      setSelectedDate(null);
      return;
    }
    const last = bars[bars.length - 1].ts;
    setSelectedDate((prev) =>
      prev && bars.some((b) => b.ts === prev) ? prev : last,
    );
  }, [bars]);

  // The intraday of the selected day; the live session when nothing is
  // selected yet.
  const intradayQ = useQuery({
    queryKey: ['stocks', code, 'intraday', selectedDate],
    queryFn: () => stocksApi.intraday(code, selectedDate ? { date: selectedDate } : {}),
    enabled: Boolean(code),
    staleTime: selectedDate ? 60_000 : 5_000,
  });

  const points = useMemo(
    () => (intradayQ.data ?? []) as IntradayPoint[],
    [intradayQ.data],
  );

  // The previous close of the selected day — the zero line of the
  // intraday chart.
  const prevClose = useMemo(() => {
    if (!selectedDate) return undefined;
    const idx = bars.findIndex((b) => b.ts === selectedDate);
    if (idx > 0) return bars[idx - 1].close;
    if (idx === 0 && bars.length > 1) return bars[1].close;
    return undefined;
  }, [bars, selectedDate]);

  const overlays = useMemo<KlineIndicatorOverlay[]>(() => {
    const closes = bars.map((b) => b.close);
    const out: KlineIndicatorOverlay[] = [];
    for (const key of MA_KEYS) {
      if (!mas.has(key)) continue;
      out.push({ key, color: MA_COLORS[key], values: sma(closes, Number(key.slice(2))) });
    }
    return out;
  }, [bars, mas]);

  // The series of every pane.
  const paneSeries = useMemo<Partial<Record<SubPane, SubPaneSeries[]>>>(() => {
    if (!indicators) return {};
    return {
      macd: [
        {
          key: 'macd',
          color: '#f5a623',
          values: indicators.macd.diff,
          bars: indicators.macd.hist,
        },
        { key: 'dea', color: '#1e5eff', values: indicators.macd.dea },
      ],
      rsi: [
        {
          key: 'rsi',
          color: '#7c3aed',
          values: indicators.rsi,
          min: 0,
          max: 100,
          guides: [20, 50, 80],
        },
      ],
      kdj: [
        { key: 'k', color: '#1e5eff', values: indicators.kdj.k },
        { key: 'd', color: '#f5a623', values: indicators.kdj.d },
        { key: 'j', color: '#c8323a', values: indicators.kdj.j },
      ],
      boll: [
        { key: 'boll_upper', color: '#c2410c', values: indicators.boll.upper },
        { key: 'boll_mid', color: '#ea580c', values: indicators.boll.mid },
        { key: 'boll_lower', color: '#c2410c', values: indicators.boll.lower },
      ],
    };
  }, [indicators]);

  const volumeMa = useMemo<KlineIndicatorOverlay[]>(() => {
    if (!indicators) return [];
    return [
      { key: 'vol_ma5', color: '#f5a623', values: indicators.vol_ma5, label: 'VOL5' },
      { key: 'vol_ma10', color: '#7c3aed', values: indicators.vol_ma10, label: 'VOL10' },
    ];
  }, [indicators]);

  // 量比 — the bar's volume against the average of the previous days.
  const volumeRatio = useMemo<Array<number | null>>(() => {
    if (!showRatio) return [];
    return bars.map((b, i) => {
      if (i < ratioBase) return null;
      let sum = 0;
      for (let k = i - ratioBase; k < i; k++) sum += bars[k].volume;
      const base = sum / ratioBase;
      if (!base) return null;
      return b.volume / base;
    });
  }, [bars, ratioBase, showRatio]);

  function togglePane(pane: SubPane) {
    setPanes((prev) =>
      prev.includes(pane) ? prev.filter((p) => p !== pane) : [...prev, pane],
    );
  }

  function toggleMa(key: MaKey) {
    setMas((prev) => {
      const next = new Set(prev);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  function onBarClick(bar: KlineBar) {
    setSelectedDate(bar.ts);
  }

  const dayChange = useMemo(() => {
    if (!selectedDate) return undefined;
    const bar = bars.find((b) => b.ts === selectedDate);
    const idx = bars.findIndex((b) => b.ts === selectedDate);
    const base = idx > 0 ? bars[idx - 1].close : undefined;
    if (!bar || !base) return undefined;
    return { close: bar.close, base, pct: ((bar.close - base) / base) * 100 };
  }, [bars, selectedDate]);

  // The readout describes the candle under the pointer — the last one
  // when the pointer is outside the chart.
  const readout = useMemo(() => {
    if (!bars.length) return null;
    const bar = hoveredBar ?? bars[bars.length - 1];
    const idx = bars.findIndex((b) => b.ts === bar.ts);
    if (idx < 0) return null;
    const prev = idx > 0 ? bars[idx - 1].close : undefined;
    const pct = prev ? ((bar.close - prev) / prev) * 100 : undefined;
    // 至今 — the change since the first bar of the window.
    const first = bars[0];
    const since = ((bar.close - first.open) / first.open) * 100;
    const turnover = indicators?.turnover?.[idx] ?? null;
    const maValues = MA_KEYS.map((key) => ({
      key,
      color: MA_COLORS[key],
      value: indicators?.[key]?.[idx] ?? null,
    }));
    return { bar, pct, since, turnover, maValues };
  }, [bars, hoveredBar, indicators]);

  return (
    <div className={styles.window} data-testid="quote-window">
      <div className={styles.toolbar}>
        <DateRangePicker
          value={range}
          onChange={onRangeChange}
          min={bars[0]?.ts}
          tradingDays={klineQ.data?.bars.length}
        />
      </div>

      <div className={styles.body}>
        <section className={styles.pane}>
          <header className={styles.paneHeader}>
            <span className={styles.paneTitle}>日 K</span>
            <div className={styles.maToggles}>
              {MA_KEYS.map((key) => (
                <label key={key} className={styles.maToggle}>
                  <input
                    type="checkbox"
                    checked={mas.has(key)}
                    onChange={() => toggleMa(key)}
                  />
                  {key.toUpperCase()}
                </label>
              ))}
            </div>
          </header>

          {/* The readout of the candle under the pointer. */}
          {readout && (
            <div className={styles.readout} data-testid="kline-readout">
              <div className={styles.readoutLine}>
                <span className={styles.readoutDate}>{readout.bar.ts}</span>
                <span>开 {readout.bar.open.toFixed(2)}</span>
                <span>高 {readout.bar.high.toFixed(2)}</span>
                <span>低 {readout.bar.low.toFixed(2)}</span>
                <span>收 {readout.bar.close.toFixed(2)}</span>
                {readout.pct !== undefined && (
                  <span className={readout.pct >= 0 ? styles.up : styles.down}>
                    {readout.pct >= 0 ? '+' : ''}
                    {readout.pct.toFixed(2)}%
                  </span>
                )}
                {readout.turnover !== null && (
                  <span>换手 {readout.turnover.toFixed(2)}%</span>
                )}
                <span className={readout.since >= 0 ? styles.up : styles.down}>
                  至今 {readout.since >= 0 ? '+' : ''}
                  {readout.since.toFixed(2)}%
                </span>
                <span className={styles.muted}>周期 {bars.length}</span>
              </div>
              <div className={styles.readoutLine}>
                {readout.maValues.map((ma) => (
                  <span key={ma.key} style={{ color: ma.color }}>
                    {ma.key.toUpperCase()}
                    {ma.value === null ? '—' : `:${ma.value.toFixed(2)}`}
                  </span>
                ))}
              </div>
            </div>
          )}

          {/* The sub-pane selector — several panes can be stacked. */}
          <div className={styles.paneTabs}>
            {PANES.map((p) => (
              <button
                key={p.key}
                type="button"
                className={`${styles.paneTab} ${panes.includes(p.key) ? styles.paneTabOn : ''}`}
                aria-pressed={panes.includes(p.key)}
                onClick={() => togglePane(p.key)}
                data-testid={`pane-${p.key}`}
              >
                {p.label}
              </button>
            ))}
            {panes.includes('volume') && (
              <>
                <button
                  type="button"
                  className={`${styles.paneTab} ${showRatio ? styles.paneTabOn : ''}`}
                  aria-pressed={showRatio}
                  onClick={() => setShowRatio((v) => !v)}
                  data-testid="pane-ratio"
                >
                  量比
                </button>
                <select
                  className={styles.ratioSelect}
                  value={ratioBase}
                  onChange={(e) => setRatioBase(Number(e.target.value))}
                  aria-label="量比基准"
                  data-testid="ratio-base"
                >
                  {RATIO_BASES.map((n) => (
                    <option key={n} value={n}>前{n}日均量</option>
                  ))}
                </select>
              </>
            )}
          </div>

          {klineQ.isLoading && <div className={styles.placeholder}>加载日 K…</div>}
          {klineQ.isError && (
            <div className={styles.errorInline}>
              <span>日 K 加载失败</span>
              <button type="button" onClick={() => klineQ.refetch()}>重试</button>
            </div>
          )}
          {!klineQ.isLoading && !klineQ.isError && bars.length === 0 && (
            <div className={styles.placeholder}>该区间暂无日 K 数据</div>
          )}
          {bars.length > 0 && (
            <KlineChart
              bars={bars}
              indicators={overlays}
              panes={panes}
              paneSeries={paneSeries}
              volumeMa={volumeMa}
              volumeRatio={volumeRatio}
              onBarClick={onBarClick}
              onHoverBar={setHoveredBar}
              height={340}
            />
          )}
        </section>

        <section className={styles.pane}>
          <header className={styles.paneHeader}>
            <span className={styles.paneTitle}>分时</span>
            {selectedDate && (
              <span className={styles.paneMeta} data-testid="intraday-day">
                {selectedDate}
              </span>
            )}
            {dayChange && (
              <span className={styles.paneMeta}>
                {dayChange.close.toFixed(2)} {dayChange.pct >= 0 ? '+' : ''}
                {dayChange.pct.toFixed(2)}%
              </span>
            )}
          </header>
          {intradayQ.isLoading && <div className={styles.placeholder}>加载分时…</div>}
          {intradayQ.isError && (
            <div className={styles.errorInline}>
              <span>分时加载失败</span>
              <button type="button" onClick={() => intradayQ.refetch()}>重试</button>
            </div>
          )}
          {!intradayQ.isLoading && !intradayQ.isError && (
            <IntradayChart points={points} prevClose={prevClose} height={340} />
          )}
          {bars.length > 0 && (
            <p className={styles.hint}>点击左侧日 K 的某根蜡烛，可切换到当天的分时</p>
          )}
        </section>
      </div>
    </div>
  );
}

/** Simple moving average — `null` until enough samples exist. */
function sma(closes: number[], period: number): Array<number | null> {
  const out: Array<number | null> = [];
  let sum = 0;
  for (let i = 0; i < closes.length; i++) {
    sum += closes[i];
    if (i >= period) sum -= closes[i - period];
    out.push(i >= period - 1 ? sum / period : null);
  }
  return out;
}
