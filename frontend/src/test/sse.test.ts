/**
 * SSE parser tests — Issue #22 (SPEC §4.9).
 *
 * Pure-function coverage of `parseSSEFrame` so we don't have to spin up
 * real streams in unit tests.
 */

import { describe, expect, it } from 'vitest';

import { parseSSEFrame } from '../api/sse';

describe('parseSSEFrame', () => {
  it('decodes a single-event frame into {event, data}', () => {
    const frame = [
      'event: message.delta',
      'data: {"content":"你好"}',
    ].join('\n');

    const parsed = parseSSEFrame(frame);
    expect(parsed).not.toBeNull();
    expect(parsed!.event).toBe('message.delta');
    expect(parsed!.data).toEqual({ content: '你好' });
  });

  it('joins multi-line data fields with \\n', () => {
    // Multi-line `data:` is rare in practice (JSON doesn't allow raw
    // newlines in string literals) — we assert the joining behavior on
    // a non-JSON payload that falls back to the raw string.
    const frame = [
      'event: chunk',
      'data: line-one',
      'data: line-two',
    ].join('\n');

    const parsed = parseSSEFrame(frame);
    expect(parsed!.event).toBe('chunk');
    expect(parsed!.data).toBe('line-one\nline-two');
  });

  it('ignores comment lines beginning with :', () => {
    const frame = [
      ': heartbeat',
      'event: ping',
      'data: {}',
    ].join('\n');

    const parsed = parseSSEFrame(frame);
    expect(parsed!.event).toBe('ping');
    expect(parsed!.data).toEqual({});
  });

  it('returns null for an empty / comment-only frame', () => {
    expect(parseSSEFrame('')).toBeNull();
    expect(parseSSEFrame(': just a comment')).toBeNull();
  });

  it('surfaces unknown events (forward-compat)', () => {
    const frame = [
      'event: future.event',
      'data: {"x":1}',
    ].join('\n');

    const parsed = parseSSEFrame(frame);
    expect(parsed!.event).toBe('future.event');
    expect(parsed!.data).toEqual({ x: 1 });
  });

  it('falls back to the raw data string when JSON parsing fails', () => {
    const frame = ['event: raw', 'data: not-json'].join('\n');
    const parsed = parseSSEFrame(frame);
    expect(parsed!.data).toBe('not-json');
  });

  it('strips a single leading space after the colon (only the first)', () => {
    // Per the SSE spec, exactly ONE leading space after the `:` is
    // stripped. A second space is part of the value.
    const frame = ['event:  message.start', 'data:  {"messageId":"m1"}'].join('\n');
    const parsed = parseSSEFrame(frame);
    expect(parsed!.event).toBe(' message.start'); // one space remains
    expect(parsed!.data).toEqual({ messageId: 'm1' }); // first space stripped
  });

  it('defaults the event name to "message" when omitted', () => {
    const frame = 'data: {"x":1}';
    const parsed = parseSSEFrame(frame);
    expect(parsed!.event).toBe('message');
    expect(parsed!.data).toEqual({ x: 1 });
  });
});