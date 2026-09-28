/**
 * useCountdown — 60-second cooldown hook for "send verification code"
 * buttons. Mirrors the backend's `1 / min / email` rate limit; if a
 * user presses the button the server will accept it once and lock the
 * next send for a minute. We mirror that window on the client so the
 * UI gives immediate feedback.
 *
 * Persists the remaining seconds across reloads via localStorage under
 * the key `stock-pilot.countdown.{scope}` so a hard refresh doesn't
 * reset the timer (annoying UX).
 */

import { useCallback, useEffect, useRef, useState } from 'react';

const STORAGE_PREFIX = 'stock-pilot.countdown.';

interface CountdownOptions {
  /** Seconds to count down from. Defaults to 60 (PRD §5.1.1). */
  seconds?: number;
  /** Stable per-form scope (e.g. "register", "forgot"). */
  scope: string;
}

function readRemaining(scope: string, fallback: number): number {
  if (typeof window === 'undefined') return 0;
  const raw = window.localStorage.getItem(STORAGE_PREFIX + scope);
  if (!raw) return 0;
  const expiresAt = Number(raw);
  if (!Number.isFinite(expiresAt)) return 0;
  const remaining = Math.ceil((expiresAt - Date.now()) / 1000);
  return remaining > 0 ? Math.min(remaining, fallback) : 0;
}

function writeRemaining(scope: string, seconds: number) {
  if (typeof window === 'undefined') return;
  if (seconds <= 0) {
    window.localStorage.removeItem(STORAGE_PREFIX + scope);
    return;
  }
  window.localStorage.setItem(
    STORAGE_PREFIX + scope,
    String(Date.now() + seconds * 1000),
  );
}

export function useCountdown({ seconds = 60, scope }: CountdownOptions) {
  const [remaining, setRemaining] = useState<number>(() => readRemaining(scope, seconds));
  const timer = useRef<ReturnType<typeof setInterval> | null>(null);

  useEffect(() => {
    if (remaining <= 0) {
      if (timer.current) clearInterval(timer.current);
      timer.current = null;
      return;
    }
    timer.current = setInterval(() => {
      setRemaining((r) => {
        const next = r - 1;
        if (next <= 0) {
          writeRemaining(scope, 0);
          return 0;
        }
        return next;
      });
    }, 1000);
    return () => {
      if (timer.current) clearInterval(timer.current);
      timer.current = null;
    };
  }, [remaining, scope]);

  const start = useCallback(() => {
    writeRemaining(scope, seconds);
    setRemaining(seconds);
  }, [scope, seconds]);

  return { remaining, start, isCooling: remaining > 0 };
}