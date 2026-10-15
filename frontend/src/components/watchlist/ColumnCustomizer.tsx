/**
 * Column-customization side drawer (from right, 500px wide):
 *   - Lists all builtin + ext columns with ↑↓ reorder controls.
 *   - Each row: visibility checkbox / pinned left|right|none / builtin vs ext tag.
 *   - Ext column magnifier → DimensionMembersDialog (callback).
 *   - Bottom "Save" → saveColumnConfig (localStorage + backend user_preference).
 *   - Top "Restore defaults".
 */

import { useEffect, useState } from 'react';

import { api } from '../../api/client';
import { QK } from '../../lib/queryKeys';
import { useQueryClient } from '@tanstack/react-query';

export interface ColumnConfig {
  id: string;
  source: { type: 'builtin' | 'ext'; field?: string; configId?: string; fieldName?: string };
  visible: boolean;
  pinned?: 'left' | 'right' | null;
  candleConfig?: { days: number };
  intradayConfig?: { mode: 'ticks' };
}

export interface ColumnCustomizerProps {
  open: boolean;
  columns: ColumnConfig[];
  onClose: () => void;
  onChange: (next: ColumnConfig[]) => void;
  onReset: () => void;
  /** Callback for clicking the magnifier on an ext field. */
  onDimensionClick?: (configId: string, fieldName: string, value: string | number) => void;
}

export function ColumnCustomizer({
  open,
  columns,
  onClose,
  onChange,
  onReset,
}: ColumnCustomizerProps) {
  const [local, setLocal] = useState<ColumnConfig[]>(columns);
  const [saving, setSaving] = useState(false);
  const qc = useQueryClient();

  // Sync local state when external columns change (e.g. user clicked "Restore defaults").
  useEffect(() => {
    setLocal(columns);
  }, [columns]);

  if (!open) return null;

  function toggleVisible(id: string) {
    setLocal((prev) =>
      prev.map((c) => (c.id === id ? { ...c, visible: !c.visible } : c)),
    );
  }

  function cyclePinned(id: string) {
    setLocal((prev) =>
      prev.map((c) => {
        if (c.id !== id) return c;
        const order: Array<'left' | 'right' | null> = ['left', 'right', null];
        const idx = order.indexOf(c.pinned ?? null);
        return { ...c, pinned: order[(idx + 1) % order.length] };
      }),
    );
  }

  function move(id: string, dir: -1 | 1) {
    setLocal((prev) => {
      const idx = prev.findIndex((c) => c.id === id);
      if (idx < 0) return prev;
      const target = idx + dir;
      if (target < 0 || target >= prev.length) return prev;
      const next = [...prev];
      [next[idx], next[target]] = [next[target], next[idx]];
      return next;
    });
  }

  async function save() {
    setSaving(true);
    try {
      // localStorage immediately, then backend fire-and-forget.
      try {
        localStorage.setItem('watchlistColumns', JSON.stringify(local));
      } catch {
        /* ignore */
      }
      // Sync cache (QK.watchlistColumns)
      qc.setQueryData(QK.watchlistColumns(), local);
      onChange(local);
      try {
        await api.put('/settings/preferences/watchlist-columns', { columns: local });
      } catch (e) {
        // A backend failure does not affect the local copy — user_preference persistence can be retried.
        console.warn('[column-customizer] save to server failed:', e);
      }
      onClose();
    } finally {
      setSaving(false);
    }
  }

  return (
    <div className="drawer-backdrop" onClick={onClose}>
      <aside
        className="drawer column-customizer"
        aria-label="列设置"
        onClick={(e) => e.stopPropagation()}
        data-testid="column-customizer"
      >
        <header className="drawer-header">
          <h3>列设置</h3>
          <button type="button" onClick={onClose} aria-label="关闭">✕</button>
        </header>

        <div className="drawer-actions">
          <button type="button" onClick={onReset}>恢复默认</button>
        </div>

        <ul className="column-list">
          {local.map((c, i) => (
            <li key={c.id} className="column-item">
              <input
                type="checkbox"
                checked={c.visible}
                onChange={() => toggleVisible(c.id)}
                aria-label={`显示 ${c.id}`}
              />
              <button
                type="button"
                className="column-pin"
                onClick={() => cyclePinned(c.id)}
                title={`pinned: ${c.pinned ?? 'none'} (点击切换)`}
              >
                {c.pinned === 'left' && '◀'}
                {c.pinned === 'right' && '▶'}
                {!c.pinned && '·'}
              </button>
              <span className="column-id">{c.id}</span>
              <span className="muted column-source">({c.source.type})</span>
              <button
                type="button"
                className="column-up"
                onClick={() => move(c.id, -1)}
                disabled={i === 0}
                aria-label="上移"
              >
                ↑
              </button>
              <button
                type="button"
                className="column-down"
                onClick={() => move(c.id, 1)}
                disabled={i === local.length - 1}
                aria-label="下移"
              >
                ↓
              </button>
            </li>
          ))}
        </ul>

        <footer className="drawer-footer">
          <button type="button" onClick={onClose}>取消</button>
          <button
            type="button"
            onClick={save}
            disabled={saving}
            data-testid="column-customizer-save"
          >
            {saving ? '保存中…' : '保存'}
          </button>
        </footer>
      </aside>
    </div>
  );
}
