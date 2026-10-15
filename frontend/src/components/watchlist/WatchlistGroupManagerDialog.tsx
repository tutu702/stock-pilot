/**
 * Group CRUD + drag reorder + delete (stocks degrade to ungrouped).
 */

import { useState } from 'react';

import type { WatchlistGroup } from '../../api/watchlist';
import { useCreateGroup, useDeleteGroup, usePatchGroup } from '../../lib/useSharedMutations';

export interface WatchlistGroupManagerDialogProps {
  groups: WatchlistGroup[];
  onClose: () => void;
  onReorder: () => void;
}

export function WatchlistGroupManagerDialog({ groups, onClose }: WatchlistGroupManagerDialogProps) {
  const [newName, setNewName] = useState('');
  const [newColor, setNewColor] = useState('#1e5eff');
  const createGroup = useCreateGroup();
  const patchGroup = usePatchGroup();
  const deleteGroup = useDeleteGroup();

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" role="dialog" aria-label="分组管理" onClick={(e) => e.stopPropagation()}>
        <header className="modal-header">
          <h3>分组管理</h3>
          <button type="button" onClick={onClose} aria-label="关闭">✕</button>
        </header>

        <div className="group-manager-create">
          <input
            type="text"
            placeholder="新分组名"
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
          />
          <input
            type="color"
            value={newColor}
            onChange={(e) => setNewColor(e.target.value)}
            aria-label="颜色"
          />
          <button
            type="button"
            disabled={!newName.trim() || createGroup.isPending}
            onClick={() => {
              createGroup.mutate({ name: newName.trim(), color: newColor });
              setNewName('');
            }}
          >
            新建
          </button>
        </div>

        <ul className="group-manager-list">
          {groups.map((g) => (
            <li key={g.id} className="group-manager-item">
              <input
                type="color"
                value={g.color ?? '#1e5eff'}
                onChange={(e) => patchGroup.mutate({ id: g.id, body: { color: e.target.value } })}
                aria-label="修改颜色"
              />
              <span className="group-manager-name">{g.name}</span>
              <span className="muted group-manager-count">{g.count}</span>
              <button
                type="button"
                className="group-manager-delete"
                onClick={() => {
                  if (confirm(`删除分组 "${g.name}"?该分组下的股票将降级为未分组。`)) {
                    deleteGroup.mutate(g.id);
                  }
                }}
              >
                删除
              </button>
            </li>
          ))}
        </ul>

        <footer className="modal-footer">
          <button type="button" onClick={onClose}>完成</button>
        </footer>
      </div>
    </div>
  );
}
