import { describe, it, expect } from 'vitest';

import { boardTagOf, exchangeOfCode, formatSymbol } from '../lib/board';

describe('exchangeOfCode', () => {
  it('maps SH prefixes', () => {
    expect(exchangeOfCode('600519')).toBe('SH');
    expect(exchangeOfCode('688001')).toBe('SH');
    expect(exchangeOfCode('510170')).toBe('SH');
  });

  it('maps SZ prefixes', () => {
    expect(exchangeOfCode('000001')).toBe('SZ');
    expect(exchangeOfCode('300750')).toBe('SZ');
  });

  it('maps BJ prefixes, including the 92xxx segment', () => {
    expect(exchangeOfCode('830001')).toBe('BJ');
    expect(exchangeOfCode('430047')).toBe('BJ');
    expect(exchangeOfCode('920190')).toBe('BJ');
  });

  it('returns null for unknown prefixes', () => {
    expect(exchangeOfCode('123456')).toBeNull();
  });
});

describe('formatSymbol', () => {
  it('puts the exchange suffix on the right', () => {
    expect(formatSymbol('300433')).toBe('300433.SZ');
    expect(formatSymbol('920190')).toBe('920190.BJ');
    expect(formatSymbol('600519')).toBe('600519.SH');
  });

  it('passes unknown codes through unchanged', () => {
    expect(formatSymbol('123456')).toBe('123456');
  });
});

describe('boardTagOf', () => {
  it('tags ChiNext (创)', () => {
    expect(boardTagOf('300433')).toEqual({ label: '创', tone: 'chinext' });
    expect(boardTagOf('301000')).toEqual({ label: '创', tone: 'chinext' });
  });

  it('tags STAR market (科)', () => {
    expect(boardTagOf('688001')).toEqual({ label: '科', tone: 'star' });
  });

  it('tags Beijing exchange (北)', () => {
    expect(boardTagOf('920190')).toEqual({ label: '北', tone: 'bj' });
    expect(boardTagOf('830001')).toEqual({ label: '北', tone: 'bj' });
  });

  it('leaves main-board listings untagged', () => {
    expect(boardTagOf('600519')).toBeNull();
    expect(boardTagOf('000001')).toBeNull();
  });
});
