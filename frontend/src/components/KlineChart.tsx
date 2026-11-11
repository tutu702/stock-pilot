/**
 * `KlineChart` — Canvas-based K-line renderer (Issue #21, P07 AC:
 * "K-line renders > 500 bars without dropping frames (Canvas-based chart
 * library)").
 *
 * We deliberately hand-roll the renderer instead of pulling in a charting
 * library — the SPEC specifies a Canvas implementation, and the dependency
 * budget for the frontend is tight (no Recharts / ECharts). The chart:
 *
 *   - Plots OHLC bars (candle body + wick)
 *   - Overlays MA5 / MA10 / MA20 / MA60 lines as simple moving averages
 *   - Draws horizontal key price levels (压力 / 支撑 / 枢轴点 …) with a
 *     label strip on the right
 *   - Draws band curves (Bollinger / Keltner / ATR) as polylines
 *   - Renders a sub-pane under the price pane: 成交量 / MACD / RSI / KDJ / BOLL
 *   - Uses the A-share color rule (`up` red / `down` green) via design tokens
 *   - Renders the bar series into a fixed canvas size and re-paints on
 *     resize + data change
 *   - Emits `onRangeZoom(fromIdx, toIdx)` so callers can persist a zoom range
 *     across period switches (AC: "switching period preserves the user's
 *     zoom range when possible")
 *
 * Every overlay is indexed against the **full** series and offset by the
 * visible window's first index — without that offset the moving averages
 * drift away from the candles as soon as the user pans.
 */

import { useEffect, useMemo, useRef, useState } from 'react';

import type { KlineBar } from '../api/stocks';

import styles from './KlineChart.module.css';

export interface KlineIndicatorOverlay {
  key: string;
  color: string;
  values: Array<number | null>;
  /** Draw the line dashed (band rails) instead of solid. */
  dashed?: boolean;
  /** Text shown in the legend — defaults to the key. */
  label?: string;
}

/** A horizontal price level drawn across the price pane. */
export interface KlineLevelLine {
  /** Identity used for the hover linkage. */
  key: string;
  value: number;
  label: string;
  color: string;
}

/** The pane under the price chart. */
export type SubPane = 'volume' | 'macd' | 'rsi' | 'kdj' | 'boll';

/** One series of the sub-pane. */
export interface SubPaneSeries {
  key: string;
  color: string;
  values: Array<number | null>;
  /** Histogram bars (the MACD histogram). */
  bars?: Array<number | null>;
  /** Fixed bounds — the RSI pane is always 0-100. */
  min?: number;
  max?: number;
  /** Reference lines drawn across the pane (RSI 20 / 50 / 80). */
  guides?: number[];
}

interface Props {
  bars: KlineBar[];
  indicators: KlineIndicatorOverlay[];
  /** Visible range as indices into `bars`. Defaults to the full window. */
  range?: { from: number; to: number };
  onRangeChange?: (range: { from: number; to: number }) => void;
  height?: number;
  /** Horizontal key price levels. */
  levels?: KlineLevelLine[];
  /** The panes under the price chart — several can be enabled at once. */
  panes?: SubPane[];
  /** The series of each pane. */
  paneSeries?: Partial<Record<SubPane, SubPaneSeries[]>>;
  /** Moving averages of the volume, drawn in the volume pane. */
  volumeMa?: KlineIndicatorOverlay[];
  /** 量比 per bar — drawn over the volume bars. */
  volumeRatio?: Array<number | null>;
  /** How many of the last bars the chart opens on — the full series otherwise. */
  visibleBars?: number;
  /** Key of the level the user is pointing at. */
  hoveredLevel?: string | null;
  onLevelHover?: (key: string | null) => void;
  /** Called when a candle is clicked — the quote window uses it to move
   *  the intraday chart to that trading day. */
  onBarClick?: (bar: KlineBar) => void;
  /** Called with the candle under the pointer (null when the pointer leaves). */
  onHoverBar?: (bar: KlineBar | null) => void;
}

const PAD = { top: 16, right: 56, bottom: 28, left: 8 };

/** Width of the strip on the right that carries the level labels. */
const LEVEL_LABEL_WIDTH = 140;

/** Minimum vertical distance between two level labels. */
const LABEL_MIN_GAP = 12;

/** Height of the sub-pane under the price pane. */
const SUB_PANE_HEIGHT = 92;

