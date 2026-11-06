/**
 * Search box, backed by `instrumentsApi.search` three-layer matching.
 *
 *   onPick(hit)        — fired when the user clicks the stock row
 *                        (opens the quote preview).
 *   onAdd(hit)         — fired when the user clicks the trailing `+`
 *                        button. Optional; when omitted the trailing
 *                        slot is hidden entirely.
 *   onAddToGroup(hit, groupId) — fired when the user picks a group in
 *                        the trailing folder menu. Optional; when
 *                        omitted the folder button is hidden.
 *   watchedCodes       — set of stock codes already in the user's
 *                        watchlist. When the hit's code is in this set
 *                        the row shows a non-interactive `✓` (already
 *                        added) plus a link to the full detail page.
 *
 * Result row layout:
 *
 *   ┌──────────────────────────────────────────────────────┐
 *   │ 300433.SZ  蓝思科技 [创]              ＋    ▣+       │
 *   │ 000636.SZ  风华高科                   ✓    ▣↗       │
 *   └──────────────────────────────────────────────────────┘
 *   │ code    name + board tag        add  add-to-group    │
 *   │                                     ✓  open detail   │
 */

import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useNavigate } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';

import { instrumentsApi, type InstrumentHit } from '../../api/instruments';
import type { WatchlistGroup } from '../../api/watchlist';
import { boardTagOf, formatSymbol } from '../../lib/board';

import styles from './StockSearchBox.module.css';

export interface StockSearchBoxProps {
  onPick: (hit: InstrumentHit) => void;
  onAdd?: (hit: InstrumentHit) => void;
  onAddToGroup?: (hit: InstrumentHit, groupId: string) => void;
  watchedCodes?: Set<string>;
  groups?: WatchlistGroup[];
  assetTypes?: 'stock,etf,index' | 'stock,etf' | 'stock';
  placeholder?: string;
  testId?: string;
}

/** Folder-with-plus glyph — "add this stock to a group". */
function FolderPlusIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
      <path d="M12 11v6" />
      <path d="M9 14h6" />
    </svg>
  );
}

/** Box-with-arrow glyph — "open the full detail page". */
function BoxArrowIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
      <path d="M15 3h6v6" />
      <path d="M10 14L21 3" />
    </svg>
  );
}

interface GroupMenuProps {
  groups: WatchlistGroup[];
  /** The trigger button — the menu is positioned relative to it. */
  anchor: HTMLElement | null;
  onSelect: (groupId: string) => void;
  onClose: () => void;
  testId: string;
}

/**
 * Group picker popup. Rendered through a portal so the dropdown list's
 * `overflow-y: auto` cannot clip it; positioned below the trigger and
 * flipped upward when there is not enough room.
 */
function GroupMenu({ groups, anchor, onSelect, onClose, testId }: GroupMenuProps) {
  const [position, setPosition] = useState<{ top: number; left: number } | null>(
    null,
  );
  const menuRef = useRef<HTMLDivElement>(null);

  useLayoutEffect(() => {
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const el = menuRef.current;
    const height = el?.offsetHeight ?? 120;
    const width = el?.offsetWidth ?? 160;
    const spaceBelow = window.innerHeight - rect.bottom;
    const top =
      spaceBelow < height + 12 ? Math.max(8, rect.top - height - 4) : rect.bottom + 4;
    const left = Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8));
    setPosition({ top, left });
  }, [anchor]);

  useEffect(() => {
    function onDown(e: MouseEvent) {
      const t = e.target as Node | null;
      if (t && menuRef.current?.contains(t)) return;
      if (t && anchor?.contains(t)) return;
      onClose();
    }
    function onEsc(e: KeyboardEvent) {
      if (e.key === 'Escape') onClose();
    }
    document.addEventListener('mousedown', onDown);
    document.addEventListener('keydown', onEsc);
    return () => {
      document.removeEventListener('mousedown', onDown);
      document.removeEventListener('keydown', onEsc);
    };
  }, [onClose, anchor]);

  return createPortal(
    <div
      ref={menuRef}
      className={styles.groupMenu}
      role="menu"
      aria-label="选择分组"
      style={{
        position: 'fixed',
        top: position?.top ?? -9999,
        left: position?.left ?? -9999,
      }}
      data-testid={testId}
    >
      {groups.length === 0 && (
        <div className={styles.groupEmpty}>暂无分组</div>
      )}
      {groups.map((g) => (
        <button
          key={g.id}
          type="button"
          role="menuitem"
          className={styles.groupItem}
          onClick={() => onSelect(g.id)}
        >
          {g.color && (
            <span className={styles.dot} style={{ background: g.color }} />
          )}
          <span className={styles.groupName}>{g.name}</span>
          <span className={styles.groupCount}>{g.count}</span>
        </button>
      ))}
    </div>,
    document.body,
  );
}

