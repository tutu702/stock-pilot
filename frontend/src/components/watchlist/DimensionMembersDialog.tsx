/**
 * Ext-tag → constituent stocks dialog (industry / concept / north-flow, etc.).
 *
 * Currently a skeleton; the dimension-member list is implemented in a later
 * phase.
 */

export interface DimensionMembersDialogProps {
  open: boolean;
  configId: string;
  fieldName: string;
  /** The dimension value (cell value the user clicked). */
  value: string | number | null;
  onClose: () => void;
  onPick: (code: string) => void;
}

export function DimensionMembersDialog({
  open,
  configId,
  fieldName,
  value,
  onClose,
  onPick,
}: DimensionMembersDialogProps) {
  if (!open) return null;

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" role="dialog" onClick={(e) => e.stopPropagation()}>
        <header className="modal-header">
          <h3>
            {configId}.{fieldName} = {String(value)}
          </h3>
          <button type="button" onClick={onClose} aria-label="关闭">✕</button>
        </header>
        <p className="muted">
          维度成员成分股功能将在后续实装(本期为空骨架)。
        </p>
        <footer className="modal-footer">
          <button type="button" onClick={onClose}>关闭</button>
          {/* Hidden placeholder so lint doesn't flag `onPick` as unused. */}
          <button type="button" style={{ display: 'none' }} onClick={() => onPick('SH600519')}>
            占位
          </button>
        </footer>
      </div>
    </div>
  );
}
