/**
 * CSV escaping + UTF-8 BOM tests — Watchlist export (Issue #21 AC).
 *
 * These cover the client-side escape helper; the server-side streaming
 * export is exercised end-to-end in the e2e tests.
 */

import { describe, expect, it } from 'vitest';

import { buildCsv, escapeCsvCell, UTF8_BOM } from '../components/csv';

describe('escapeCsvCell', () => {
  it('passes through plain values unchanged', () => {
    expect(escapeCsvCell('SH600519')).toBe('SH600519');
    expect(escapeCsvCell(1680)).toBe('1680');
    expect(escapeCsvCell(0)).toBe('0');
  });

  it('emits an empty string for null and undefined', () => {
    expect(escapeCsvCell(null)).toBe('');
    expect(escapeCsvCell(undefined)).toBe('');
  });

  it('quotes values that contain commas, quotes, or newlines', () => {
    expect(escapeCsvCell('a,b')).toBe('"a,b"');
    expect(escapeCsvCell('a "b" c')).toBe('"a ""b"" c"');
    expect(escapeCsvCell('a\nb')).toBe('"a\nb"');
    expect(escapeCsvCell('a\r\nb')).toBe('"a\r\nb"');
  });

  it('escapes internal quotes by doubling them (RFC 4180)', () => {
    expect(escapeCsvCell('"hi"')).toBe('"""hi"""');
  });
});

describe('buildCsv', () => {
  it('joins header + rows with CRLF', () => {
    const csv = buildCsv(
      ['code', 'name', 'price'],
      [
        ['SH600519', '贵州茅台', 1680],
        ['SZ000001', '平安银行', 12.34],
      ],
    );
    expect(csv).toBe('code,name,price\r\nSH600519,贵州茅台,1680\r\nSZ000001,平安银行,12.34');
  });

  it('escapes header cells that need it', () => {
    const csv = buildCsv(['name,full', 'value'], [['a', 1]]);
    expect(csv).toBe('"name,full",value\r\na,1');
  });

  it('handles empty rows array', () => {
    expect(buildCsv(['h1'], [])).toBe('h1');
  });
});

describe('UTF8_BOM', () => {
  it('is exactly the three-byte UTF-8 BOM', () => {
    expect(UTF8_BOM).toBe('﻿');
    expect(UTF8_BOM.length).toBe(1); // one logical char (U+FEFF)
  });
});