/**
 * Realtime monitor dot: double-layer ping animation. Forces the accent
 * color (never green/red) to avoid confusion with the A-share
 * up/down palette.
 */

export interface RealtimeDotProps {
  /** When false the dot is hidden (e.g. market-wide mode or not monitored). */
  active: boolean;
}

export function RealtimeDot({ active }: RealtimeDotProps) {
  if (!active) return null;
  return (
    <span
      className="realtime-dot"
      aria-label="实时监控中"
      data-testid="realtime-dot"
    >
      <span className="realtime-dot-ping" />
      <span className="realtime-dot-core" />
    </span>
  );
}
