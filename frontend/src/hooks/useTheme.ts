/**
 * useTheme — applies the active theme to <html data-theme="..."> and
 * tracks OS-level changes when the user picks "跟随系统".
 *
 * The backend stores the user's choice (`light` / `dark` / `system`) on
 * the settings row. On boot the AppShell pulls settings once and feeds
 * `setMode` here. We then translate the mode into a concrete
 * `data-theme` attribute the tokens.css already understands.
 *
 * Why hook instead of store?
 *   - Side effect on <html> must run whenever mode changes; we don't
 *     want every component re-rendering. Hook + imperative DOM write
 *     is the right shape.
 *   - Listeners for `prefers-color-scheme` are only attached while
 *     `mode === 'system'` — we tear them down otherwise so a user who
 *     picked `dark` doesn't get yanked back when their OS flips.
 */

import { useEffect, useState } from 'react';

import type { ThemeMode } from '../api/settings';

export type ResolvedTheme = 'light' | 'dark';

function systemTheme(): ResolvedTheme {
  if (typeof window === 'undefined') return 'light';
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light';
}

function resolve(mode: ThemeMode): ResolvedTheme {
  return mode === 'system' ? systemTheme() : mode;
}

/**
 * Apply the mode to the document root.
 *
 * Returns the resolved theme (`light` | `dark`) so callers can show
 * a sync indicator without re-reading the DOM.
 */
export function useTheme(mode: ThemeMode): ResolvedTheme {
  const [resolved, setResolved] = useState<ResolvedTheme>(() => resolve(mode));

  useEffect(() => {
    if (typeof document === 'undefined') return;

    const apply = (next: ResolvedTheme) => {
      document.documentElement.setAttribute('data-theme', next);
      // Mirror to <meta name="color-scheme"> so browser chrome (scroll
      // bars, native form widgets) picks up the right palette.
      let meta = document.querySelector('meta[name="color-scheme"]');
      if (!meta) {
        meta = document.createElement('meta');
        meta.setAttribute('name', 'color-scheme');
        document.head.appendChild(meta);
      }
      meta.setAttribute('content', next === 'dark' ? 'dark light' : 'light dark');
      setResolved(next);
    };

    apply(resolve(mode));

    if (mode !== 'system') return;

    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    const onChange = () => apply(mq.matches ? 'dark' : 'light');
    mq.addEventListener('change', onChange);
    return () => mq.removeEventListener('change', onChange);
    // We deliberately exclude `resolved` from deps — it's a mirror of
    // the DOM state we just wrote, not an input.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode]);

  return resolved;
}

/** Read the currently applied theme — used by tests that need to
 *  assert the data-theme attribute flipped after a settings save. */
export function readAppliedTheme(): ResolvedTheme | null {
  if (typeof document === 'undefined') return null;
  const v = document.documentElement.getAttribute('data-theme');
  return v === 'dark' || v === 'light' ? v : null;
}