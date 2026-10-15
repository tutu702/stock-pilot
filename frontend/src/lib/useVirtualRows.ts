/**
 * 最小虚拟化 hook。
 *
 * 用 scroll + ResizeObserver 替代 @tanstack/react-virtual,避免加依赖。
 * 给定容器 ref + 行数 + 行高,返回当前可见的行索引集合。
 *
 * 用法:
 *   const containerRef = useRef<HTMLDivElement>(null);
 *   const visible = useVirtualRows({ ref: containerRef, count, rowHeight: 180, overscan: 5 });
 *   <div ref={containerRef} style={{ height: '70vh', overflowY: 'auto' }}>
 *     <div style={{ height: count * rowHeight, position: 'relative' }}>
 *       {visible.map(i => (
 *         <div key={i} style={{ position: 'absolute', top: i * rowHeight, height: rowHeight }}>
 *           {rows[i]}
 *         </div>
 *       ))}
 *     </div>
 *   </div>
 */

import { useEffect, useState } from 'react';

export interface UseVirtualRowsOptions {
  ref: React.RefObject<HTMLElement | null>;
  count: number;
  rowHeight: number;
  overscan?: number;
}

export function useVirtualRows({
  ref,
  count,
  rowHeight,
  overscan = 5,
}: UseVirtualRowsOptions): number[] {
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(0);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;

    function read() {
      if (!el) return;
      setScrollTop(el.scrollTop);
      setViewportHeight(el.clientHeight);
    }
    read();

    el.addEventListener('scroll', read, { passive: true });
    const ro = new ResizeObserver(read);
    ro.observe(el);

    return () => {
      el.removeEventListener('scroll', read);
      ro.disconnect();
    };
  }, [ref]);

  if (count === 0 || rowHeight <= 0) return [];
  if (viewportHeight === 0) {
    // 首屏未挂载 — 返回前几行作为 fallback
    return Array.from({ length: Math.min(count, overscan * 2 + 1) }, (_, i) => i);
  }

  const start = Math.max(0, Math.floor(scrollTop / rowHeight) - overscan);
  const visibleCount = Math.ceil(viewportHeight / rowHeight) + overscan * 2;
  const end = Math.min(count, start + visibleCount);
  const indices: number[] = [];
  for (let i = start; i < end; i++) indices.push(i);
  return indices;
}
