/**
 * Group manager dialog — CRUD, colour palette, reorder, sidebar toggle.
 *
 * Layout (mirrors the reference design):
 *
 *   管理自选分组
 *   删除分组不会删除其中的股票
 *   ─────────────────────────────────────────
 *   显示在侧边栏                 [toggle]
 *   开启后可在左侧菜单展开分组子菜单
 *   ─────────────────────────────────────────
 *   [新分组名称            ]  [ + 新建 ]
 *   分组颜色  ● ● ● ● ● ● ● ● ● ● ● ●
 *   ─────────────────────────────────────────
 *   ▎科技            0 只   ⌃ ⌄  ✎  🗑
 *   ▎医药            0 只   ⌃ ⌄  ✎  🗑
 *
 * The reorder arrows swap a group with its neighbour and persist the
 * new order through `PUT /watchlist/groups/reorder`.
 *
 * Deleting a group is confirmed **inline** (the row turns into a
 * prompt) instead of a native `confirm()` dialog — the native one
 * blocks the whole window and breaks the dark theme.
 *
 * Renaming also edits the colour: the editing row grows a palette, and
 * saving persists name + colour in one PATCH.
 */

import { useState } from 'react';

import type { WatchlistGroup } from '../../api/watchlist';
import {
  useCreateGroup,
  useDeleteGroup,
  usePatchGroup,
  useReorderGroups,
} from '../../lib/useSharedMutations';
import {
  DEFAULT_GROUP_COLOR,
  GROUP_COLORS,
  resolveGroupColor,
} from '../../lib/watchlist-group-colors';

import styles from './WatchlistGroupManagerDialog.module.css';

export interface WatchlistGroupManagerDialogProps {
  groups: WatchlistGroup[];
  /** Whether the groups are shown as a sub-menu in the left sidebar. */
  groupsInNav: boolean;
  /** Toggle the sidebar sub-menu. */
  onToggleGroupsInNav: (next: boolean) => void;
  onClose: () => void;
}

/** Maximum length of a group name — matches the backend's limit. */
const NAME_MAX = 24;

/** Chevron-up glyph — move the group one slot up. */
function ChevronUpIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m6 15 6-6 6 6" />
    </svg>
  );
}

/** Chevron-down glyph — move the group one slot down. */
function ChevronDownIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m6 9 6 6 6-6" />
    </svg>
  );
}

/** Pencil glyph — rename the group. */
function PencilIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 20h9" />
      <path d="M16.5 3.5a2.12 2.12 0 0 1 3 3L7 19l-4 1 1-4Z" />
    </svg>
  );
}

/** Trash glyph — delete the group. */
function TrashIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3 6h18" />
      <path d="M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2" />
      <path d="M19 6v14a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V6" />
      <path d="M10 11v6M14 11v6" />
    </svg>
  );
}

/** Check glyph — save the rename. */
function CheckIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m4 12 5 5L20 6" />
    </svg>
  );
}

/** Cross glyph — cancel the rename / the delete confirmation. */
function CrossIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
      <path d="M6 6l12 12" />
      <path d="M18 6L6 18" />
    </svg>
  );
}

/** The twelve-swatch colour palette. */
function ColorPalette({
  value,
  onChange,
  testIdPrefix,
}: {
  value: string;
  onChange: (hex: string) => void;
  testIdPrefix: string;
}) {
  return (
    <div className={styles.palette} role="radiogroup" aria-label="分组颜色">
      {GROUP_COLORS.map((c) => {
        const active = value.toLowerCase() === c.hex.toLowerCase();
        return (
          <button
            key={c.id}
            type="button"
            role="radio"
            aria-checked={active}
            aria-label={c.label}
            title={c.label}
            className={`${styles.swatch} ${active ? styles.swatchActive : ''}`}
            style={{ background: c.hex }}
            onClick={() => onChange(c.hex)}
            data-testid={`${testIdPrefix}-${c.id}`}
          />
        );
      })}
    </div>
  );
}

