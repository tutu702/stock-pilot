/**
 * queryKeys + blake3 单测。
 */

import { describe, expect, it } from 'vitest';

import { QK, SSE_INVALIDATE_PREFIXES, extHash } from '../lib/queryKeys';
import { shortHash } from '../lib/blake3';

describe('QK factory', () => {
  it('watchlist returns stable list key', () => {
    expect(QK.watchlist()).toEqual(['watchlist', 'list']);
    expect(QK.watchlist()).toEqual(QK.watchlist()); // pure
  });

  it('watchlistEnriched keyed by group + extHash', () => {
    const k1 = QK.watchlistEnriched('all', 'none');
    const k2 = QK.watchlistEnriched('all', 'none');
    const k3 = QK.watchlistEnriched('ungrouped', 'none');
    expect(k1).toEqual(k2); // same inputs → same key
    expect(k1).not.toEqual(k3); // different group → different key
  });

  it('watchlistKlineBatch sorts symbols so [a,b] === [b,a]', () => {
    const k1 = QK.watchlistKlineBatch(['a', 'b', 'c'], 60);
    const k2 = QK.watchlistKlineBatch(['c', 'a', 'b'], 60);
    expect(k1).toEqual(k2);
  });

  it('minuteBatch keyed by sorted symbols', () => {
    const k1 = QK.minuteBatch(['b', 'a']);
    const k2 = QK.minuteBatch(['a', 'b']);
    expect(k1).toEqual(k2);
  });

  it('instrumentSearch keyed by trimmed q + types', () => {
    expect(QK.instrumentSearch('  600519  ', 'stock,etf')).toEqual(
      QK.instrumentSearch('600519', 'stock,etf'),
    );
    expect(QK.instrumentSearch('600519', 'stock,etf')).not.toEqual(
      QK.instrumentSearch('600519', 'etf'),
    );
  });
});

describe('SSE_INVALIDATE_PREFIXES', () => {
  /** 按索引比较 prefix 命中（JSON.stringify 数组 startsWith 不可靠） */
  function matches(key: readonly unknown[], prefix: readonly unknown[]): boolean {
    if (prefix.length > key.length) return false;
    for (let i = 0; i < prefix.length; i++) {
      if (key[i] !== prefix[i]) return false;
    }
    return true;
  }

  it('only invalidates enriched + kline-batch, not list/groups', () => {
    const listKey = QK.watchlist();
    const groupsKey = QK.watchlistGroups();
    const enrichedKey = QK.watchlistEnriched('all', 'none');
    const klineKey = QK.watchlistKlineBatch(['a'], 60);

    // enriched / kline 应被命中
    const matchesEnriched = SSE_INVALIDATE_PREFIXES.some((p) => matches(enrichedKey, p));
    const matchesKline = SSE_INVALIDATE_PREFIXES.some((p) => matches(klineKey, p));
    expect(matchesEnriched).toBe(true);
    expect(matchesKline).toBe(true);

    // list / groups 不应被命中
    const matchesList = SSE_INVALIDATE_PREFIXES.some((p) => matches(listKey, p));
    const matchesGroups = SSE_INVALIDATE_PREFIXES.some((p) => matches(groupsKey, p));
    expect(matchesList).toBe(false);
    expect(matchesGroups).toBe(false);
  });
});

describe('extHash', () => {
  it('returns "none" for empty', () => {
    expect(extHash([])).toBe('none');
  });

  it('deterministic for same input', () => {
    expect(extHash(['a', 'b'])).toBe(extHash(['a', 'b']));
  });

  it('order-independent (sorts internally)', () => {
    expect(extHash(['a', 'b', 'c'])).toBe(extHash(['c', 'a', 'b']));
  });

  it('different inputs yield different hashes', () => {
    expect(extHash(['a', 'b'])).not.toBe(extHash(['a', 'c']));
  });
});

describe('shortHash', () => {
  it('deterministic', () => {
    expect(shortHash('hello')).toBe(shortHash('hello'));
  });

  it('different inputs yield different hashes (high probability)', () => {
    expect(shortHash('hello')).not.toBe(shortHash('world'));
    expect(shortHash('a')).not.toBe(shortHash('b'));
  });

  it('empty string returns base36 of seed', () => {
    // h starts at 5381 → 5381.toString(36)
    expect(shortHash('')).toBe((5381 >>> 0).toString(36));
  });

  it('output is short (<= 8 chars)', () => {
    expect(shortHash('a-very-long-input-string-1234567890').length).toBeLessThanOrEqual(8);
  });
});
