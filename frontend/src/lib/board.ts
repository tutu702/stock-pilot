/**
 * Board (板块) helpers for instrument symbols / codes.
 *
 * Rules mirror the backend `AssetType::default_symbol` prefix table:
 *   BJ  — 43 / 83 / 87 / 92 (北交所)
 *   SH  — 60 / 68 / 90 / 51 / 56 / 58
 *   SZ  — 00 / 30 / 20 / 15 / 16
 *
 * `boardTagOf` returns the short tag shown next to the instrument name
 * (创 / 科 / 北). Main-board listings carry no tag.
 */

export type BoardTagTone = 'chinext' | 'star' | 'bj';

export interface BoardTag {
  label: string;
  tone: BoardTagTone;
}

/** Exchange suffix for a 6-digit code (`600519` → `SH`). */
export function exchangeOfCode(code: string): 'SH' | 'SZ' | 'BJ' | null {
  if (/^(43|83|87|92)/.test(code)) return 'BJ';
  if (/^(60|68|90|51|56|58)/.test(code)) return 'SH';
  if (/^(00|30|20|15|16)/.test(code)) return 'SZ';
  return null;
}

/** Display symbol with the suffix on the right (`300433` → `300433.SZ`). */
export function formatSymbol(code: string): string {
  const ex = exchangeOfCode(code);
  return ex ? `${code}.${ex}` : code;
}

/** Short board tag (创 / 科 / 北) or null for main-board listings. */
export function boardTagOf(code: string): BoardTag | null {
  if (/^(300|301)/.test(code)) return { label: '创', tone: 'chinext' };
  if (/^688/.test(code)) return { label: '科', tone: 'star' };
  if (/^(43|83|87|92)/.test(code)) return { label: '北', tone: 'bj' };
  return null;
}
