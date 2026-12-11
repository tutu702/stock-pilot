/**
 * `FactorICChart` — the three charts of an inspection report (§11.1).
 *
 *   1. IC 时序   — one bar per trading day, coloured by sign.
 *   2. 分组收益  — the mean return of every factor group, per group.
 *   3. 多空净值  — the long-short NAV curve.
 *
 * ★ **红涨绿跌** (`AGENTS.md` §5): a positive value is `--up` (red), a
 *   negative one is `--down` (green). The charts never hard-code a hex —
 *   every colour comes from `tokens.css`.
 *
 * The charts are hand-rolled SVG — the project has no charting library
 * (see the note in `KlineChart.tsx`), and the data shapes here are simple
 * enough that a dependency would not pay for itself.
 */

import { useMemo } from 'react';

import { FactorGroupSeries, FactorLongShort, FactorReport } from '../../api/factors';

import styles from './FactorICChart.module.css';

interface Props {
  report: FactorReport;
}

/** The chart's drawing box — the SVG scales to the container width. */
const VIEW_W = 640;
const VIEW_H = 180;
const PAD_L = 44;
const PAD_R = 12;
const PAD_T = 12;
const PAD_B = 24;

/** Format a number with a fixed number of decimals. */
function fmt(value: number, digits = 3): string {
  if (!Number.isFinite(value)) return '—';
  return value.toFixed(digits);
}

/** Format a fraction as a signed percentage. */
function fmtPct(value: number): string {
  if (!Number.isFinite(value)) return '—';
  return `${(value * 100).toFixed(2)}%`;
}

/** The sign class — red for positive, green for negative. */
function signClass(value: number): string {
  if (value > 0) return styles.up;
  if (value < 0) return styles.down;
  return styles.flat;
}

export default function FactorICChart({ report }: Props) {
  const icPoints = report.ic.series ?? [];
  const groups = report.groups ?? [];

  return (
    <div className={styles.wrap} data-testid="factor-ic-chart">
      <IcSeriesChart points={icPoints.map((p) => ({ x: p.date, y: p.ic }))} />
      <GroupReturnChart groups={groups} />
      {report.long_short ? <LongShortChart longShort={report.long_short} /> : null}
    </div>
  );
}

// ---------------------------------------------------------------------------
// 1 — the IC time series
// ---------------------------------------------------------------------------

/** One day of the IC series. */
interface IcPoint {
  x: string;
  y: number;
}