export function WatchlistGroupManagerDialog({
  groups,
  groupsInNav,
  onToggleGroupsInNav,
  onClose,
}: WatchlistGroupManagerDialogProps) {
  const [newName, setNewName] = useState('');
  const [newColor, setNewColor] = useState(DEFAULT_GROUP_COLOR);
  /** Id of the group being renamed inline. */
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editingName, setEditingName] = useState('');
  /** Colour picked in the rename row. */
  const [editingColor, setEditingColor] = useState(DEFAULT_GROUP_COLOR);
  /** Id of the group whose delete confirmation is open. */
  const [deletingId, setDeletingId] = useState<string | null>(null);
  /** Validation / request error shown under the create block. */
  const [error, setError] = useState<string | null>(null);

  const createGroup = useCreateGroup();
  const patchGroup = usePatchGroup();
  const deleteGroup = useDeleteGroup();
  const reorderGroups = useReorderGroups();

  /** Name rules — mirrors the backend's validation. */
  function validateName(name: string): string | null {
    const value = name.trim();
    if (!value) return '请输入分组名称';
    if (value.length > NAME_MAX) return `分组名称不能超过 ${NAME_MAX} 个字符`;
    return null;
  }

  /** Swap a group with its neighbour and persist the new order. */
  function move(groupId: string, dir: -1 | 1) {
    const ids = groups.map((g) => g.id);
    const index = ids.indexOf(groupId);
    const target = index + dir;
    if (index < 0 || target < 0 || target >= ids.length) return;
    [ids[index], ids[target]] = [ids[target], ids[index]];
    reorderGroups.mutate(ids);
  }

  function create() {
    const message = validateName(newName);
    if (message) {
      setError(message);
      return;
    }
    setError(null);
    createGroup.mutate({ name: newName.trim(), color: newColor });
    setNewName('');
    setNewColor(DEFAULT_GROUP_COLOR);
  }

  function commitRename(group: WatchlistGroup) {
    const message = validateName(editingName);
    if (message) {
      setError(message);
      return;
    }
    const name = editingName.trim();
    const color = editingColor.toLowerCase();
    const unchanged =
      name === group.name && color === (group.color ?? '').toLowerCase();
    if (unchanged) {
      setEditingId(null);
      setError(null);
      return;
    }
    patchGroup.mutate({ id: group.id, body: { name, color: editingColor } });
    setEditingId(null);
    setError(null);
  }

  /** Start renaming — the colour picker opens with the current colour. */
  function startEdit(group: WatchlistGroup) {
    setEditingId(group.id);
    setEditingName(group.name);
    setEditingColor(group.color ?? DEFAULT_GROUP_COLOR);
    setDeletingId(null);
    setError(null);
  }

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal"
        role="dialog"
        aria-label="管理自选分组"
        onClick={(e) => e.stopPropagation()}
        data-testid="group-manager"
      >
        <header className={styles.header}>
          <div>
            <h3 className={styles.title}>管理自选分组</h3>
            <p className={styles.subtitle}>删除分组不会删除其中的股票</p>
          </div>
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

        {/* ── 显示在侧边栏 ───────────────────────────────────────── */}
        <div className={styles.toggleRow}>
          <div className={styles.toggleText}>
            <div className={styles.toggleLabel}>显示在侧边栏</div>
            <div className={styles.toggleHint}>开启后可在左侧「自选」下折叠分组子菜单</div>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={groupsInNav}
            aria-label="显示在侧边栏"
            className={`${styles.switch} ${groupsInNav ? styles.switchOn : ''}`}
            onClick={() => onToggleGroupsInNav(!groupsInNav)}
            data-testid="groups-in-nav-switch"
          >
            <span className={styles.switchKnob} />
          </button>
        </div>

        {/* ── 新建 ───────────────────────────────────────────────── */}
        <div className={styles.createBlock}>
          <div className={styles.createRow}>
            <input
              type="text"
              className={styles.nameInput}
              placeholder="新分组名称"
              value={newName}
              maxLength={NAME_MAX}
              onChange={(e) => setNewName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') create();
              }}
              aria-label="新分组名称"
              data-testid="group-new-name"
            />
            <button
              type="button"
              className={styles.createBtn}
              disabled={!newName.trim() || createGroup.isPending}
              onClick={create}
              data-testid="group-create"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true">
                <path d="M12 5v14" />
                <path d="M5 12h14" />
              </svg>
              新建
            </button>
          </div>

          <div className={styles.paletteRow}>
            <span className={styles.paletteLabel}>分组颜色</span>
            <ColorPalette
              value={newColor}
              onChange={setNewColor}
              testIdPrefix="group-color"
            />
          </div>

          {error && (
            <p className={styles.error} role="alert" data-testid="group-error">
              {error}
            </p>
          )}
        </div>

        {/* ── 分组列表 ───────────────────────────────────────────── */}
        <div className={styles.list}>
          {groups.length === 0 ? (
            <p className={styles.empty}>暂无自定义分组</p>
          ) : (
            groups.map((g, index) => {
              const color = resolveGroupColor(g.color);
              const isEditing = editingId === g.id;
              const isDeleting = deletingId === g.id;
              return (
                <div
                  key={g.id}
                  className={styles.item}
                  data-testid={`group-item-${g.id}`}
                >
                  <span
                    className={styles.bar}
                    style={{ background: g.color ?? 'var(--color-n-300)' }}
                    aria-hidden="true"
                  />

                  {isEditing ? (
                    <>
                      <div className={styles.editBlock}>
                        <div className={styles.editRow}>
                          <input
                            type="text"
                            className={styles.renameInput}
                            value={editingName}
                            maxLength={NAME_MAX}
                            autoFocus
                            onChange={(e) => setEditingName(e.target.value)}
                            onKeyDown={(e) => {
                              if (e.key === 'Enter') commitRename(g);
                              if (e.key === 'Escape') setEditingId(null);
                            }}
                            onBlur={() => commitRename(g)}
                            aria-label={`重命名 ${g.name}`}
                            data-testid={`group-rename-input-${g.id}`}
                          />
                          <button
                            type="button"
                            className={styles.actionBtn}
                            // Keep the blur handler from committing twice.
                            onMouseDown={(e) => e.preventDefault()}
                            onClick={() => commitRename(g)}
                            aria-label={`保存分组 ${g.name}`}
                            title="保存"
                            data-testid={`group-rename-save-${g.id}`}
                          >
                            <CheckIcon />
                          </button>
                          <button
                            type="button"
                            className={styles.actionBtn}
                            onMouseDown={(e) => e.preventDefault()}
                            onClick={() => {
                              setEditingId(null);
                              setError(null);
                            }}
                            aria-label={`取消重命名 ${g.name}`}
                            title="取消"
                            data-testid={`group-rename-cancel-${g.id}`}
                          >
                            <CrossIcon />
                          </button>
                        </div>
                        <div className={styles.editPalette}>
                          <ColorPalette
                            value={editingColor}
                            onChange={setEditingColor}
                            testIdPrefix={`group-edit-color-${g.id}`}
                          />
                        </div>
                      </div>
                    </>
                  ) : isDeleting ? (
                    <>
                      <span className={styles.deletePrompt}>
                        删除「{g.name}」？
                        {g.count > 0
                          ? ` ${g.count} 只股票将回到未分组。`
                          : ''}
                      </span>
                      <button
                        type="button"
                        className={styles.confirmBtn}
                        disabled={deleteGroup.isPending}
                        onClick={() => {
                          deleteGroup.mutate(g.id);
                          setDeletingId(null);
                        }}
                        data-testid={`group-delete-confirm-${g.id}`}
                      >
                        确认
                      </button>
                      <button
                        type="button"
                        className={styles.actionBtn}
                        onClick={() => setDeletingId(null)}
                        aria-label={`取消删除 ${g.name}`}
                        title="取消"
                        data-testid={`group-delete-cancel-${g.id}`}
                      >
                        <CrossIcon />
                      </button>
                    </>
                  ) : (
                    <>
                      <span className={styles.name} data-color={color?.id}>
                        {g.name}
                      </span>

                      <span className={styles.count}>{g.count} 只</span>

                      <span className={styles.actions}>
                        <button
                          type="button"
                          className={styles.actionBtn}
                          onClick={() => move(g.id, -1)}
                          disabled={index === 0 || reorderGroups.isPending}
                          aria-label={`上移分组 ${g.name}`}
                          title="上移"
                          data-testid={`group-up-${g.id}`}
                        >
                          <ChevronUpIcon />
                        </button>
                        <button
                          type="button"
                          className={styles.actionBtn}
                          onClick={() => move(g.id, 1)}
                          disabled={index === groups.length - 1 || reorderGroups.isPending}
                          aria-label={`下移分组 ${g.name}`}
                          title="下移"
                          data-testid={`group-down-${g.id}`}
                        >
                          <ChevronDownIcon />
                        </button>
                        <button
                          type="button"
                          className={styles.actionBtn}
                          onClick={() => startEdit(g)}
                          aria-label={`编辑分组 ${g.name}`}
                          title="编辑"
                          data-testid={`group-edit-${g.id}`}
                        >
                          <PencilIcon />
                        </button>
                        <button
                          type="button"
                          className={`${styles.actionBtn} ${styles.actionDanger}`}
                          onClick={() => {
                            setDeletingId(g.id);
                            setEditingId(null);
                            setError(null);
                          }}
                          aria-label={`删除分组 ${g.name}`}
                          title="删除"
                          data-testid={`group-delete-${g.id}`}
                        >
                          <TrashIcon />
                        </button>
                      </span>
                    </>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
}