/** Gap between the price pane and the sub-pane. */
const SUB_PANE_GAP = 8;

/** Simple moving average — returns `null` until enough samples exist. */
export function sma(bars: KlineBar[], period: number): Array<number | null> {
  const out: Array<number | null> = [];
  let sum = 0;
  for (let i = 0; i < bars.length; i++) {
    sum += bars[i].close;
    if (i >= period) sum -= bars[i - period].close;
    out.push(i >= period - 1 ? sum / period : null);
  }
  return out;
}

/**
 * The values of an overlay inside the visible window.
 *
 * Overlay series are aligned with the **full** bar series, so the visible
 * window has to be sliced by its first index — without the offset the
 * moving averages drift away from the candles when the user pans.
 */
export function visibleValues(
  values: Array<number | null>,
  startIdx: number,
  count: number,
): Array<number | null> {
  return values.slice(startIdx, startIdx + count);
}

export default function KlineChart({
  bars,
  indicators,
  range,
  onRangeChange,
  height = 360,
  levels = [],
  panes = ['volume'],
  paneSeries = {},
  volumeMa = [],
  volumeRatio,
  visibleBars,
  hoveredLevel = null,
  onLevelHover,
  onBarClick,
  onHoverBar,
}: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 720, height });

  // Every extra pane makes the chart grow downwards — the price pane keeps
  // its size, the panes are stacked below it.
  const totalHeight =
    height + Math.max(0, panes.length - 1) * (SUB_PANE_HEIGHT + SUB_PANE_GAP);
  const [internalRange, setInternalRange] = useState({ from: 0, to: 0 });
  const dragRef = useRef<{ startX: number; from: number; to: number } | null>(null);
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);

  // Default the visible window to the full series on first render and
  // when the data identity flips.
  const seriesKey = `${bars.length}:${bars[0]?.ts ?? ''}:${bars[bars.length - 1]?.ts ?? ''}`;
  useEffect(() => {
    if (!bars.length) return;
    // Open on the last `visibleBars` bars — the analysis window — so the
    // price levels are not squeezed into a corner of the full history.
    const to = bars.length - 1;
    const from = visibleBars ? Math.max(0, to - visibleBars + 1) : 0;
    setInternalRange({ from, to });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seriesKey, visibleBars]);

  const effectiveRange = range ?? internalRange;
  const setRange = (next: { from: number; to: number }) => {
    const clamped = clampRange(next, 0, Math.max(0, bars.length - 1));
    if (range) onRangeChange?.(clamped);
    else setInternalRange(clamped);
  };

  // Observe wrapper resize so the canvas stays full-width.
  useEffect(() => {
    const el = wrapperRef.current;
    if (!el) return;
    const ro = new ResizeObserver((entries) => {
      const cr = entries[0].contentRect;
      setSize({ width: Math.max(320, Math.floor(cr.width)), height: totalHeight });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [totalHeight]);

  const view = useMemo(() => {
    if (!bars.length) return null;
    const startIdx = Math.max(0, Math.min(effectiveRange.from, bars.length - 1));
    const endIdx = Math.max(startIdx, Math.min(effectiveRange.to, bars.length - 1));
    const slice = bars.slice(startIdx, endIdx + 1);
    let min = Infinity;
    let max = -Infinity;
    for (const b of slice) {
      if (b.low < min) min = b.low;
      if (b.high > max) max = b.high;
    }
    // The moving averages have to stay inside the price scale, otherwise
    // they get clipped at the pane edge.
    for (const ind of indicators) {
      for (let i = startIdx; i <= endIdx; i++) {
        const v = ind.values[i];
        if (v == null || !Number.isFinite(v)) continue;
        if (v < min) min = v;
        if (v > max) max = v;
      }
    }
    if (!Number.isFinite(min) || !Number.isFinite(max)) return null;
    if (min === max) {
      min -= 1;
      max += 1;
    }
    return { startIdx, endIdx, slice, min, max };
  }, [bars, indicators, effectiveRange.from, effectiveRange.to]);

  // Paint whenever data, range, or size changes.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !view) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = size.width * dpr;
    canvas.height = size.height * dpr;
    canvas.style.width = `${size.width}px`;
    canvas.style.height = `${size.height}px`;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    drawChart(ctx, size.width, size.height, view, indicators, {
      levels,
      panes,
      paneSeries,
      volumeMa,
      volumeRatio,
      hoveredLevel,
      hoverIndex,
    });
  }, [view, size, indicators, levels, panes, paneSeries, volumeMa, volumeRatio, hoveredLevel, hoverIndex]);

  // Mouse wheel zoom: scroll = zoom around the cursor; left-drag = pan.
  function onWheel(event: React.WheelEvent<HTMLCanvasElement>) {
    if (!bars.length) return;
    event.preventDefault();
    const delta = event.deltaY > 0 ? 1.1 : 1 / 1.1;
    const cursorX = event.nativeEvent.offsetX;
    const chartWidth = size.width - PAD.left - PAD.right - levelLabelWidth(levels.length);
    const totalBars = effectiveRange.to - effectiveRange.from;
    if (totalBars <= 1) return;
    const relX = (cursorX - PAD.left) / chartWidth;
    const anchorIdx = effectiveRange.from + relX * totalBars;
    const newTotal = Math.max(10, Math.min(bars.length, Math.round(totalBars * delta)));
    const from = Math.round(anchorIdx - relX * newTotal);
    const to = from + newTotal - 1;
    setRange({ from, to });
  }

  function onMouseDown(event: React.MouseEvent<HTMLCanvasElement>) {
    if (!bars.length) return;
    dragRef.current = {
      startX: event.nativeEvent.offsetX,
      from: effectiveRange.from,
      to: effectiveRange.to,
    };
  }

  function onMouseMove(event: React.MouseEvent<HTMLCanvasElement>) {
    if (dragRef.current) {
      const totalBars = dragRef.current.to - dragRef.current.from;
      const chartWidth = size.width - PAD.left - PAD.right - levelLabelWidth(levels.length);
      const dx = event.nativeEvent.offsetX - dragRef.current.startX;
      const barsPerPx = totalBars / chartWidth;
      const shift = Math.round(-dx * barsPerPx);
      setRange({
        from: dragRef.current.from + shift,
        to: dragRef.current.to + shift,
      });
      return;
    }
    // The bar under the pointer drives the readout and the crosshair.
    if (view) {
      const idx = barIndexAt(event.nativeEvent.offsetX, size, view, levels.length);
      const bar = idx === null ? null : view.slice[idx];
      if (idx !== hoverIndex) {
        setHoverIndex(idx);
        onHoverBar?.(bar);
      }
    }
    // Hovering a level line highlights the matching row in the panel.
    if (!onLevelHover || !view || !levels.length) return;
    const hit = hitTestLevel(
      event.nativeEvent.offsetY,
      event.nativeEvent.offsetX,
      size,
      view,
      levels,
    );
    onLevelHover(hit);
  }

  function endDrag() {
    dragRef.current = null;
  }

  // Click a candle → hand the bar back to the caller.
  function onClick(event: React.MouseEvent<HTMLCanvasElement>) {
    if (!onBarClick || !view) return;
    const idx = barIndexAt(event.nativeEvent.offsetX, size, view, levels.length);
    if (idx === null) return;
    const bar = view.slice[idx];
    if (bar) onBarClick(bar);
  }

  function onLeave() {
    endDrag();
    onLevelHover?.(null);
    if (hoverIndex !== null) {
      setHoverIndex(null);
      onHoverBar?.(null);
    }
  }

  return (
    <div ref={wrapperRef} className={styles.wrapper} data-testid="kline-chart">
      <canvas
        ref={canvasRef}
        onWheel={onWheel}
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        onMouseUp={endDrag}
        onClick={onClick}
        style={onBarClick ? { cursor: 'pointer' } : undefined}
        onMouseLeave={onLeave}
        role="img"
        aria-label="K线图"
      />
      {view && (
        <div className={styles.legend}>
          {indicators.map((i) => (
            <span key={i.key} style={{ color: i.color }}>{i.label ?? i.key.toUpperCase()}</span>
          ))}
        </div>
      )}
    </div>
  );
}

