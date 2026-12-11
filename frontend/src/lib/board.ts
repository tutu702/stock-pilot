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

/** 任意写法 → 裸码(`300433`)。已经是裸码的原样返回。
 *
 *  - `SZ300433`  → `300433`(项目符号)
 *  - `300433.SZ` → `300433`(上游写法)
 *
 *  项目内部一律用裸码(维表键 / 查询键 / API 参数)。 */
export function toBareCode(code: string): string {
  const t = code.trim().toUpperCase();
  const dot = t.split('.');
  if (dot.length === 2 && /^(SH|SZ|BJ)$/.test(dot[1])) return dot[0];
  if (/^(SH|SZ|BJ)\d{6}$/.test(t)) return t.slice(2);
  return t;
}

/** Short board tag (创 / 科 / 北) or null for main-board listings. */
export function boardTagOf(code: string): BoardTag | null {
  if (/^(300|301)/.test(code)) return { label: '创', tone: 'chinext' };
  if (/^688/.test(code)) return { label: '科', tone: 'star' };
  if (/^(43|83|87|92)/.test(code)) return { label: '北', tone: 'bj' };
  return null;
}
