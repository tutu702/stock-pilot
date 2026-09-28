/**
 * Countdown hook tests — Issue #20 AC: "Send-code button disabled with
 * countdown 60s; respects `1/min` rate-limit by surface".
 *
 * We use `vi.useFakeTimers()` so the seconds tick in real-time without
 * slowing the test suite. The hook writes to localStorage so we use a
 * unique scope per test to keep them isolated.
 */

import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { useCountdown } from '../auth/useCountdown';

describe('useCountdown', () => {
  beforeEach(() => {
    window.localStorage.clear();
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('starts at 0 (no cooldown active)', () => {
    const { result } = renderHook(() => useCountdown({ seconds: 60, scope: 'a' }));
    expect(result.current.remaining).toBe(0);
    expect(result.current.isCooling).toBe(false);
  });

  it('counts down each second after start()', () => {
    const { result } = renderHook(() => useCountdown({ seconds: 5, scope: 'b' }));
    act(() => result.current.start());
    expect(result.current.remaining).toBe(5);
    act(() => {
      vi.advanceTimersByTime(1000);
    });
    expect(result.current.remaining).toBe(4);
    act(() => {
      vi.advanceTimersByTime(3000);
    });
    expect(result.current.remaining).toBe(1);
  });

  it('clamps at 0 — does not go negative', () => {
    const { result } = renderHook(() => useCountdown({ seconds: 2, scope: 'c' }));
    act(() => result.current.start());
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(result.current.remaining).toBe(0);
    expect(result.current.isCooling).toBe(false);
  });

  it('persists the remaining time across hook instances', () => {
    const { result: r1 } = renderHook(() => useCountdown({ seconds: 60, scope: 'persist' }));
    act(() => r1.current.start());
    act(() => {
      vi.advanceTimersByTime(20_000);
    });
    const mid = r1.current.remaining;

    const { result: r2 } = renderHook(() => useCountdown({ seconds: 60, scope: 'persist' }));
    // Allow a small wall-clock drift: should be ~40, give or take 1.
    expect(r2.current.remaining).toBeGreaterThanOrEqual(mid - 1);
    expect(r2.current.remaining).toBeLessThanOrEqual(mid + 1);
  });
});