function levelLabelWidth(levelCount: number): number {
  return levelCount > 0 ? LEVEL_LABEL_WIDTH : 0;
}

function clampRange(
  r: { from: number; to: number },
  min: number,
  max: number,
): { from: number; to: number } {
  let from = Math.max(min, Math.min(max, r.from));
  let to = Math.max(min, Math.min(max, r.to));
  if (from > to) [from, to] = [to, from];
  return { from, to };
}

/** The index of the bar under the pointer. */
function barIndexAt(
  offsetX: number,
  size: { width: number; height: number },
  view: { slice: KlineBar[] },
  levelCount: number,
): number | null {
  const chartWidth = size.width - PAD.left - PAD.right - levelLabelWidth(levelCount);
  if (chartWidth <= 0 || !view.slice.length) return null;
  const slot = ((offsetX - PAD.left) / chartWidth) * view.slice.length;
  const idx = Math.floor(slot);
  if (idx < 0 || idx >= view.slice.length) return null;
  return idx;
}

interface ChartOptions {
  levels: KlineLevelLine[];
  panes: SubPane[];
  paneSeries: Partial<Record<SubPane, SubPaneSeries[]>>;
  volumeMa: KlineIndicatorOverlay[];
  volumeRatio?: Array<number | null>;
  hoveredLevel: string | null;
  hoverIndex: number | null;
}

