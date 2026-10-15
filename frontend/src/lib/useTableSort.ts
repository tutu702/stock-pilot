/**
 * 三态排序 hook。
 *
 * null → asc → desc → null
 *   asc: 由低到高
 *   desc: 由高到低
 *
 * 用法:
 *   const { sortKey, sortDir, onSort, sortedRows } = useTableSort(rows, defaultKey);
 *   <th onClick={() => onSort('price')}>价格</th>
 */

import { useMemo, useState } from 'react';

export type SortDir = 'asc' | 'desc' | null;

export interface UseTableSortOptions<T> {
  /** 自定义取值函数;缺省走 (row, key) 取值 */
  getValue?: (row: T, key: string) => string | number | null;
}

export function useTableSort<T>(
  rows: T[],
  defaultKey?: string,
  opts: UseTableSortOptions<T> = {},
) {
  const [sortKey, setSortKey] = useState<string | null>(defaultKey ?? null);
  const [sortDir, setSortDir] = useState<SortDir>(defaultKey ? 'desc' : null);

  function onSort(key: string) {
    if (sortKey !== key) {
      setSortKey(key);
      setSortDir('desc');
      return;
    }
    // 三态循环:desc → asc → null → desc
    if (sortDir === 'desc') {
      setSortDir('asc');
    } else if (sortDir === 'asc') {
      setSortKey(null);
      setSortDir(null);
    } else {
      setSortKey(key);
      setSortDir('desc');
    }
  }

  const getValue = opts.getValue ?? defaultGetValue;

  const sortedRows = useMemo(() => {
    if (!sortKey || sortDir === null) return rows;
    const dir = sortDir === 'asc' ? 1 : -1;
    return [...rows].sort((a, b) => {
      const av = getValue(a, sortKey);
      const bv = getValue(b, sortKey);
      if (av == null && bv == null) return 0;
      if (av == null) return 1; // null 排到末尾
      if (bv == null) return -1;
      if (typeof av === 'number' && typeof bv === 'number') {
        return (av - bv) * dir;
      }
      return String(av).localeCompare(String(bv)) * dir;
    });
  }, [rows, sortKey, sortDir, getValue]);

  return { sortKey, sortDir, onSort, sortedRows };
}

function defaultGetValue<T>(row: T, key: string): unknown {
  return (row as any)[key];
}
