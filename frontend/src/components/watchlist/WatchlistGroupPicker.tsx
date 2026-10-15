/**
 * Multi-group checkbox picker — the trigger button shows overlapping
 * colored dots (cap 3 + "+N"). Clicking opens a Popover portaled to
 * `document.body`; the popover auto-flips upward when there isn't enough
 * space below the viewport.
 *
 * Check = useAddToGroup({gid, symbol}); uncheck = useRemoveFromGroup({gid, symbol}).
 * Multi-group coexistence: toggling only affects this symbol's relationship
 * with this gid, not other groups.
 */

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { useAddToGroup, useRemoveFromGroup } from '../../lib/useSharedMutations';
import type { WatchlistGroup } from '../../api/watchlist';

export interface WatchlistGroupPickerProps {
  symbol: string;
  symbolName?: string;
  currentGroupIds: string[];
  groups: WatchlistGroup[];
  onCreate?: () => void;
}

interface Position {
  top: number;
  left: number;
  /** 'down' = popover below trigger; 'up' = above. */
  placement: 'down' | 'up';
}

export function WatchlistGroupPicker({
  symbol,
  symbolName,
  currentGroupIds,
  groups,
  onCreate,
}: WatchlistGroupPickerProps) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = useState<Position | null>(null);

  const addToGroup = useAddToGroup();
  const removeFromGroup = useRemoveFromGroup();

  // Close on outside click / Escape
  useEffect(() => {
    if (!open) return;
    function onDown(e: MouseEvent) {
      const t = e.target as Node | null;
      if (!t) return;
      if (triggerRef.current?.contains(t)) return;
      if (popoverRef.current?.contains(t)) return;
      setOpen(false);
    }
    function onEsc(e: KeyboardEvent) {
      if (e.key === 'Escape') setOpen(false);
    }
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onEsc);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onEsc);
    };
  }, [open]);

  // Compute popover position (auto-flip when below-space is insufficient)
  useLayoutEffect(() => {
    if (!open) return;
    function calc() {
      const trigger = triggerRef.current;
      const popover = popoverRef.current;
      if (!trigger || !popover) return;
      const tr = trigger.getBoundingClientRect();
      const ph = popover.offsetHeight || 240;
      const pw = popover.offsetWidth || 240;
      const spaceBelow = window.innerHeight - tr.bottom;
      const placement: 'down' | 'up' =
        spaceBelow >= ph + 8 ? 'down' : 'up';
      const top =
        placement === 'down'
          ? tr.bottom + window.scrollY + 4
          : tr.top + window.scrollY - ph - 4;
      const left =
        tr.left + window.scrollX + Math.max(0, tr.width - pw);
      setPosition({ top, left, placement });
    }
    calc();
    window.addEventListener('resize', calc);
    window.addEventListener('scroll', calc, true);
    return () => {
      window.removeEventListener('resize', calc);
      window.removeEventListener('scroll', calc, true);
    };
  }, [open]);

  function toggle(gid: string) {
    if (currentGroupIds.includes(gid)) {
      removeFromGroup.mutate({ gid, symbol });
    } else {
      addToGroup.mutate({ gid, symbol });
    }
  }

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="group-picker-trigger"
        onClick={() => setOpen((o) => !o)}
        title={
          currentGroupIds.length === 0
            ? '加入分组'
            : `已加入 ${currentGroupIds.length} 个分组`
        }
        aria-haspopup="dialog"
        aria-expanded={open}
        data-testid={`group-picker-${symbol}`}
      >
        {currentGroupIds.length === 0 ? (
          <span aria-hidden>+</span>
        ) : (
          <span className="group-picker-dots">
            {currentGroupIds.slice(0, 3).map((gid) => {
              const g = groups.find((x) => x.id === gid);
              return (
                <span
                  key={gid}
                  className="group-dot"
                  style={{ background: g?.color ?? '#999' }}
                  aria-label={g?.name}
                />
              );
            })}
            {currentGroupIds.length > 3 && (
              <span className="group-picker-more">+{currentGroupIds.length - 3}</span>
            )}
          </span>
        )}
      </button>

      {open &&
        position &&
        createPortal(
          <div
            ref={popoverRef}
            className="group-picker-popover"
            role="dialog"
            aria-label="选择分组"
            style={{ top: position.top, left: position.left }}
            data-testid={`group-picker-popover-${symbol}`}
          >
            <div className="group-picker-header">
              {symbolName ?? symbol}{' '}
              <span className="muted">({symbol})</span>
            </div>
            {groups.length === 0 && (
              <div className="group-picker-empty muted">暂无分组</div>
            )}
            {groups.map((g) => {
              const checked = currentGroupIds.includes(g.id);
              return (
                <label
                  key={g.id}
                  className={`group-picker-row ${checked ? 'checked' : ''}`}
                >
                  <input
                    type="checkbox"
                    checked={checked}
                    onChange={() => toggle(g.id)}
                  />
                  {g.color && (
                    <span
                      className="group-dot"
                      style={{ background: g.color }}
                    />
                  )}
                  <span className="group-picker-name">{g.name}</span>
                  <span className="muted group-picker-count">{g.count}</span>
                </label>
              );
            })}
            {onCreate && (
              <button
                type="button"
                className="group-picker-new"
                onClick={() => {
                  setOpen(false);
                  onCreate();
                }}
              >
                + 新建分组
              </button>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}
