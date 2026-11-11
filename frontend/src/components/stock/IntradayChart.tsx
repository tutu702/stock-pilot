/**
 * `IntradayChart` — the 分时 (minute) chart.
 *
 * The classic A-share layout: the price line over the whole session with
 * the average price (VWAP) line underneath, the previous close as the
 * zero line in the middle of the pane, and the volume bars at the bottom.
 *
 * The x axis is the full trading day (240 minute slots — 09:30-11:30 and
 * 13:00-15:00), so a half-day session still draws from the left edge and
 * the morning/afternoon split stays visible.
 *
 * Hand-drawn SVG rather than a charting library — the frontend has no
 * chart dependency and this chart needs one line, one area and a volume
 * strip.
 */

import { useMemo, useState } from 'react';

import type { IntradayPoint } from '../../api/stocks';

import styles from './IntradayChart.module.css';

/** Minute slots of one trading day. */
const SLOTS = 240;

/** Session boundaries in minutes from midnight. */
const MORNING_START = 9 * 60 + 30;
const MORNING_END = 11 * 60 + 30;
const AFTERNOON_END = 15 * 60;

const PAD = { top: 10, right: 52, bottom: 20, left: 8 };
const VOLUME_RATIO = 0.22;

/** The slot index of a `HH:MM` timestamp. */
export function slotOf(ts: string): number {
  const hhmm = ts.slice(11, 16);
  const [h, m] = hhmm.split(':').map(Number);
  const minutes = h * 60 + m;
  if (minutes <= MORNING_END) return minutes - MORNING_START;
  return SLOTS - (AFTERNOON_END - minutes);
}

function fmtTime(ts: string): string {
  return ts.slice(11, 16);
}

function fmtPct(value: number, base: number): string {
  if (!base) return '';
  const pct = ((value - base) / base) * 100;
  return `${pct >= 0 ? '+' : ''}${pct.toFixed(2)}%`;
}

interface Props {
  points: IntradayPoint[];
  /** Previous close — the zero line of the chart. */
  prevClose?: number;
  height?: number;
  /** Label shown above the chart (the trading day). */
  caption?: string;
}