function IcSeriesChart({ points }: { points: IcPoint[] }) {
  const { bars, zeroY, maxAbs, first, last } = useMemo(() => {
    if (points.length === 0) {
      return {
        bars: [] as Array<{ x: number; y: number; w: number; v: number }>,
        zeroY: 0,
        maxAbs: 1,
        first: '',
        last: '',
      };
    }
    const maxAbs = Math.max(...points.map((p) => Math.abs(p.y)), 0.01);
    const innerW = VIEW_W - PAD_L - PAD_R;
    const innerH = VIEW_H - PAD_T - PAD_B;
    const zeroY = PAD_T + innerH / 2;
    const slot = innerW / points.length;
    const barW = Math.max(1, Math.min(slot * 0.7, 12));
    const bars = points.map((p, i) => {
      const h = (Math.abs(p.y) / maxAbs) * (innerH / 2);
      return {
        x: PAD_L + slot * i + (slot - barW) / 2,
        y: p.y >= 0 ? zeroY - h : zeroY,
        w: barW,
        v: p.y,
      };
    });
    return {
      bars,
      zeroY,
      maxAbs,
      first: points[0].x,
      last: points[points.length - 1].x,
    };
  }, [points]);

  if (points.length === 0) {
    return (
      <section className={styles.panel}>
        <h3 className={styles.title}>IC 时序</h3>
        <p className={styles.empty}>这个区间没有算出任何一天的 IC。</p>
      </section>
    );
  }

  return (
    <section className={styles.panel}>
      <h3 className={styles.title}>
        IC 时序 <span className={styles.subtitle}>{points.length} 个交易日</span>
      </h3>
      <svg
        viewBox={`0 0 ${VIEW_W} ${VIEW_H}`}
        className={styles.chart}
        role="img"
        aria-label="因子 IC 时序"
        data-testid="ic-series-chart"
      >
        <line
          x1={PAD_L}
          y1={zeroY}
          x2={VIEW_W - PAD_R}
          y2={zeroY}
          className={styles.zeroLine}
        />
        <text x={PAD_L - 6} y={PAD_T + 8} className={styles.axisLabel} textAnchor="end">
          {fmt(maxAbs)}
        </text>
        <text x={PAD_L - 6} y={zeroY + 4} className={styles.axisLabel} textAnchor="end">
          0
        </text>
        <text x={PAD_L - 6} y={VIEW_H - PAD_B + 4} className={styles.axisLabel} textAnchor="end">
          -{fmt(maxAbs)}
        </text>
        {bars.map((b, i) => (
          <rect
            key={i}
            x={b.x}
            y={b.y}
            width={b.w}
            height={Math.max(1, Math.abs(zeroY - b.y))}
            className={signClass(b.v)}
          />
        ))}
        <text x={PAD_L} y={VIEW_H - 6} className={styles.axisLabel}>
          {first}
        </text>
        <text x={VIEW_W - PAD_R} y={VIEW_H - 6} className={styles.axisLabel} textAnchor="end">
          {last}
        </text>
      </svg>
      <p className={styles.caption}>
        逐日截面 Rank IC。柱子为正（红）代表「因子值大的标的当日涨得好」。
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// 2 — the per-group return
// ---------------------------------------------------------------------------

function GroupReturnChart({ groups }: { groups: FactorGroupSeries[] }) {
  const stats = useMemo(
    () =>
      groups.map((g) => {
        const rets = g.returns ?? [];
        const mean = rets.length ? rets.reduce((a, b) => a + b, 0) / rets.length : 0;
        return { group: g.group, mean, periods: rets.length };
      }),
    [groups],
  );

  if (stats.length === 0) {
    return null;
  }

  const maxAbs = Math.max(...stats.map((s) => Math.abs(s.mean)), 0.0001);
  const innerW = VIEW_W - PAD_L - PAD_R;
  const innerH = VIEW_H - PAD_T - PAD_B;
  const zeroY = PAD_T + innerH / 2;
  const slot = innerW / stats.length;
  const barW = Math.min(slot * 0.5, 48);

  return (
    <section className={styles.panel}>
      <h3 className={styles.title}>分组平均收益</h3>
      <svg
        viewBox={`0 0 ${VIEW_W} ${VIEW_H}`}
        className={styles.chart}
        role="img"
        aria-label="因子分组平均收益"
        data-testid="group-return-chart"
      >
        <line
          x1={PAD_L}
          y1={zeroY}
          x2={VIEW_W - PAD_R}
          y2={zeroY}
          className={styles.zeroLine}
        />
        <text x={PAD_L - 6} y={PAD_T + 8} className={styles.axisLabel} textAnchor="end">
          {fmtPct(maxAbs)}
        </text>
        <text x={PAD_L - 6} y={zeroY + 4} className={styles.axisLabel} textAnchor="end">
          0
        </text>
        <text x={PAD_L - 6} y={VIEW_H - PAD_B + 4} className={styles.axisLabel} textAnchor="end">
          -{fmtPct(maxAbs)}
        </text>
        {stats.map((s, i) => {
          const h = (Math.abs(s.mean) / maxAbs) * (innerH / 2);
          return (
            <g key={s.group}>
              <rect
                x={PAD_L + slot * i + (slot - barW) / 2}
                y={s.mean >= 0 ? zeroY - h : zeroY}
                width={barW}
                height={Math.max(1, h)}
                className={signClass(s.mean)}
              />
              <text
                x={PAD_L + slot * i + slot / 2}
                y={VIEW_H - 8}
                className={styles.axisLabel}
                textAnchor="middle"
              >
                G{s.group}
              </text>
            </g>
          );
        })}
      </svg>
      <p className={styles.caption}>
        G1 是因子值最低的一组，G{stats.length} 最高。**单调递增**（G{stats.length}{' '}
        最好）才说明因子有区分度。
      </p>
    </section>
  );
}

// ---------------------------------------------------------------------------
// 3 — the long-short NAV
// ---------------------------------------------------------------------------

function LongShortChart({ longShort }: { longShort: FactorLongShort }) {
  const path = useMemo(() => {
    const nav = longShort.nav ?? [];
    if (nav.length < 2) return { line: '', last: null as number | null };
    const min = Math.min(...nav);
    const max = Math.max(...nav);
    const span = max - min || 1;
    const innerW = VIEW_W - PAD_L - PAD_R;
    const innerH = VIEW_H - PAD_T - PAD_B;
    const sx = (i: number) => PAD_L + (i / (nav.length - 1)) * innerW;
    const sy = (v: number) => PAD_T + innerH - ((v - min) / span) * innerH;
    const line = nav
      .map((v, i) => `${i === 0 ? 'M' : 'L'}${sx(i).toFixed(2)},${sy(v).toFixed(2)}`)
      .join(' ');
    return { line, last: nav[nav.length - 1] };
  }, [longShort]);

  if (!path.line) {
    return null;
  }

  const up = (path.last ?? 1) >= 1;

  return (
    <section className={styles.panel}>
      <h3 className={styles.title}>
        多空组合净值 <span className={styles.warning}>理论组合 · 不可做空</span>
      </h3>
      <svg
        viewBox={`0 0 ${VIEW_W} ${VIEW_H}`}
        className={styles.chart}
        role="img"
        aria-label="多空组合净值曲线"
        data-testid="long-short-chart"
      >
        <path d={path.line} className={up ? styles.navUp : styles.navDown} />
      </svg>
      <p className={styles.caption}>
        总收益 {fmtPct(longShort.total_return)} · 年化 {fmtPct(longShort.annual_return)} ·
        最大回撤 {fmtPct(longShort.max_drawdown)} · 夏普 {fmt(longShort.sharpe, 2)}
      </p>
      <p className={styles.caution}>
        A 股个人不可融券做空，这条净值是**理论组合**，不代表可实现的收益。
      </p>
    </section>
  );
}
