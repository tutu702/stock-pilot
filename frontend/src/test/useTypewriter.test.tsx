/**
 * `useTypewriter` — the reveal cursor behind the streaming reports.
 */

import { act, renderHook, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { useTypewriter } from '../hooks/useTypewriter';

/** Let a few animation frames run inside act() so React state updates
 *  triggered by the reveal cursor are flushed. */
async function frames(count: number) {
  for (let i = 0; i < count; i += 1) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 20));
    });
  }
}

describe('useTypewriter', () => {
  it('reveals nothing before the first frame', () => {
    const { result, rerender } = renderHook(
      ({ text }) => useTypewriter(text, { streaming: true }),
      { initialProps: { text: '' } },
    );
    rerender({ text: '大盘复盘正文' });
    expect(result.current).toBe('');
  });

  it('reveals progressively and then completes', async () => {
    const text = '字'.repeat(120);
    const { result, rerender } = renderHook(
      ({ t }) =>
        useTypewriter(t, { streaming: true, charsPerSecond: 60, maxBacklog: 100000 }),
      { initialProps: { t: '' } },
    );

    rerender({ t: text });

    await waitFor(() => expect(result.current.length).toBeGreaterThan(0));
    // The reveal is a cursor — it must not jump to the end in one frame.
    expect(result.current.length).toBeLessThan(text.length);

    await waitFor(() => expect(result.current).toBe(text), { timeout: 10000 });
  });

  it('drains a burst smoothly instead of jumping to the end', async () => {
    const text = '字'.repeat(300);
    const { result, rerender } = renderHook(
      ({ t }) =>
        useTypewriter(t, { streaming: true, charsPerSecond: 10, maxBacklog: 10 }),
      { initialProps: { t: '' } },
    );
    rerender({ t: text });

    await frames(3);
    // The model writes in bursts — the burst must be typed out, not
    // teleported into place.
    expect(result.current.length).toBeGreaterThan(0);
    expect(result.current.length).toBeLessThan(text.length);
  });

  it('snaps to the end when the stream stops', () => {
    const { result, rerender } = renderHook(
      ({ t, streaming }) => useTypewriter(t, { streaming }),
      { initialProps: { t: 'abcdefghij', streaming: true } },
    );
    rerender({ t: 'abcdefghij', streaming: false });
    expect(result.current).toBe('abcdefghij');
  });

  it('restarts from zero when a new stream begins', () => {
    const { result, rerender } = renderHook(
      ({ t }) => useTypewriter(t, { streaming: false }),
      { initialProps: { t: '上一份报告的正文' } },
    );
    expect(result.current).toBe('上一份报告的正文');

    rerender({ t: '' });
    expect(result.current).toBe('');
  });

  it('never renders half of a surrogate pair', async () => {
    const text = '\u{1F600}'.repeat(4);
    const { result, rerender } = renderHook(
      ({ t }) =>
        useTypewriter(t, { streaming: true, charsPerSecond: 1, maxBacklog: 100000 }),
      { initialProps: { t: '' } },
    );
    rerender({ t: text });

    await frames(10);
    // A half-written emoji would leave an odd number of UTF-16 units.
    expect(result.current.length % 2).toBe(0);
    expect(text.startsWith(result.current)).toBe(true);
  });
});
