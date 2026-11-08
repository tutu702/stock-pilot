/**
 * Column-customization drawer (from the right, 360px wide).
 *
 * Layout mirrors the reference design:
 *   - Header: 「自定义列」 + close
 *   - Search box: filters columns by name
 *   - 「已启用 N 列 · 拖拽排序」: the visible columns, drag to reorder
 *   - 「+ 内置列」: builtin columns, grouped and collapsible
 *   - 「扩展股票列」: ext-data columns, grouped and collapsible
 *
 * Changes apply immediately — the table re-renders as the user
 * toggles and reorders. The config is persisted by the container.
 */

import { useMemo, useState } from 'react';

import {
  BUILTIN_COLUMN_DEFS,
  COLUMN_GROUPS,
  EXT_GROUPS,
  extColumnDef,
  extColumnId,
  reorderVisibleColumns,
  type ColumnConfig,
} from '../../lib/watchlist-column-defs';

import styles from './ColumnCustomizer.module.css';

export interface ColumnCustomizerProps {
  open: boolean;
  columns: ColumnConfig[];
  onClose: () => void;
  /** Called on every change — the container applies it to the table. */
  onChange: (next: ColumnConfig[]) => void;
}

export function ColumnCustomizer({
  open,
  columns,
  onClose,
  onChange,
}: ColumnCustomizerProps) {
  const [query, setQuery] = useState('');
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  /** Id of the row currently being dragged (within the visible list). */
  const [dragId, setDragId] = useState<string | null>(null);
  /** Id of the row the pointer is hovering over. */
  const [dropId, setDropId] = useState<string | null>(null);

  const visible = useMemo(() => columns.filter((c) => c.visible), [columns]);

  const q = query.trim().toLowerCase();

  /** Visible columns matching the search, in config order. */
  const visibleFiltered = useMemo(() => {
    if (!q) return visible;
    return visible.filter((c) => labelOf(c.id).toLowerCase().includes(q));
  }, [visible, q]);

  const builtinGroups = useMemo(
    () =>
      COLUMN_GROUPS.map((g) => {
        const cols = BUILTIN_COLUMN_DEFS.filter((d) => d.group === g.id);
        const matched = q
          ? cols.filter((d) => d.label.toLowerCase().includes(q))
          : cols;
        return { ...g, cols: matched };
      }).filter((g) => g.cols.length > 0),
    [q],
  );

  const extGroups = useMemo(
    () =>
      EXT_GROUPS.map((g) => {
        const matched = q
          ? g.fields.filter((f) => f.label.toLowerCase().includes(q))
          : g.fields;
        return { ...g, fields: matched };
      }).filter((g) => g.fields.length > 0),
    [q],
  );

  if (!open) return null;

  function labelOf(id: string): string {
    if (id.startsWith('ext:')) {
      const [, configId, fieldName] = id.split(':');
      const group = EXT_GROUPS.find((g) => g.id === configId);
      return (
        group?.fields.find((f) => f.name === fieldName)?.label ?? fieldName ?? id
      );
    }
    return BUILTIN_COLUMN_DEFS.find((d) => d.id === id)?.label ?? id;
  }

  function isVisible(id: string): boolean {
    return columns.some((c) => c.id === id && c.visible);
  }

  /** Toggle a column on/off; newly enabled columns go to the end. */
  function toggle(id: string) {
    const next = columns.map((c) =>
      c.id === id ? { ...c, visible: !c.visible } : c,
    );
    onChange(next);
  }

  /** Enable an ext column that is not part of the config yet. */
  function enableExt(configId: string, fieldName: string) {
    const id = extColumnId(configId, fieldName);
    if (columns.some((c) => c.id === id)) {
      toggle(id);
      return;
    }
    const def = extColumnDef(
      EXT_GROUPS.find((g) => g.id === configId)!,
      fieldName,
    );
    if (!def) return;
    onChange([
      ...columns,
      { id, source: { type: 'ext', configId, fieldName }, visible: true },
    ]);
  }

  function toggleGroup(gid: string) {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(gid)) next.delete(gid);
      else next.add(gid);
      return next;
    });
  }

  function handleDrop(targetId: string) {
    if (!dragId || dragId === targetId) return;
    const from = visible.findIndex((c) => c.id === dragId);
    const to = visible.findIndex((c) => c.id === targetId);
    if (from < 0 || to < 0) return;
    // Reorder within the visible list; the hidden columns keep their
    // relative order at the tail.
    const next = [...visible];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    onChange(reorderVisibleColumns(columns, next.map((c) => c.id)));
  }

  /** Number of visible columns in a group (for the `n/total` badge). */
  function groupCount(cols: { id: string }[]): string {
    const on = cols.filter((c) => isVisible(c.id)).length;
    return `${on}/${cols.length}`;
  }

  return (
    <div className={styles.backdrop} onClick={onClose}>
      <aside
        className={styles.panel}
        aria-label="自定义列"
        onClick={(e) => e.stopPropagation()}
        data-testid="column-customizer"
      >
        <header className={styles.header}>
          <h3>自定义列</h3>
          <button
            type="button"
            className={styles.close}
            onClick={onClose}
            aria-label="关闭"
          >
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
              <path d="M6 6l12 12" />
              <path d="M18 6L6 18" />
            </svg>
          </button>
        </header>

        <div className={styles.searchWrap}>
          <svg className={styles.searchIcon} width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.5-3.5" />
          </svg>
          <input
            type="search"
            className={styles.search}
            placeholder="搜索列名..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="搜索列名"
          />
        </div>

        <div className={styles.body}>
          {/* ── 已启用 ───────────────────────────────────────────── */}
          <section className={styles.section}>
            <div className={styles.sectionTitle}>
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                <path d="M2 12s3.5-6 10-6 10 6 10 6-3.5 6-10 6-10-6-10-6z" />
                <circle cx="12" cy="12" r="2.6" />
              </svg>
              <span>
                已启用 {visible.length} 列 · 拖拽排序
              </span>
            </div>

            {visibleFiltered.length === 0 ? (
              <p className={styles.emptyHint}>没有匹配的列</p>
            ) : (
              <ul className={styles.enabledList}>
                {visibleFiltered.map((c) => (
                  <li
                    key={c.id}
                    className={`${styles.enabledItem} ${
                      dropId === c.id ? styles.dropTarget : ''
                    }`}
                    draggable
                    onDragStart={() => setDragId(c.id)}
                    onDragEnd={() => {
                      setDragId(null);
                      setDropId(null);
                    }}
                    onDragOver={(e) => {
                      e.preventDefault();
                      setDropId(c.id);
                    }}
                    onDrop={(e) => {
                      e.preventDefault();
                      handleDrop(c.id);
                      setDragId(null);
                      setDropId(null);
                    }}
                    data-testid={`enabled-col-${c.id}`}
                  >
                    <svg className={styles.grip} width="12" height="12" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
                      <circle cx="9" cy="6" r="1.6" />
                      <circle cx="15" cy="6" r="1.6" />
                      <circle cx="9" cy="12" r="1.6" />
                      <circle cx="15" cy="12" r="1.6" />
                      <circle cx="9" cy="18" r="1.6" />
                      <circle cx="15" cy="18" r="1.6" />
                    </svg>
                    <span className={styles.enabledLabel}>{labelOf(c.id)}</span>
                    <button
                      type="button"
                      className={styles.removeBtn}
                      onClick={() => toggle(c.id)}
                      aria-label={`移除 ${labelOf(c.id)}`}
                      title="移出列表"
                    >
                      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
                        <path d="M6 6l12 12" />
                        <path d="M18 6L6 18" />
                      </svg>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          <hr className={styles.divider} />

          {/* ── 内置列 ───────────────────────────────────────────── */}
          <section className={styles.section}>
            <div className={styles.sectionTitle}>
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" aria-hidden="true">
                <path d="M12 5v14" />
                <path d="M5 12h14" />
              </svg>
              <span>内置列</span>
            </div>

            {builtinGroups.map((g) => {
              const isOpen = expanded.has(g.id);
              return (
                <div key={g.id}>
                  <button
                    type="button"
                    className={styles.groupRow}
                    onClick={() => toggleGroup(g.id)}
                    aria-expanded={isOpen}
                    data-testid={`group-${g.id}`}
                  >
                    <svg className={styles.chevron} width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      {isOpen ? <path d="m6 9 6 6 6-6" /> : <path d="m9 6 6 6-6 6" />}
                    </svg>
                    <span className={styles.groupIcon}>{g.icon}</span>
                    <span className={styles.groupLabel}>{g.label}</span>
                    <span className={styles.groupCount}>{groupCount(g.cols)}</span>
                  </button>

                  {isOpen && (
                    <ul className={styles.colList}>
                      {g.cols.map((d) => (
                        <li key={d.id}>
                          <label className={styles.colRow}>
                            <input
                              type="checkbox"
                              checked={isVisible(d.id)}
                              onChange={() => toggle(d.id)}
                              aria-label={`显示 ${d.label}`}
                              data-testid={`toggle-${d.id}`}
                            />
                            <span className={styles.colLabel}>{d.label}</span>
                          </label>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              );
            })}
          </section>

          <hr className={styles.divider} />

          {/* ── 扩展股票列 ───────────────────────────────────────── */}
          <section className={styles.section}>
            <div className={styles.sectionTitle}>
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                <rect x="3" y="4" width="18" height="16" rx="2" />
                <path d="M3 9h18M9 9v11" />
              </svg>
              <span>扩展股票列</span>
            </div>

            {extGroups.map((g) => {
              const isOpen = expanded.has(g.id);
              const defs = g.fields
                .map((f) => extColumnDef(g, f.name))
                .filter((d): d is NonNullable<typeof d> => d !== null);
              return (
                <div key={g.id}>
                  <button
                    type="button"
                    className={styles.groupRow}
                    onClick={() => toggleGroup(g.id)}
                    aria-expanded={isOpen}
                    data-testid={`ext-group-${g.id}`}
                  >
                    <svg className={styles.chevron} width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                      {isOpen ? <path d="m6 9 6 6 6-6" /> : <path d="m9 6 6 6-6 6" />}
                    </svg>
                    <span className={styles.groupIcon}>{g.icon}</span>
                    <span className={styles.groupLabel}>{g.label}</span>
                    <span className={styles.groupCount}>{groupCount(defs)}</span>
                  </button>

                  {isOpen && (
                    <ul className={styles.colList}>
                      {g.fields.map((f) => {
                        const id = extColumnId(g.id, f.name);
                        return (
                          <li key={id}>
                            <label className={styles.colRow}>
                              <input
                                type="checkbox"
                                checked={isVisible(id)}
                                onChange={() => enableExt(g.id, f.name)}
                                aria-label={`显示 ${f.label}`}
                                data-testid={`toggle-${id}`}
                              />
                              <span className={styles.colLabel}>{f.label}</span>
                            </label>
                          </li>
                        );
                      })}
                    </ul>
                  )}
                </div>
              );
            })}
          </section>
        </div>
      </aside>
    </div>
  );
}
