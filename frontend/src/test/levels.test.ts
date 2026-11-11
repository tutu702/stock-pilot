import { describe, it, expect } from 'vitest';

import type { LevelType, PriceLevel } from '../api/stocks';
import {
  DEFAULT_LEVEL_TYPES,
  LEVEL_GROUPS,
  fmtDistance,
  groupCount,
  levelGroup,
  levelKey,
  splitBySide,
  strengthColor,
  visibleLevels,
} from '../lib/levels';

function level(partial: Partial<PriceLevel> & { value: number }): PriceLevel {
  return {
    label: 'level',
    type: 'sr',
    side: 'neutral',
    ...partial,
  };
}

const PIVOTS: PriceLevel[] = [
  level({ value: 10, type: 'pivot', label: '枢轴位 P', rank: 0 }),
  level({ value: 11, type: 'pivot', label: '压力位 R1', side: 'resistance', rank: 1 }),
  level({ value: 12, type: 'pivot', label: '压力位 R2', side: 'resistance', rank: 2 }),
  level({ value: 9, type: 'pivot', label: '支撑位 S1', side: 'support', rank: 1 }),
  level({ value: 8, type: 'pivot', label: '支撑位 S2', side: 'support', rank: 2 }),
];

const DENSITY: PriceLevel[] = [
  level({ value: 10.5, type: 'sr', label: '成交密集区(POC)', side: 'support' }),
  level({ value: 12.5, type: 'sr', label: '成交密集区', side: 'resistance' }),
];

describe('level groups', () => {
  it('covers every group the backend can return', () => {
    expect(LEVEL_GROUPS.map((g) => g.key)).toEqual([
      'sr',
      'pivot',
      'extreme',
      'boll',
      'keltner_s',
      'keltner_m',
      'keltner_l',
      'atr_stop',
      'gap',
      'fib',
      'round',
    ]);
  });

  it('reads the colour from a design token', () => {
    for (const group of LEVEL_GROUPS) {
      expect(group.color).toMatch(/^var\(--level-/);
    }
  });

  it('looks a group up by key', () => {
    expect(levelGroup('pivot')?.label).toBe('枢轴点');
    expect(levelGroup('nope' as LevelType)).toBeUndefined();
  });
});

describe('visibleLevels', () => {
  const levels = { sr: DENSITY, pivot: PIVOTS };

  it('keeps only the groups that are switched on', () => {
    const out = visibleLevels(levels, new Set(['sr']), 1);
    expect(out).toHaveLength(2);
    expect(out.every((l) => l.type === 'sr')).toBe(true);
  });

  it('filters the pivot group by tier', () => {
    expect(visibleLevels(levels, new Set(['pivot']), 1)).toHaveLength(3);
    expect(visibleLevels(levels, new Set(['pivot']), 2)).toHaveLength(5);
    expect(visibleLevels(levels, new Set(['pivot']), 3)).toHaveLength(5);
  });

  it('starts on the density, pivot and short Keltner groups', () => {
    expect(DEFAULT_LEVEL_TYPES).toEqual(['sr', 'pivot', 'keltner_s']);
  });
});

describe('groupCount', () => {
  it('counts the pivot levels of the visible tiers only', () => {
    expect(groupCount({ pivot: PIVOTS }, 'pivot', 1)).toBe(3);
    expect(groupCount({ pivot: PIVOTS }, 'pivot', 2)).toBe(5);
  });

  it('counts the other groups as they are', () => {
    expect(groupCount({ sr: DENSITY }, 'sr', 1)).toBe(2);
    expect(groupCount({}, 'fib', 1)).toBe(0);
  });
});

describe('splitBySide', () => {
  it('sorts resistances upwards and supports downwards', () => {
    const split = splitBySide([
      level({ value: 13, side: 'resistance' }),
      level({ value: 11, side: 'resistance' }),
      level({ value: 9, side: 'support' }),
      level({ value: 7, side: 'support' }),
      level({ value: 10, side: 'neutral' }),
    ]);
    expect(split.resistances.map((l) => l.value)).toEqual([11, 13]);
    expect(split.supports.map((l) => l.value)).toEqual([9, 7]);
    expect(split.neutrals.map((l) => l.value)).toEqual([10]);
  });
});

describe('fmtDistance', () => {
  it('signs the distance from the current price', () => {
    expect(fmtDistance(11, 10)).toBe('+10.0%');
    expect(fmtDistance(9, 10)).toBe('-10.0%');
    expect(fmtDistance(10, 10)).toBe('+0.0%');
  });

  it('returns an empty string without a price', () => {
    expect(fmtDistance(10, 0)).toBe('');
  });
});

describe('levelKey', () => {
  it('identifies a level by type and price', () => {
    expect(levelKey(level({ value: 12.34, type: 'pivot' }))).toBe('pivot-12.34');
  });
});

describe('strengthColor', () => {
  it('fades weaker levels out', () => {
    expect(strengthColor('strong', '#ea580c')).toBe('#ea580c');
    expect(strengthColor('medium', '#ea580c')).toBe('#ea580cD9');
    expect(strengthColor('weak', '#ea580c')).toBe('#ea580c8C');
  });
});
