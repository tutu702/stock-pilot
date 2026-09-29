/**
 * CSV utilities for the Watchlist export (Issue #21 AC: "UTF-8 BOM").
 *
 * Backend serves the canonical export as `text/csv`; this helper is used by
 * unit tests that exercise escaping + BOM behaviour, and by any future
 * client-side export (e.g. exporting a filtered subset).
 */

/** UTF-8 BOM — Excel needs this to recognise UTF-8 encoded CSVs without
 *  prompting the user to choose an encoding on open. */
export const UTF8_BOM = '﻿';

/** RFC 4180 escape: wrap in double quotes if the value contains a comma,
 *  quote, or newline; double up any internal quotes. */
export function escapeCsvCell(raw: string | number | null | undefined): string {
  if (raw === null || raw === undefined) return '';
  const s = String(raw);
  if (s.includes(',') || s.includes('"') || s.includes('\n') || s.includes('\r')) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

/** Build a CSV string with a header row. Empty cells become empty strings;
 *  order is preserved. Does not include the BOM — callers append it. */
export function buildCsv(header: string[], rows: Array<Array<string | number | null | undefined>>): string {
  const lines: string[] = [];
  lines.push(header.map(escapeCsvCell).join(','));
  for (const row of rows) {
    lines.push(row.map(escapeCsvCell).join(','));
  }
  return lines.join('\r\n');
}

/** Trigger a browser download for a CSV string. Uses a Blob + temporary
 *  anchor; the URL is revoked after the click so we don't leak memory. */
export function downloadCsv(filename: string, csv: string): void {
  const blob = new Blob([UTF8_BOM + csv], { type: 'text/csv;charset=utf-8' });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  // Defer revoke — Safari needs the URL to still be live when the click
  // fires the navigation.
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}