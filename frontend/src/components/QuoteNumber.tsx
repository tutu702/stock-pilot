/**
 * `QuoteNumber` — atomic price / change renderer that follows the A-share
 * color rule (red ↑, green ↓) without forcing every caller to wire the
 * same CSS classes. Used by Market (P05), Watchlist (P06), Stock (P07).
 *
 *   <QuoteNumber value={1680} change={152} changePct={9.95} />
 *
 * The `mode` prop picks what to render:
 *   - 'price'       — color by `change` (sign) → e.g. "1680.00"
 *   - 'change'      — color by value sign → e.g. "+152.00"
 *   - 'change-pct'  — color by value sign, suffixed with "%" → e.g. "+9.95%"
 *   - 'flat'        — always neutral grey (for `volume`, `amount`, etc.)
 */

import styles from './QuoteNumber.module.css';

type Mode = 'price' | 'change' | 'change-pct' | 'flat';

interface Props {
  value: number | null | undefined;
  /** When mode === 'price', used to pick the color. Ignored otherwise. */
  change?: number | null | undefined;
  mode?: Mode;
  /** Override the prefix shown on positive values; default "+" / "−". */
  precision?: number;
  className?: string;
}

export function QuoteNumber({
  value,
  change,
  mode = 'flat',
  precision = 2,
  className,
}: Props) {
  if (value === null || value === undefined || Number.isNaN(value)) {
    return <span className={className}>—</span>;
  }
  const sign = value < 0 ? -1 : value > 0 ? 1 : 0;
  const tone =
    mode === 'flat'
      ? styles.neutral
      : sign > 0
        ? styles.up
        : sign < 0
          ? styles.down
          : styles.flat;
  const formatted = formatNumber(value, mode, precision, change);
  return (
    <span className={`${tone} ${className ?? ''}`} data-tone={toneClass(tone)}>
      {formatted}
    </span>
  );
}

function formatNumber(
  value: number,
  mode: Mode,
  precision: number,
  change?: number | null,
): string {
  const abs = Math.abs(value);
  const fixed = abs.toFixed(precision);
  if (mode === 'change' || mode === 'change-pct') {
    const sign = value > 0 ? '+' : value < 0 ? '−' : '';
    const suffix = mode === 'change-pct' ? '%' : '';
    return `${sign}${fixed}${suffix}`;
  }
  // 'price' and 'flat' — show the number verbatim, but still with sign for 'price'
  // when `change` flipped the sign (so the user sees "-1.23" in red for a down day).
  if (mode === 'price' && typeof change === 'number' && change < 0 && value > 0) {
    return `+${fixed}`;
  }
  return fixed;
}

function toneClass(tone: string): 'up' | 'down' | 'flat' | 'neutral' {
  if (tone.includes('up')) return 'up';
  if (tone.includes('down')) return 'down';
  if (tone.includes('flat')) return 'flat';
  return 'neutral';
}