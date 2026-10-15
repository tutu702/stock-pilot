/**
 * Top group pct bar: split visualization (bull to the right, bear to the
 * left). Uses `computeGroupPcts` as the single source of truth.
 */

import { useState } from 'react';

import type { EnrichedRow, WatchlistGroup } from '../../api/watchlist';
import {
  computeGroupPcts,
  groupMetricValue,
  type GroupPctInfo,
} from '../../lib/watchlistGroupStats';

export interface WatchlistGroupStatsBarProps {
  groups: WatchlistGroup[];
  rows: EnrichedRow[];
}

type Metric = 'mean' | 'median' | 'max' | 'min' | 'up_ratio';

export function WatchlistGroupStatsBar({ groups, rows }: WatchlistGroupStatsBarProps) {
  const [metric, setMetric] = useState<Metric>('mean');
  const stats = computeGroupPcts(rows);

  // Compute the maximum magnitude used to normalize bar widths
  const allMetrics = [...groups.map((g) => stats[g.id]), stats.all, stats.ungrouped]
    .filter((info): info is GroupPctInfo => Boolean(info && info.sampled > 0))
    .map((info) => Math.abs(groupMetricValue(info, metric)));
  const maxMag = Math.max(0.0001, ...allMetrics);

  return (
    <div className="watchlist-stats-bar" data-testid="watchlist-stats-bar">
      <div className="watchlist-stats-controls">
        <label>
          指标：
          <select
            value={metric}
            onChange={(e) => setMetric(e.target.value as Metric)}
          >
            <option value="mean">等权均值</option>
            <option value="median">中位数</option>
            <option value="max">最大</option>
            <option value="min">最小</option>
            <option value="up_ratio">上涨占比</option>
          </select>
        </label>
      </div>

      <StatsRow name="全部" info={stats.all} metric={metric} maxMag={maxMag} />
      <StatsRow name="未分组" info={stats.ungrouped} metric={metric} maxMag={maxMag} />

      {groups.map((g) => (
        <StatsRow
          key={g.id}
          name={g.name}
          info={stats[g.id]}
          metric={metric}
          maxMag={maxMag}
          color={g.color ?? undefined}
        />
      ))}
    </div>
  );
}

function StatsRow({
  name,
  info,
  metric,
  maxMag,
  color,
}: {
  name: string;
  info: GroupPctInfo | undefined;
  metric: Metric;
  maxMag: number;
  color?: string;
}) {
  const value = info ? groupMetricValue(info, metric) : 0;
  const isUpRatio = metric === 'up_ratio';
  const signed = isUpRatio ? value - 0.5 : value;
  const magnitude = Math.abs(signed);
  const half = Math.min(50, (magnitude / maxMag) * 50);
  const isUp = signed >= 0;
  const valueText =
    info && info.sampled > 0
      ? isUpRatio
        ? `${(value * 100).toFixed(1)}%`
        : `${(value * 100).toFixed(2)}%`
      : '—';

  return (
    <div className="watchlist-stats-row">
      <span
        className="watchlist-stats-name"
        style={color ? { borderLeftColor: color, borderLeftWidth: 3, paddingLeft: 6 } : undefined}
      >
        {name}
      </span>
      <div className="watchlist-stats-track">
        <div className="watchlist-stats-center" />
        <div
          className={`watchlist-stats-bar-fill ${isUp ? 'up' : 'down'}`}
          style={{
            width: `${half}%`,
            [isUp ? 'left' : 'right']: '50%',
          }}
        />
      </div>
      <span
        className={`watchlist-stats-pct ${
          info && info.sampled > 0 ? (isUp ? 'up' : 'down') : 'muted'
        }`}
      >
        {valueText}
      </span>
    </div>
  );
}
