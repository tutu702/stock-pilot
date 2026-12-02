/**
 * `useTypewriter` — reveal a streamed text one character at a time.
 *
 * The upstream LLM delivers tokens in bursts (a whole TCP segment worth
 * of characters at once). Rendering the raw buffer therefore looks like
 * the report is being pasted in, not typed. This hook keeps a reveal
 * cursor that drains at a steady rate, so the text always reads as if
 * someone is typing it — while never falling so far behind the source
 * that the reader waits on an artificial animation.
 *
 * Rules:
 *   - reveal at `charsPerSecond`
 *   - if the backlog grows past `maxBacklog`, catch up instead of lagging
 *   - when the source stops growing (`streaming: false`), snap to the end
 *   - a shorter source means the stream restarted — reveal from zero
 */

import { useCallback, useEffect, useRef, useState } from 'react';

export interface TypewriterOptions {
  /** Characters revealed per second. */
  charsPerSecond?: number;
  /** The reveal never lags more than this many characters behind. */
  maxBacklog?: number;
  /** True while the source is still growing. */
  streaming: boolean;
}

const DEFAULT_CHARS_PER_SECOND = 45;
const DEFAULT_MAX_BACKLOG = 80;
/** How long a backlog that outran the cursor is drained over (seconds). */
const DRAIN_SECONDS = 0.4;

/** Slice without splitting a surrogate pair (emoji would render as tofu). */
function safeSlice(text: string, end: number): string {
  if (end <= 0) return '';
  if (end >= text.length) return text;
  const code = text.charCodeAt(end - 1);
  // 0xD800..0xDBFF is a high surrogate — its pair has not arrived yet.
  if (code >= 0xd800 && code <= 0xdbff) return text.slice(0, end - 1);
  return text.slice(0, end);
}

export function useTypewriter(
  text: string,
  {
    charsPerSecond = DEFAULT_CHARS_PER_SECOND,
    maxBacklog = DEFAULT_MAX_BACKLOG,
    streaming = true,
  }: TypewriterOptions = { streaming: true },
): string {
  const [revealed, setRevealed] = useState(0);
  const textRef = useRef(text);
  const revealedRef = useRef(0);
  const rafRef = useRef<number | null>(null);

  textRef.current = text;

  const pump = useCallback(() => {
    if (rafRef.current !== null) return;
    let last = performance.now();
    const tick = (now: number) => {
      const dt = Math.min(0.25, (now - last) / 1000);
      last = now;
      const full = textRef.current.length;
      const current = revealedRef.current;
      if (current < full) {
        const backlog = full - current;
        // The model writes in bursts. A burst that outran the cursor is
        // drained over a fraction of a second instead of being teleported
        // into place — that is what makes it read as typing.
        const drain =
          backlog > maxBacklog ? (backlog - maxBacklog) / DRAIN_SECONDS : 0;
        const step = Math.max(1, Math.ceil((charsPerSecond + drain) * dt));
        const next = Math.min(full, current + step);
        revealedRef.current = next;
        setRevealed(next);
        rafRef.current = requestAnimationFrame(tick);
      } else {
        rafRef.current = null;
      }
    };
    rafRef.current = requestAnimationFrame(tick);
  }, [charsPerSecond, maxBacklog]);

  // A shorter source means the stream restarted — reveal from zero.
  useEffect(() => {
    if (text.length < revealedRef.current) {
      revealedRef.current = 0;
      setRevealed(0);
    }
    pump();
  }, [text.length, pump]);

  // The stream ended — snap to the full text, no trailing animation.
  useEffect(() => {
    if (streaming) return;
    revealedRef.current = text.length;
    setRevealed(text.length);
  }, [streaming, text.length]);

  useEffect(
    () => () => {
      if (rafRef.current !== null) {
        cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
    },
    [],
  );

  return safeSlice(text, revealed);
}
