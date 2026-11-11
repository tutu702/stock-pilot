/**
 * `KeyLevelsPanel` — the 关键价位分析 view of the stock page.
 *
 * Layout (mirrors the reference project):
 *
 *   ┌ 关键价位分析 ─────────── 250 个交易日 · 当前价 38.59 ──┐
 *   │ [成交密集区 3][枢轴点 3][前高前低 8][布林带 3]…  档位 1 2 3 │
 *   │ ┌──────── 日 K + 价位水平线 + 成交量副图 ────────────┐ │
 *   │ └──────────────────────────────────────────────────┘ │
 *   ├ 当前价 38.59 ─────────────────────────────────────────┤
 *   │ 压力位 ↑                    │ 支撑位 ↓                  │
 *   │ 压力位 R1  39.67 +2.8%      │ 支撑位 S1  37.50 -2.8%     │
 *   └───────────────────────────────────────────────────────┘
 *
 * The eleven groups are toggles: switching a group on shows its levels
 * on the chart and its rows in the panel. The pivot group has an extra
 * tier selector (档位) because P/R1/S1 and R2/S2/R3/S3 would otherwise
 * clutter the chart.
 */

import { useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';

import type { LevelType, PriceLevel } from '../../api/stocks';
import { stocksApi } from '../../api/stocks';
import {
  DEFAULT_LEVEL_TYPES,
  LEVEL_GROUPS,
  fmtDistance,
  groupCount,
  levelGroup,
  levelKey,
  resolveColor,
  splitBySide,
  strengthColor,
  visibleLevels,
  type PivotRank,
} from '../../lib/levels';
import KlineChart, { type KlineIndicatorOverlay, type KlineLevelLine } from '../KlineChart';

import DateRangePicker, { type DateRange } from './DateRangePicker';
import styles from './KeyLevelsPanel.module.css';

/** Groups that are drawn as curves instead of horizontal lines. */
const CURVE_GROUPS: LevelType[] = ['boll', 'keltner_s', 'keltner_m', 'keltner_l', 'atr_stop'];

/** The band curves, each bound to the group that switches it on. */
const CURVE_DEFS: Array<{
  key: string;
  group: LevelType;
  label: string;
  color: string;
  dashed?: boolean;
}> = [
  { key: 'boll_upper', group: 'boll', label: '布林上轨', color: 'var(--level-boll)', dashed: true },
  { key: 'boll_lower', group: 'boll', label: '布林下轨', color: 'var(--level-boll)', dashed: true },
  { key: 'boll_mid', group: 'boll', label: '布林中轨', color: 'var(--level-sr)' },
  { key: 'keltner_s_upper', group: 'keltner_s', label: 'Keltner短上', color: 'var(--level-keltner-s)', dashed: true },
  { key: 'keltner_s_lower', group: 'keltner_s', label: 'Keltner短下', color: 'var(--level-keltner-s)', dashed: true },
  { key: 'keltner_m_upper', group: 'keltner_m', label: 'Keltner中上', color: 'var(--level-keltner-m)', dashed: true },
  { key: 'keltner_m_lower', group: 'keltner_m', label: 'Keltner中下', color: 'var(--level-keltner-m)', dashed: true },
  { key: 'keltner_l_upper', group: 'keltner_l', label: 'Keltner长上', color: 'var(--level-keltner-l)', dashed: true },
  { key: 'keltner_l_lower', group: 'keltner_l', label: 'Keltner长下', color: 'var(--level-keltner-l)', dashed: true },
  { key: 'atr_stop', group: 'atr_stop', label: 'ATR下轨', color: 'var(--level-atr-stop)', dashed: true },
  { key: 'atr_tp', group: 'atr_stop', label: 'ATR上轨', color: 'var(--level-atr-stop)', dashed: true },
];

/** Trading days the analysis window covers when an explicit range is set. */
const LEVEL_DAYS = 250;

/** Trading days the analysis covers when the window is "all". */
const LEVEL_DAYS_ALL = 500;

export default function KeyLevelsPanel({
  code,
  close,
  range,
  onRangeChange,
}: {
  code: string;
  /** Live price — falls back to the last close of the analysis window. */
  close?: number;
  /** The window shared with the quote window. */
  range: DateRange;
  onRangeChange: (range: DateRange) => void;
}) {
  const [active, setActive] = useState<Set<LevelType>>(new Set(DEFAULT_LEVEL_TYPES));
  const [pivotRank, setPivotRank] = useState<PivotRank>(1);
  const [hovered, setHovered] = useState<string | null>(null);

  // An explicit range wins; "all" analyses the whole history so the
  // levels cover the same window as the chart.
  const levelDays = range.from || range.to ? LEVEL_DAYS : LEVEL_DAYS_ALL;

  const levelsQ = useQuery({
    queryKey: ['stocks', code, 'levels', levelDays, range.from, range.to],
    queryFn: () =>
      stocksApi.levels(code, {
        days: levelDays,
        from: range.from || undefined,
        to: range.to || undefined,
      }),
    enabled: Boolean(code),
    staleTime: 60_000,
  });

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
  const levelData = levelsQ.data?.levels ?? {};
  const current = close ?? levelsQ.data?.close ?? undefined;

  const shown = useMemo(
    () => visibleLevels(levelData, active, pivotRank),
    [levelData, active, pivotRank],
  );

  // The band curves are aligned to the chart's bars by trading date.
  const overlays = useMemo<KlineIndicatorOverlay[]>(() => {
    const data = levelsQ.data;
    if (!data) return [];
    const series = data.series;
    const source: Record<string, Array<number | null> | undefined> = {
      boll_upper: series.boll?.upper,
      boll_lower: series.boll?.lower,
      boll_mid: series.boll?.mid,
      keltner_s_upper: series.keltner_s?.upper,
      keltner_s_lower: series.keltner_s?.lower,
      keltner_m_upper: series.keltner_m?.upper,
      keltner_m_lower: series.keltner_m?.lower,
      keltner_l_upper: series.keltner_l?.upper,
      keltner_l_lower: series.keltner_l?.lower,
      atr_stop: series.atr?.stop_loss,
      atr_tp: series.atr?.take_profit,
    };
    const out: KlineIndicatorOverlay[] = [];
    for (const def of CURVE_DEFS) {
      if (!active.has(def.group)) continue;
      const values = source[def.key];
      if (!values) continue;
      out.push({
        key: def.key,
        color: resolveColor(def.color),
        dashed: def.dashed,
        label: def.label,
        values: alignToBars(values, data.dates, bars),
      });
    }
    return out;
  }, [levelsQ.data, active, bars]);

  // Horizontal lines — the band groups are drawn as curves instead.
  const levelLines = useMemo<KlineLevelLine[]>(
    () =>
      shown
        .filter((level) => !CURVE_GROUPS.includes(level.type))
        .map((level) => {
          const group = levelGroup(level.type);
          return {
            key: levelKey(level),
            value: level.value,
            label: level.label,
            color: strengthColor(level.strength, resolveColor(group?.color ?? 'var(--level-round)')),
          };
        }),
    [shown],
  );

  const split = useMemo(() => splitBySide(shown), [shown]);

  function toggle(type: LevelType) {
    setActive((prev) => {
      const next = new Set(prev);
      if (next.has(type)) next.delete(type);
      else next.add(type);
      return next;
    });
  }

  if (levelsQ.isLoading || klineQ.isLoading) {
    return <div className={styles.placeholder}>加载关键价位…</div>;
  }
  if (levelsQ.isError) {
    return (
      <div className={styles.errorInline}>
        <span>关键价位加载失败</span>
        <button type="button" onClick={() => levelsQ.refetch()}>重试</button>
      </div>
    );
  }
  if (!bars.length) {
    return <div className={styles.placeholder}>暂无日 K 数据</div>;
  }

  return (
    <div className={styles.panel} data-testid="key-levels-panel">
      <div className={styles.header}>
        <span className={styles.title}>关键价位分析</span>
        <DateRangePicker
          value={range}
          onChange={onRangeChange}
          min={bars[0]?.ts}
          tradingDays={levelsQ.data?.dates.length ?? bars.length}
        />
        <span className={styles.meta}>
          当前价{' '}
          <strong className={styles.currentPrice}>{current?.toFixed(2) ?? '—'}</strong>
        </span>
      </div>

      <div className={styles.toolbar} role="group" aria-label="关键价位分组">
        {LEVEL_GROUPS.map((group) => {
          const count = groupCount(levelData, group.key, pivotRank);
          const on = active.has(group.key);
          return (
            <button
              key={group.key}
              type="button"
              onClick={() => toggle(group.key)}
              disabled={count === 0}
              aria-pressed={on}
              className={`${styles.groupBtn} ${on ? styles.groupBtnOn : ''}`}
              style={on ? { borderColor: `${group.color}66`, backgroundColor: `${group.color}14` } : undefined}
              title={`${group.label}（${count} 个）`}
              data-testid={`level-group-${group.key}`}
            >
              <span className={styles.dot} style={{ backgroundColor: on ? group.color : 'var(--color-n-300)' }} />
              {group.label}
              <span className={styles.count}>{count}</span>
            </button>
          );
        })}

        {active.has('pivot') && (levelData.pivot?.length ?? 0) > 0 && (
          <div className={styles.rankBox}>
            <span className={styles.rankLabel}>档位</span>
            {([1, 2, 3] as PivotRank[]).map((r) => (
              <button
                key={r}
                type="button"
                onClick={() => setPivotRank(r)}
                aria-pressed={pivotRank === r}
                className={`${styles.rankBtn} ${pivotRank === r ? styles.rankBtnOn : ''}`}
                title={r === 1 ? 'P + R1/S1' : r === 2 ? '到 R2/S2' : '全档 R3/S3'}
              >
                {r}
              </button>
            ))}
          </div>
        )}
      </div>

      <KlineChart
        bars={bars}
        indicators={overlays}
        levels={levelLines}
        panes={['volume']}
        visibleBars={bars.length}
        hoveredLevel={hovered}
        onLevelHover={setHovered}
        height={420}
      />

      <OverviewPanel
        split={split}
        current={current}
        hovered={hovered}
        onHover={setHovered}
      />
    </div>
  );
}

function OverviewPanel({
  split,
  current,
  hovered,
  onHover,
}: {
  split: ReturnType<typeof splitBySide>;
  current?: number;
  hovered: string | null;
  onHover: (key: string | null) => void;
}) {
  if (!split.resistances.length && !split.supports.length && !split.neutrals.length) {
    return null;
  }

  return (
    <div className={styles.overview} data-testid="key-levels-overview">
      <div className={styles.overviewHead}>
        <span>当前价</span>
        <strong>{current?.toFixed(2) ?? '—'}</strong>
      </div>
      <div className={styles.overviewCols}>
        {split.resistances.length > 0 && (
          <div className={styles.overviewCol}>
            <div className={`${styles.overviewTitle} ${styles.resistanceTitle}`}>压力位 ↑</div>
            {/* Highest first — the nearest resistance sits at the bottom. */}
            {[...split.resistances].reverse().map((l) => (
              <LevelRow key={levelKey(l)} level={l} current={current} hovered={hovered} onHover={onHover} />
            ))}
          </div>
        )}
        <div className={styles.overviewCol}>
          {split.supports.length > 0 && (
            <>
              <div className={`${styles.overviewTitle} ${styles.supportTitle}`}>支撑位 ↓</div>
              {split.supports.map((l) => (
                <LevelRow key={levelKey(l)} level={l} current={current} hovered={hovered} onHover={onHover} />
              ))}
            </>
          )}
          {split.neutrals.length > 0 && (
            <div className={styles.neutralBlock}>
              {split.supports.length === 0 && <div className={styles.overviewTitle}>枢轴位</div>}
              {split.neutrals.map((l) => (
                <LevelRow key={levelKey(l)} level={l} current={current} hovered={hovered} onHover={onHover} />
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function LevelRow({
  level,
  current,
  hovered,
  onHover,
}: {
  level: PriceLevel;
  current?: number;
  hovered: string | null;
  onHover: (key: string | null) => void;
}) {
  const group = levelGroup(level.type);
  const key = levelKey(level);
  const hit = hovered === key;
  return (
    <div
      className={`${styles.levelRow} ${hit ? styles.levelRowOn : ''}`}
      onMouseEnter={() => onHover(key)}
      onMouseLeave={() => onHover(null)}
      data-testid={`level-row-${key}`}
    >
      <span className={styles.dot} style={{ backgroundColor: group?.color ?? '#64748b' }} />
      <span className={styles.levelLabel}>{level.label}</span>
      <span className={styles.levelValue}>{level.value.toFixed(2)}</span>
      <span className={styles.levelDist}>{fmtDistance(level.value, current ?? 0)}</span>
    </div>
  );
}

/**
 * Align a series sampled on `seriesDates` to the chart's bars.
 *
 * The analysis window and the chart window can differ, so the values are
 * matched by trading date; bars outside the window get `null`.
 */
export function alignToBars(
  values: Array<number | null>,
  seriesDates: string[],
  bars: Array<{ ts: string }>,
): Array<number | null> {
  if (!seriesDates.length) return bars.map(() => null);
  const index = new Map(seriesDates.map((d, i) => [d, i]));
  return bars.map((bar) => {
    const i = index.get(bar.ts);
    return i === undefined ? null : values[i] ?? null;
  });
}
