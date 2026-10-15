/**
 * Modal wrapper around `StockDetailContent`. Click backdrop or the
 * close button to dismiss.
 */
import { StockDetailContent } from '../../pages/Stock';

export interface StockDetailDialogProps {
  /** Stock code to display. Empty string renders nothing. */
  code: string | null;
  onClose: () => void;
}

export function StockDetailDialog({ code, onClose }: StockDetailDialogProps) {
  if (!code) return null;

  return (
    <div
      className="stock-detail-backdrop"
      onClick={onClose}
      role="presentation"
    >
      <div
        className="stock-detail-modal"
        role="dialog"
        aria-label="股票行情"
        onClick={(e) => e.stopPropagation()}
      >
        <StockDetailContent code={code} onClose={onClose} />
      </div>
    </div>
  );
}