export function StockSearchBox({
  onPick,
  onAdd,
  onAddToGroup,
  watchedCodes,
  groups = [],
  assetTypes = 'stock,etf,index',
  placeholder = '代码 / 名称 / 拼音',
  testId = 'stock-search',
}: StockSearchBoxProps) {
  const [q, setQ] = useState('');
  const [groupMenuFor, setGroupMenuFor] = useState<string | null>(null);
  const [groupAnchor, setGroupAnchor] = useState<HTMLElement | null>(null);
  const navigate = useNavigate();
  const search = useQuery({
    queryKey: ['instrument-search', q, assetTypes],
    queryFn: () => instrumentsApi.search(q, 20, assetTypes),
    enabled: q.trim().length > 0,
    staleTime: 30_000,
  });

  return (
    <div className={styles.box} data-testid={testId}>
      <input
        type="search"
        className={styles.input}
        placeholder={placeholder}
        value={q}
        onChange={(e) => setQ(e.target.value)}
      />
      {q.trim().length > 0 && (
        <ul className={styles.results}>
          {(search.data?.results ?? []).map((hit) => {
            const inWatchlist = watchedCodes?.has(hit.code) ?? false;
            const tag = boardTagOf(hit.code);
            return (
              <li key={hit.code} className={styles.item}>
                <button
                  type="button"
                  className={styles.row}
                  onClick={() => onPick(hit)}
                  data-testid={`stock-search-row-${hit.code}`}
                >
                  <span className={`mono ${styles.code}`}>
                    {formatSymbol(hit.code)}
                  </span>
                  <span className={styles.name}>{hit.name}</span>
                  {tag && (
                    <span
                      className={`${styles.tag} ${
                        tag.tone === 'chinext'
                          ? styles.tagChinext
                          : tag.tone === 'star'
                            ? styles.tagStar
                            : styles.tagBj
                      }`}
                      title={tag.label}
                    >
                      {tag.label}
                    </span>
                  )}
                </button>
                {inWatchlist ? (
                  <>
                    <span
                      className={styles.added}
                      aria-label={`${hit.name} 已在自选`}
                      title="已在自选"
                      data-testid={`stock-search-added-${hit.code}`}
                    >
                      ✓
                    </span>
                    <button
                      type="button"
                      className={styles.iconBtn}
                      onClick={() => navigate(`/stocks/${hit.code}`)}
                      aria-label={`打开 ${hit.name} 完整详情页`}
                      title="查看完整详情"
                      data-testid={`stock-search-open-${hit.code}`}
                    >
                      <BoxArrowIcon />
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      type="button"
                      className={styles.add}
                      onClick={() => onAdd?.(hit)}
                      aria-label={`添加 ${hit.name} 到自选`}
                      title="添加到自选"
                      data-testid={`stock-search-add-${hit.code}`}
                    >
                      ＋
                    </button>
                    {onAddToGroup && (
                      <button
                        type="button"
                        className={styles.iconBtn}
                        onClick={(e) => {
                          if (groupMenuFor === hit.code) {
                            setGroupMenuFor(null);
                            setGroupAnchor(null);
                          } else {
                            setGroupMenuFor(hit.code);
                            setGroupAnchor(e.currentTarget);
                          }
                        }}
                        aria-label={`将 ${hit.name} 加入分组`}
                        title="加入分组"
                        aria-haspopup="menu"
                        aria-expanded={groupMenuFor === hit.code}
                        data-testid={`stock-search-group-${hit.code}`}
                      >
                        <FolderPlusIcon />
                      </button>
                    )}
                  </>
                )}
              </li>
            );
          })}
          {search.data?.results.length === 0 && (
            <li className={styles.empty}>无匹配</li>
          )}
        </ul>
      )}
      {groupMenuFor &&
        onAddToGroup &&
        (() => {
          const hit = search.data?.results.find((h) => h.code === groupMenuFor);
          if (!hit) return null;
          return (
            <GroupMenu
              groups={groups}
              anchor={groupAnchor}
              onClose={() => {
                setGroupMenuFor(null);
                setGroupAnchor(null);
              }}
              onSelect={(gid) => {
                setGroupMenuFor(null);
                setGroupAnchor(null);
                onAddToGroup(hit, gid);
              }}
              testId={`stock-search-group-menu-${hit.code}`}
            />
          );
        })()}
    </div>
  );
}
