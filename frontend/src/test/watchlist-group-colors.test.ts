/**
 * 分组颜色盘单测。
 */

import { describe, expect, it } from 'vitest';

import {
  DEFAULT_GROUP_COLOR,
  GROUP_COLORS,
  normalizeGroupColor,
  resolveGroupColor,
} from '../lib/watchlist-group-colors';

describe('GROUP_COLORS', () => {
  it('offers twelve distinct swatches', () => {
    expect(GROUP_COLORS).toHaveLength(12);
    expect(new Set(GROUP_COLORS.map((c) => c.hex)).size).toBe(12);
    expect(new Set(GROUP_COLORS.map((c) => c.id)).size).toBe(12);
  });

  it('uses hex colours the backend accepts', () => {
    // The backend's `is_valid_color` accepts #RRGGBB only.
    for (const c of GROUP_COLORS) {
      expect(c.hex).toMatch(/^#[0-9a-f]{6}$/);
    }
  });

  it('gives every swatch a stable id the CSS can key on', () => {
    for (const c of GROUP_COLORS) {
      expect(c.id).toMatch(/^[a-z]+$/);
      expect(c.label.length).toBeGreaterThan(0);
    }
  });
});

describe('resolveGroupColor', () => {
  it('resolves a palette hex (case-insensitive)', () => {
    expect(resolveGroupColor('#38bdf8')?.id).toBe('sky');
    expect(resolveGroupColor('#38BDF8')?.id).toBe('sky');
  });

  it('returns null for an unknown or missing colour', () => {
    expect(resolveGroupColor('#123456')).toBeNull();
    expect(resolveGroupColor(null)).toBeNull();
    expect(resolveGroupColor(undefined)).toBeNull();
  });
});

describe('normalizeGroupColor', () => {
  it('lowercases and prefixes a leading #', () => {
    expect(normalizeGroupColor('#38BDF8')).toBe('#38bdf8');
    expect(normalizeGroupColor('38bdf8')).toBe('#38bdf8');
  });
});

describe('DEFAULT_GROUP_COLOR', () => {
  it('is one of the palette swatches', () => {
    expect(resolveGroupColor(DEFAULT_GROUP_COLOR)).not.toBeNull();
  });
});
