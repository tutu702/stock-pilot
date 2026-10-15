/**
 * useTableSort 三态排序 hook 单测。
 */

import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { useTableSort } from '../lib/useTableSort';

interface Row {
  id: string;
  price: number;
  name: string;
}

const rows: Row[] = [
  { id: 'a', price: 10, name: 'Banana' },
  { id: 'b', price: 30, name: 'Apple' },
  { id: 'c', price: 20, name: 'Cherry' },
];

describe('useTableSort', () => {
  it('default: no sort key, rows unchanged', () => {
    const { result } = renderHook(() => useTableSort(rows));
    expect(result.current.sortKey).toBeNull();
    expect(result.current.sortDir).toBeNull();
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['a', 'b', 'c']);
  });

  it('first click on column: desc', () => {
    const { result } = renderHook(() => useTableSort(rows));
    act(() => result.current.onSort('price'));
    expect(result.current.sortKey).toBe('price');
    expect(result.current.sortDir).toBe('desc');
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['b', 'c', 'a']); // 30, 20, 10
  });

  it('second click: asc', () => {
    const { result } = renderHook(() => useTableSort(rows));
    act(() => result.current.onSort('price'));
    act(() => result.current.onSort('price'));
    expect(result.current.sortDir).toBe('asc');
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['a', 'c', 'b']); // 10, 20, 30
  });

  it('third click: clears sort', () => {
    const { result } = renderHook(() => useTableSort(rows));
    act(() => result.current.onSort('price'));
    act(() => result.current.onSort('price'));
    act(() => result.current.onSort('price'));
    expect(result.current.sortKey).toBeNull();
    expect(result.current.sortDir).toBeNull();
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['a', 'b', 'c']);
  });

  it('switching column resets to desc', () => {
    const { result } = renderHook(() => useTableSort(rows));
    act(() => result.current.onSort('price'));
    act(() => result.current.onSort('price')); // → asc
    act(() => result.current.onSort('name')); // 切换列,重置为 desc
    expect(result.current.sortKey).toBe('name');
    expect(result.current.sortDir).toBe('desc');
    // 字符串 desc: Cherry > Banana > Apple
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['c', 'a', 'b']);
  });

  it('handles null values: pushed to end', () => {
    const mixed = [
      { id: 'a', price: 10 },
      { id: 'b', price: null as unknown as number },
      { id: 'c', price: 30 },
    ];
    const { result } = renderHook(() => useTableSort<{ id: string; price: number | null }>(mixed as any));
    act(() => result.current.onSort('price'));
    expect(result.current.sortedRows.map((r) => r.id)).toEqual(['c', 'a', 'b']);
  });
});
