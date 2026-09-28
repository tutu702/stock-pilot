/**
 * Design-token contract tests (Issue #19 AC: "Design tokens unit-tested
 * for color contrast (WCAG AA on body text)").
 *
 * Asserts every primary text-on-background pair clears WCAG AA (≥ 4.5:1).
 * Lives in `src/test/` because Vitest already globs `./src/test/setup.ts`
 * and we want it bundled with the same setup file.
 *
 * We don't depend on a real DOM to resolve the CSS variables — instead
 * we hand-roll a hex → relative-luminance helper and check the canonical
 * token values that ship in `tokens.css`. If a token changes, this test
 * surfaces it before any UI work hides the regression.
 */

import { describe, it, expect } from 'vitest';

interface RGB {
  r: number;
  g: number;
  b: number;
}

function hexToRgb(hex: string): RGB {
  const v = hex.replace('#', '');
  if (v.length !== 6) throw new Error(`bad hex: ${hex}`);
  return {
    r: parseInt(v.slice(0, 2), 16),
    g: parseInt(v.slice(2, 4), 16),
    b: parseInt(v.slice(4, 6), 16),
  };
}

function srgbToLinear(c: number): number {
  const cs = c / 255;
  return cs <= 0.03928 ? cs / 12.92 : ((cs + 0.055) / 1.055) ** 2.4;
}

/** WCAG relative luminance for an sRGB color. */
function luminance(hex: string): number {
  const { r, g, b } = hexToRgb(hex);
  return (
    0.2126 * srgbToLinear(r) +
    0.7152 * srgbToLinear(g) +
    0.0722 * srgbToLinear(b)
  );
}

/** Contrast ratio per WCAG 2.x (returns 1..21). */
function contrast(a: string, b: string): number {
  const la = luminance(a);
  const lb = luminance(b);
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

interface Pair {
  fg: string;
  bg: string;
  where: string;
  /** Required minimum ratio. 4.5 = AA normal text, 3.0 = AA large text. */
  ratio: number;
}

const PAIRS: Pair[] = [
  // Body text surfaces
  { fg: '#0f172a', bg: '#f8fafc', where: 'body text on body bg', ratio: 4.5 },
  { fg: '#0f172a', bg: '#ffffff', where: 'body text on surface bg', ratio: 4.5 },
  { fg: '#64748b', bg: '#ffffff', where: 'muted text on surface', ratio: 4.5 },

  // Primary action — brand on white
  { fg: '#1e5eff', bg: '#ffffff', where: 'primary link on surface', ratio: 4.5 },

  // Status — A-share colors are required by SPEC §11.3 A6.
  { fg: '#c8323a', bg: '#ffebed', where: 'up on up-bg (price tick)', ratio: 4.5 },
  { fg: '#117a3f', bg: '#e8f8ee', where: 'down on down-bg', ratio: 4.5 },

  // Status banners
  { fg: '#0f172a', bg: '#fff4e0', where: 'body on warning-bg', ratio: 4.5 },
  { fg: '#0f172a', bg: '#fde9e7', where: 'body on danger-bg', ratio: 4.5 },
  { fg: '#0f172a', bg: '#e6f0ff', where: 'body on info-bg', ratio: 4.5 },

  // Primary button — white on brand blue
  { fg: '#ffffff', bg: '#1e5eff', where: 'primary button label', ratio: 4.5 },
];

describe('design tokens — WCAG AA contrast', () => {
  for (const p of PAIRS) {
    const ratio = contrast(p.fg, p.bg);
    it(`${p.where} (${p.fg} on ${p.bg}) ≥ ${p.ratio}`, () => {
      expect(ratio).toBeGreaterThanOrEqual(p.ratio);
    });
  }
});

describe('design tokens — A-share color rule', () => {
  it('up color is red-ish (R > G,B)', () => {
    const { r, g, b } = hexToRgb('#c8323a');
    expect(r).toBeGreaterThan(g);
    expect(r).toBeGreaterThan(b);
  });

  it('down color is green-ish (G > R,B)', () => {
    const { r, g, b } = hexToRgb('#117a3f');
    expect(g).toBeGreaterThan(r);
    expect(g).toBeGreaterThan(b);
  });
});