export default function IntradayChart({
  points,
  prevClose,
  height = 320,
  caption,
}: Props) {
  const [hoverIndex, setHoverIndex] = useState<number | null>(null);

  const model = useMemo(() => {
    if (!points.length) return null;
    const base = prevClose ?? points[0].price;
    const prices = points.map((p) => p.price);
    const avg = points.map((p) => p.avg_price);
    const maxDev = Math.max(
      ...prices.map((p) => Math.abs(p - base)),
      ...avg.map((p) => Math.abs(p - base)),
      base * 0.005,
    );
    const span = maxDev * 1.15;
    const maxVolume = points.reduce((m, p) => Math.max(m, p.volume), 0) || 1;
    return { base, prices, avg, span, maxVolume };
  }, [points, prevClose]);

  if (!model || !points.length) {
    return <div className={styles.placeholder}>暂无分时数据</div>;
  }

  const width = 640;
  const chartWidth = width - PAD.left - PAD.right;
  const totalHeight = height - PAD.top - PAD.bottom;
  const volHeight = Math.round(totalHeight * VOLUME_RATIO);
  const priceHeight = totalHeight - volHeight - 6;
  const volTop = PAD.top + priceHeight + 6;

  const x = (slot: number) => PAD.left + (chartWidth * slot) / SLOTS;
  const y = (price: number) =>
    PAD.top + priceHeight / 2 - ((price - model.base) / model.span) * (priceHeight / 2);

  const pricePath = points
    .map((p, i) => `${i === 0 ? 'M' : 'L'}${x(slotOf(p.ts)).toFixed(1)},${y(p.price).toFixed(1)}`)
    .join(' ');
  const avgPath = points
    .map((p, i) => `${i === 0 ? 'M' : 'L'}${x(slotOf(p.ts)).toFixed(1)},${y(p.avg_price).toFixed(1)}`)
    .join(' ');

  const last = points[points.length - 1];
  const up = last.price >= model.base;
  const lineColor = up ? 'var(--up)' : 'var(--down)';

  const hovered = hoverIndex !== null ? points[hoverIndex] : null;
  const shown = hovered ?? last;

  // Volume bars — one per minute slot.
  const volumeBars = points.map((p) => {
    const slot = slotOf(p.ts);
    const h = (p.volume / model.maxVolume) * (volHeight - 2);
    return (
      <rect
        key={p.ts}
        x={x(slot) - 1}
        y={volTop + volHeight - h}
        width={2}
        height={h}
        fill={p.price >= model.base ? 'var(--up)' : 'var(--down)'}
        opacity={0.5}
      />
    );
  });

  return (
    <div className={styles.wrap} data-testid="intraday-chart">
      {caption && <div className={styles.caption}>{caption}</div>}
      <div className={styles.readout}>
        <span className={styles.price} style={{ color: lineColor }}>
          {shown.price.toFixed(2)}
        </span>
        <span className={styles.change} style={{ color: lineColor }}>
          {fmtPct(shown.price, model.base)}
        </span>
        <span className={styles.avg}>
          均价 {shown.avg_price.toFixed(2)}
        </span>
        {hovered && <span className={styles.time}>{fmtTime(hovered.ts)}</span>}
      </div>
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className={styles.svg}
        role="img"
        aria-label="分时图"
        onMouseLeave={() => setHoverIndex(null)}
        onMouseMove={(e) => {
          const rect = e.currentTarget.getBoundingClientRect();
          const px = ((e.clientX - rect.left) / rect.width) * width;
          const slot = Math.round(((px - PAD.left) / chartWidth) * SLOTS);
          const clamped = Math.max(0, Math.min(SLOTS - 1, slot));
          // Find the closest point in that slot.
          let best: number | null = null;
          let bestDist = Infinity;
          points.forEach((p, i) => {
            const dist = Math.abs(slotOf(p.ts) - clamped);
            if (dist < bestDist) {
              bestDist = dist;
              best = i;
            }
          });
          setHoverIndex(bestDist <= 3 ? best : null);
        }}
      >
        {/* Horizontal grid + the zero line (previous close). */}
        {[0, 0.25, 0.5, 0.75, 1].map((r) => {
          const gy = PAD.top + priceHeight * r;
          const isBase = Math.abs(r - 0.5) < 0.01;
          return (
            <g key={r}>
              <line
                x1={PAD.left}
                x2={PAD.left + chartWidth}
                y1={gy}
                y2={gy}
                stroke="var(--border-color)"
                strokeDasharray={isBase ? '4 3' : undefined}
              />
              <text
                x={PAD.left + chartWidth + 4}
                y={gy + 3}
                className={styles.axisLabel}
              >
                {((model.base + model.span - (model.span * 2 * r)) / model.base * 100).toFixed(2)}%
              </text>
            </g>
          );
        })}

        {/* Price area + lines. */}
        <path
          d={`${pricePath} L${x(slotOf(last.ts)).toFixed(1)},${(PAD.top + priceHeight).toFixed(1)} L${x(slotOf(points[0].ts)).toFixed(1)},${(PAD.top + priceHeight).toFixed(1)} Z`}
          fill={lineColor}
          opacity={0.1}
        />
        <path d={pricePath} fill="none" stroke={lineColor} strokeWidth={1.4} />
        <path d={avgPath} fill="none" stroke="var(--color-warning)" strokeWidth={1} />

        {/* Crosshair. */}
        {hovered && (
          <line
            x1={x(slotOf(hovered.ts))}
            x2={x(slotOf(hovered.ts))}
            y1={PAD.top}
            y2={PAD.top + priceHeight}
            stroke="var(--body-text-muted)"
            strokeDasharray="3 3"
          />
        )}

        {/* Volume strip. */}
        <line
          x1={PAD.left}
          x2={PAD.left + chartWidth}
          y1={volTop + volHeight}
          y2={volTop + volHeight}
          stroke="var(--border-color)"
        />
        {volumeBars}

        {/* Time axis. */}
        {[
          { label: '09:30', slot: 0 },
          { label: '10:30', slot: 60 },
          { label: '11:30/13:00', slot: 120 },
          { label: '14:00', slot: 180 },
          { label: '15:00', slot: 240 },
        ].map((t) => (
          <text
            key={t.label}
            x={x(t.slot)}
            y={height - 6}
            className={styles.axisLabel}
            textAnchor={t.slot === 0 ? 'start' : t.slot === 240 ? 'end' : 'middle'}
          >
            {t.label}
          </text>
        ))}
      </svg>
    </div>
  );
}