interface Layout {
  chartWidth: number;
  priceHeight: number;
  /** The top edge of each pane, in the order they are stacked. */
  subTops: number[];
  subHeight: number;
}

function computeLayout(
  width: number,
  height: number,
  levelCount: number,
  paneCount: number,
): Layout {
  const labelW = levelLabelWidth(levelCount);
  const totalHeight = height - PAD.top - PAD.bottom;
  const subHeight = paneCount > 0 ? SUB_PANE_HEIGHT : 0;
  const gaps = paneCount > 0 ? SUB_PANE_GAP * paneCount : 0;
  const priceHeight = totalHeight - subHeight * paneCount - gaps;
  const subTops: number[] = [];
  let top = PAD.top + priceHeight;
  for (let i = 0; i < paneCount; i++) {
    top += SUB_PANE_GAP;
    subTops.push(top);
    top += subHeight;
  }
  return {
    chartWidth: width - PAD.left - PAD.right - labelW,
    priceHeight,
    subTops,
    subHeight,
  };
}

function drawChart(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  view: { startIdx: number; slice: KlineBar[]; min: number; max: number },
  indicators: KlineIndicatorOverlay[],
  options: ChartOptions,
) {
  ctx.clearRect(0, 0, width, height);

  const { chartWidth, priceHeight, subTops, subHeight } = computeLayout(
    width,
    height,
    options.levels.length,
    options.panes.length,
  );

  const slice = view.slice;
  const n = slice.length;
  if (n === 0) return;
  const barWidth = chartWidth / n;
  const candleWidth = Math.max(1, barWidth * 0.6);
  const yScale = (v: number) =>
    PAD.top + priceHeight - ((v - view.min) / (view.max - view.min)) * priceHeight;

  const upColor = getCssVar('--up');
  const downColor = getCssVar('--down');
  const gridColor = getCssVar('--border-color');
  const labelColor = getCssVar('--body-text-muted');

  // Grid lines + price labels (4 horizontal divisions).
  ctx.strokeStyle = gridColor;
  ctx.fillStyle = labelColor;
  ctx.font = '11px var(--font-en, sans-serif)';
  ctx.lineWidth = 1;
  for (let i = 0; i <= 4; i++) {
    const y = PAD.top + (priceHeight / 4) * i;
    ctx.beginPath();
    ctx.moveTo(PAD.left, y);
    ctx.lineTo(PAD.left + chartWidth, y);
    ctx.stroke();
    const price = view.max - ((view.max - view.min) / 4) * i;
    ctx.fillText(price.toFixed(2), PAD.left + chartWidth + 4, y + 4);
  }

  // Candles.
  for (let i = 0; i < n; i++) {
    const bar = slice[i];
    const xCenter = PAD.left + barWidth * (i + 0.5);
    const yOpen = yScale(bar.open);
    const yClose = yScale(bar.close);
    const yHigh = yScale(bar.high);
    const yLow = yScale(bar.low);
    const isUp = bar.close >= bar.open;
    ctx.strokeStyle = isUp ? upColor : downColor;
    ctx.fillStyle = isUp ? upColor : downColor;
    // Wick
    ctx.beginPath();
    ctx.moveTo(xCenter, yHigh);
    ctx.lineTo(xCenter, yLow);
    ctx.stroke();
    // Body
    const bodyTop = Math.min(yOpen, yClose);
    const bodyHeight = Math.max(1, Math.abs(yClose - yOpen));
    ctx.fillRect(xCenter - candleWidth / 2, bodyTop, candleWidth, bodyHeight);
  }

  // Indicator overlays — the values are aligned with the full series, so
  // they are offset by the visible window's first index.
  for (const ind of indicators) {
    const window_ = visibleValues(ind.values, view.startIdx, slice.length);
    ctx.strokeStyle = ind.color;
    ctx.lineWidth = 1.2;
    ctx.setLineDash(ind.dashed ? [4, 3] : []);
    ctx.beginPath();
    let drawing = false;
    for (let i = 0; i < slice.length; i++) {
      const v = window_[i];
      if (v == null || !Number.isFinite(v)) {
        drawing = false;
        continue;
      }
      const x = PAD.left + barWidth * (i + 0.5);
      const y = yScale(v);
      if (!drawing) {
        ctx.moveTo(x, y);
        drawing = true;
      } else {
        ctx.lineTo(x, y);
      }
    }
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // Key price levels — dashed horizontal lines with a label on the right.
  // The labels are staggered: levels often cluster around the current
  // price, and unreadable overlapping labels are worse than a short
  // connector line from the level to its label.
  const visible = options.levels
    .map((level) => ({ level, y: yScale(level.value) }))
    .filter((item) => item.y >= PAD.top - 1 && item.y <= PAD.top + priceHeight + 1)
    .sort((a, b) => a.y - b.y);

  const labelY = new Map<string, number>();
  let prevY = -Infinity;
  for (const item of visible) {
    const y = Math.max(item.y, prevY + LABEL_MIN_GAP);
    labelY.set(item.level.key, y);
    prevY = y;
  }

  const labelX = PAD.left + chartWidth + PAD.right + 6;
  for (const { level, y } of visible) {
    const hit = options.hoveredLevel === level.key;
    ctx.strokeStyle = level.color;
    ctx.globalAlpha = hit ? 1 : 0.7;
    ctx.lineWidth = hit ? 1.8 : 1;
    ctx.setLineDash([5, 4]);
    ctx.beginPath();
    ctx.moveTo(PAD.left, y);
    ctx.lineTo(PAD.left + chartWidth, y);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.globalAlpha = 1;

    // Label strip: dot + "名称 价格", plus a connector when the label had
    // to move away from its line.
    const textY = labelY.get(level.key) ?? y;
    if (Math.abs(textY - y) > 1) {
      ctx.strokeStyle = level.color;
      ctx.globalAlpha = 0.5;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(PAD.left + chartWidth, y);
      ctx.lineTo(labelX + 3, textY);
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    ctx.fillStyle = level.color;
    ctx.beginPath();
    ctx.arc(labelX + 3, textY, hit ? 3.5 : 2.5, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = hit ? getCssVar('--body-text') : labelColor;
    ctx.font = hit
      ? '600 11px var(--font-en, sans-serif)'
      : '10px var(--font-en, sans-serif)';
    ctx.fillText(
      fitText(ctx, `${level.label} ${level.value.toFixed(2)}`, LEVEL_LABEL_WIDTH - 20),
      labelX + 10,
      textY + 3.5,
    );
  }

  // Crosshair on the hovered bar.
  if (options.hoverIndex !== null && options.hoverIndex < n) {
    const x = PAD.left + barWidth * (options.hoverIndex + 0.5);
    ctx.strokeStyle = labelColor;
    ctx.setLineDash([3, 3]);
    ctx.beginPath();
    ctx.moveTo(x, PAD.top);
    ctx.lineTo(x, PAD.top + priceHeight);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // The panes under the price chart — one per enabled indicator.
  options.panes.forEach((pane, i) => {
    const subTop = subTops[i];
    if (subTop === undefined) return;
    drawSubPane(ctx, {
      pane,
      series: options.paneSeries[pane] ?? [],
      volumeMa: options.volumeMa,
      volumeRatio: options.volumeRatio,
      slice,
      startIdx: view.startIdx,
      chartWidth,
      barWidth,
      subTop,
      subHeight,
      upColor,
      downColor,
      gridColor,
      labelColor,
    });
  });
}

interface SubPaneOptions {
  pane: SubPane;
  series: SubPaneSeries[];
  volumeMa: KlineIndicatorOverlay[];
  volumeRatio?: Array<number | null>;
  slice: KlineBar[];
  startIdx: number;
  chartWidth: number;
  barWidth: number;
  subTop: number;
  subHeight: number;
  upColor: string;
  downColor: string;
  gridColor: string;
  labelColor: string;
}

function drawSubPane(ctx: CanvasRenderingContext2D, o: SubPaneOptions) {
  const { chartWidth, barWidth, subTop, subHeight, slice, startIdx } = o;

  // Baseline + frame.
  ctx.strokeStyle = o.gridColor;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(PAD.left, subTop + subHeight);
  ctx.lineTo(PAD.left + chartWidth, subTop + subHeight);
  ctx.stroke();

  ctx.fillStyle = o.labelColor;
  ctx.font = '9px var(--font-en, sans-serif)';

  if (o.pane === 'volume') {
    drawVolumePane(ctx, o);
    return;
  }

  // The other panes share one scale, derived from their series.
  let min = Infinity;
  let max = -Infinity;
  for (const s of o.series) {
    if (s.min !== undefined) min = Math.min(min, s.min);
    if (s.max !== undefined) max = Math.max(max, s.max);
    for (const v of s.values) {
      if (v == null || !Number.isFinite(v)) continue;
      if (v < min) min = v;
      if (v > max) max = v;
    }
    for (const v of s.bars ?? []) {
      if (v == null || !Number.isFinite(v)) continue;
      if (v < min) min = v;
      if (v > max) max = v;
    }
  }
  if (!Number.isFinite(min) || !Number.isFinite(max)) return;
  if (min === max) {
    min -= 1;
    max += 1;
  }
  const pad = (max - min) * 0.1;
  min -= pad;
  max += pad;
  const yScale = (v: number) => subTop + subHeight - ((v - min) / (max - min)) * subHeight;

  // Reference lines (RSI 20 / 50 / 80).
  ctx.strokeStyle = o.gridColor;
  for (const guide of o.series.flatMap((s) => s.guides ?? [])) {
    const y = yScale(guide);
    ctx.beginPath();
    ctx.moveTo(PAD.left, y);
    ctx.lineTo(PAD.left + chartWidth, y);
    ctx.stroke();
  }

  // Histogram bars (MACD).
  for (const s of o.series) {
    if (!s.bars) continue;
    const zero = yScale(0);
    const barWindow = visibleValues(s.bars, startIdx, slice.length);
    for (let i = 0; i < slice.length; i++) {
      const v = barWindow[i];
      if (v == null || !Number.isFinite(v)) continue;
      const x = PAD.left + barWidth * (i + 0.5);
      const y = yScale(v);
      ctx.fillStyle = v >= 0 ? o.upColor : o.downColor;
      ctx.globalAlpha = 0.65;
      ctx.fillRect(x - Math.max(1, barWidth * 0.3), Math.min(y, zero), Math.max(2, barWidth * 0.6), Math.abs(y - zero));
      ctx.globalAlpha = 1;
    }
  }

  // The series lines.
  for (const s of o.series) {
    ctx.strokeStyle = s.color;
    ctx.lineWidth = 1.1;
    ctx.beginPath();
    let drawing = false;
    const window_ = visibleValues(s.values, startIdx, slice.length);
    for (let i = 0; i < slice.length; i++) {
      const v = window_[i];
      if (v == null || !Number.isFinite(v)) {
        drawing = false;
        continue;
      }
      const x = PAD.left + barWidth * (i + 0.5);
      const y = yScale(v);
      if (!drawing) {
        ctx.moveTo(x, y);
        drawing = true;
      } else {
        ctx.lineTo(x, y);
      }
    }
    ctx.stroke();
  }

  // The scale on the right.
  ctx.fillStyle = o.labelColor;
  ctx.font = '9px var(--font-en, sans-serif)';
  for (const v of [max, (max + min) / 2, min]) {
    ctx.fillText(
      fmtPaneValue(v),
      PAD.left + chartWidth + 4,
      yScale(v) + 3,
    );
  }
}

function drawVolumePane(ctx: CanvasRenderingContext2D, o: SubPaneOptions) {
  const { chartWidth, barWidth, subTop, subHeight, slice, startIdx } = o;
  const maxVolume = slice.reduce((m, b) => Math.max(m, b.volume), 0) || 1;
  const yScale = (v: number) => subTop + subHeight - (v / maxVolume) * (subHeight - 2);

  for (let i = 0; i < slice.length; i++) {
    const bar = slice[i];
    const xCenter = PAD.left + barWidth * (i + 0.5);
    const h = (bar.volume / maxVolume) * (subHeight - 2);
    ctx.fillStyle = bar.close >= bar.open ? o.upColor : o.downColor;
    ctx.globalAlpha = 0.55;
    ctx.fillRect(xCenter - Math.max(1, barWidth * 0.3), subTop + subHeight - h, Math.max(1, barWidth * 0.6), h);
    ctx.globalAlpha = 1;
  }

  // The volume moving averages.
  for (const ma of o.volumeMa) {
    const window_ = visibleValues(ma.values, startIdx, slice.length);
    ctx.strokeStyle = ma.color;
    ctx.lineWidth = 1;
    ctx.beginPath();
    let drawing = false;
    for (let i = 0; i < slice.length; i++) {
      const v = window_[i];
      if (v == null || !Number.isFinite(v)) {
        drawing = false;
        continue;
      }
      const x = PAD.left + barWidth * (i + 0.5);
      const y = yScale(v);
      if (!drawing) {
        ctx.moveTo(x, y);
        drawing = true;
      } else {
        ctx.lineTo(x, y);
      }
    }
    ctx.stroke();
  }

  // 量比 — the ratio of the bar's volume to the average of the previous
  // days, drawn as a thin line over the bars.
  if (o.volumeRatio) {
    const ratios = o.volumeRatio.slice(startIdx, startIdx + slice.length);
    const maxRatio = Math.max(1, ...ratios.map((r) => (r ?? 0)));
    const yRatio = (v: number) => subTop + subHeight - (v / maxRatio) * (subHeight - 2);
    ctx.strokeStyle = getCssVar('--color-warning');
    ctx.lineWidth = 1;
    ctx.beginPath();
    let drawing = false;
    ratios.forEach((r, i) => {
      if (r == null || !Number.isFinite(r)) {
        drawing = false;
        return;
      }
      const x = PAD.left + barWidth * (i + 0.5);
      const y = yRatio(r);
      if (!drawing) {
        ctx.moveTo(x, y);
        drawing = true;
      } else {
        ctx.lineTo(x, y);
      }
    });
    ctx.stroke();
  }

  // The scale on the right.
  ctx.fillStyle = o.labelColor;
  ctx.font = '9px var(--font-en, sans-serif)';
  for (const v of [maxVolume, maxVolume / 2]) {
    ctx.fillText(fmtVol(v), PAD.left + chartWidth + 4, yScale(v) + 3);
  }
}

function fmtVol(v: number): string {
  if (v >= 1e8) return `${(v / 1e8).toFixed(1)}亿`;
  if (v >= 1e4) return `${(v / 1e4).toFixed(0)}万`;
  return v.toFixed(0);
}

function fmtPaneValue(v: number): string {
  if (Math.abs(v) >= 1000) return v.toFixed(0);
  if (Math.abs(v) >= 10) return v.toFixed(1);
  return v.toFixed(2);
}

/** Shrink the text until it fits into `maxWidth`. */
function fitText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (maxWidth <= 0 || ctx.measureText(text).width <= maxWidth) return text;
  let out = text;
  while (out.length > 1 && ctx.measureText(`${out}…`).width > maxWidth) {
    out = out.slice(0, -1);
  }
  return `${out}…`;
}

/** The level line closest to the pointer, within a few pixels. */
function hitTestLevel(
  offsetY: number,
  offsetX: number,
  size: { width: number; height: number },
  view: { slice: KlineBar[]; min: number; max: number },
  levels: KlineLevelLine[],
): string | null {
  const { chartWidth, priceHeight } = computeLayout(
    size.width,
    size.height,
    levels.length,
    1,
  );
  if (offsetX < PAD.left || offsetX > PAD.left + chartWidth) return null;
  const yScale = (v: number) =>
    PAD.top + priceHeight - ((v - view.min) / (view.max - view.min)) * priceHeight;
  let best: { key: string; dist: number } | null = null;
  for (const level of levels) {
    const dist = Math.abs(yScale(level.value) - offsetY);
    if (dist <= 4 && (!best || dist < best.dist)) best = { key: level.key, dist };
  }
  return best?.key ?? null;
}

function getCssVar(name: string): string {
  if (typeof window === 'undefined') return '#000';
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || '#000';
}
