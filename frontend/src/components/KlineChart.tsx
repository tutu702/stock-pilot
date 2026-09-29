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
 *   - Uses the A-share color rule (`up` red / `down` green) via design tokens
 *   - Renders the bar series into a fixed canvas size and re-paints on
 *     resize + data change
 *   - Emits `onRangeZoom(fromIdx, toIdx)` so callers can persist a zoom range
 *     across period switches (AC: "switching period preserves the user's
 *     zoom range when possible")
 */

import { useEffect, useMemo, useRef, useState } from 'react';

import type { KlineBar } from '../api/stocks';

import styles from './KlineChart.module.css';

export interface KlineIndicatorOverlay {
  key: 'ma5' | 'ma10' | 'ma20' | 'ma60';
  color: string;
  values: Array<number | null>;
}

interface Props {
  bars: KlineBar[];
  indicators: KlineIndicatorOverlay[];
  /** Visible range as indices into `bars`. Defaults to the full window. */
  range?: { from: number; to: number };
  onRangeChange?: (range: { from: number; to: number }) => void;
  height?: number;
}

const PAD = { top: 16, right: 56, bottom: 28, left: 8 };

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

export default function KlineChart({
  bars,
  indicators,
  range,
  onRangeChange,
  height = 360,
}: Props) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 720, height });
  const [internalRange, setInternalRange] = useState({ from: 0, to: 0 });
  const dragRef = useRef<{ startX: number; from: number; to: number } | null>(null);

  // Default the visible window to the full series on first render and
  // when the data identity flips.
  const seriesKey = `${bars.length}:${bars[0]?.ts ?? ''}:${bars[bars.length - 1]?.ts ?? ''}`;
  useEffect(() => {
    if (!bars.length) return;
    setInternalRange({ from: 0, to: bars.length - 1 });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seriesKey]);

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
      setSize({ width: Math.max(320, Math.floor(cr.width)), height });
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [height]);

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
    if (!Number.isFinite(min) || !Number.isFinite(max)) return null;
    if (min === max) {
      min -= 1;
      max += 1;
    }
    return { startIdx, endIdx, slice, min, max };
  }, [bars, effectiveRange.from, effectiveRange.to]);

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
    drawChart(ctx, size.width, size.height, view.slice, view.min, view.max, indicators);
  }, [view, size, indicators]);

  // Mouse wheel zoom: scroll = zoom around the cursor; left-drag = pan.
  function onWheel(event: React.WheelEvent<HTMLCanvasElement>) {
    if (!bars.length) return;
    event.preventDefault();
    const delta = event.deltaY > 0 ? 1.1 : 1 / 1.1;
    const cursorX = event.nativeEvent.offsetX;
    const chartWidth = size.width - PAD.left - PAD.right;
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
    if (!dragRef.current) return;
    const totalBars = dragRef.current.to - dragRef.current.from;
    const chartWidth = size.width - PAD.left - PAD.right;
    const dx = event.nativeEvent.offsetX - dragRef.current.startX;
    const barsPerPx = totalBars / chartWidth;
    const shift = Math.round(-dx * barsPerPx);
    setRange({
      from: dragRef.current.from + shift,
      to: dragRef.current.to + shift,
    });
  }

  function endDrag() {
    dragRef.current = null;
  }

  return (
    <div ref={wrapperRef} className={styles.wrapper} data-testid="kline-chart">
      <canvas
        ref={canvasRef}
        onWheel={onWheel}
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        onMouseUp={endDrag}
        onMouseLeave={endDrag}
        role="img"
        aria-label="K线图"
      />
      {view && <div className={styles.legend}>{indicators.map((i) => (
        <span key={i.key} style={{ color: i.color }}>{i.key.toUpperCase()}</span>
      ))}</div>}
    </div>
  );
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

function drawChart(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  slice: KlineBar[],
  min: number,
  max: number,
  indicators: KlineIndicatorOverlay[],
) {
  ctx.clearRect(0, 0, width, height);

  const chartWidth = width - PAD.left - PAD.right;
  const chartHeight = height - PAD.top - PAD.bottom;
  const n = slice.length;
  if (n === 0) return;
  const barWidth = chartWidth / n;
  const candleWidth = Math.max(1, barWidth * 0.6);
  const yScale = (v: number) =>
    PAD.top + chartHeight - ((v - min) / (max - min)) * chartHeight;

  const upColor = getCssVar('--up');
  const downColor = getCssVar('--down');
  const gridColor = getCssVar('--border-color');
  const labelColor = getCssVar('--body-text-muted');

  // Grid lines + price labels (5 horizontal divisions).
  ctx.strokeStyle = gridColor;
  ctx.fillStyle = labelColor;
  ctx.font = '11px var(--font-en, sans-serif)';
  ctx.lineWidth = 1;
  for (let i = 0; i <= 4; i++) {
    const y = PAD.top + (chartHeight / 4) * i;
    ctx.beginPath();
    ctx.moveTo(PAD.left, y);
    ctx.lineTo(PAD.left + chartWidth, y);
    ctx.stroke();
    const price = max - ((max - min) / 4) * i;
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

  // Indicator overlays — plot each as a polyline over the visible bars.
  // Indicator arrays are aligned with `bars` (full series), so we offset
  // by the slice's start index. Today indicators are always produced for
  // the same `slice` (see `useStockPage`), so the offset is 0 — kept
  // here so a future caller can align against the full series.
  const offsetIdx = 0;
  for (const ind of indicators) {
    ctx.strokeStyle = ind.color;
    ctx.lineWidth = 1.2;
    ctx.beginPath();
    let drawing = false;
    for (let i = 0; i < slice.length; i++) {
      const v = ind.values[offsetIdx + i];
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
}

function getCssVar(name: string): string {
  if (typeof window === 'undefined') return '#000';
  const v = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  return v || '#000';
}