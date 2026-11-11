/**
 * `DateRangePicker` — the window selector at the top of the quote window.
 *
 * Two date inputs plus the usual range shortcuts. The range is shared by
 * the daily K chart and the key level analysis, so both views always show
 * the same window.
 *
 * An empty `from` / `to` means "open ended" — the chart then falls back
 * to the data it has.
 */

import { useMemo } from 'react';

import styles from './DateRangePicker.module.css';

export interface DateRange {
  /** `YYYY-MM-DD` — empty means the earliest bar. */
  from: string;
  /** `YYYY-MM-DD` — empty means the latest bar. */
  to: string;
}

/** The range shortcuts, in days back from today. */
const SHORTCUTS: Array<{ label: string; days: number | 'all' }> = [
  { label: '近1月', days: 30 },
  { label: '近3月', days: 90 },
  { label: '近6月', days: 180 },
  { label: '近1年', days: 365 },
  { label: '全部', days: 'all' },
];

function isoDate(date: Date): string {
  const y = date.getFullYear();
  const m = String(date.getMonth() + 1).padStart(2, '0');
  const d = String(date.getDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

function daysAgo(days: number): string {
  const date = new Date();
  date.setDate(date.getDate() - days);
  return isoDate(date);
}

interface Props {
  value: DateRange;
  onChange: (range: DateRange) => void;
  /** Earliest selectable date — bars before it don't exist. */
  min?: string;
  /** Latest selectable date — defaults to today. */
  max?: string;
  /** How many trading days the current window holds. */
  tradingDays?: number;
}

export default function DateRangePicker({
  value,
  onChange,
  min,
  max,
  tradingDays,
}: Props) {
  const today = useMemo(() => isoDate(new Date()), []);
  const upper = max ?? today;

  /** The shortcut that matches the current range, if any. */
  const activeShortcut = useMemo(() => {
    // An open start means the whole history — the 全部 shortcut.
    if (!value.from) return '全部';
    return (
      SHORTCUTS.find((s) => s.days !== 'all' && daysAgo(s.days) === value.from)?.label ?? null
    );
  }, [value.from]);

  return (
    <div className={styles.picker} data-testid="date-range-picker">
      <span className={styles.label}>区间</span>
      <input
        type="date"
        className={styles.input}
        value={value.from}
        min={min}
        max={value.to || upper}
        onChange={(e) => onChange({ ...value, from: e.target.value })}
        aria-label="开始日期"
        data-testid="date-from"
      />
      <span className={styles.sep}>—</span>
      <input
        type="date"
        className={styles.input}
        value={value.to}
        min={value.from || min}
        max={upper}
        onChange={(e) => onChange({ ...value, to: e.target.value })}
        aria-label="结束日期"
        data-testid="date-to"
      />
      <div className={styles.shortcuts}>
        {SHORTCUTS.map((s) => (
          <button
            key={s.label}
            type="button"
            className={`${styles.shortcut} ${
              activeShortcut === s.label ? styles.shortcutOn : ''
            }`}
            aria-pressed={activeShortcut === s.label}
            onClick={() =>
              onChange({
                from: s.days === 'all' ? '' : daysAgo(s.days),
                to: '',
              })
            }
          >
            {s.label}
          </button>
        ))}
      </div>
      {tradingDays !== undefined && (
        <span className={styles.count} data-testid="range-days">
          {tradingDays} 个交易日
        </span>
      )}
    </div>
  );
}
