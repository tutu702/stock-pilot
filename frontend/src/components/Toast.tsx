/**
 * Toast store + view + provider. See Toast.module.css for visual contract.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from 'react';
import styles from './Toast.module.css';

export type ToastVariant = 'error' | 'info' | 'success';

export interface ToastInput {
  variant: ToastVariant;
  title?: string;
  message: string;
  /** Auto-dismiss after this many ms. 0 = sticky. Default 4000. */
  duration?: number;
}

interface ToastItem extends ToastInput {
  id: number;
}

interface ToastApi {
  publish: (t: ToastInput) => void;
  dismiss: (id: number) => void;
  error: (message: string, title?: string) => void;
  info: (message: string, title?: string) => void;
  success: (message: string, title?: string) => void;
}

const ToastCtx = createContext<ToastApi | null>(null);

let nextId = 1;
const subscribers = new Set<(items: ToastItem[]) => void>();
let state: ToastItem[] = [];

function publish(t: ToastInput) {
  const item: ToastItem = { id: nextId++, duration: 4000, ...t };
  state = [...state, item];
  subscribers.forEach((cb) => cb(state));
}

function dismiss(id: number) {
  state = state.filter((t) => t.id !== id);
  subscribers.forEach((cb) => cb(state));
}

export const toast = {
  error: (message: string, title = '错误') => publish({ variant: 'error', title, message }),
  info: (message: string, title?: string) => publish({ variant: 'info', title, message }),
  success: (message: string, title?: string) => publish({ variant: 'success', title, message }),
};

/** Hook for components that prefer the publish() entry point. */
export function useToast(): ToastApi {
  const ctx = useContext(ToastCtx);
  if (ctx) return ctx;
  return {
    publish,
    dismiss,
    error: (message, title) => publish({ variant: 'error', title, message }),
    info: (message, title) => publish({ variant: 'info', title, message }),
    success: (message, title) => publish({ variant: 'success', title, message }),
  };
}

export function ToastProvider({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<ToastItem[]>(state);
  useEffect(() => {
    subscribers.add(setItems);
    return () => {
      subscribers.delete(setItems);
    };
  }, []);

  const api = useMemo<ToastApi>(
    () => ({
      publish,
      dismiss,
      error: (message, title) => publish({ variant: 'error', title, message }),
      info: (message, title) => publish({ variant: 'info', title, message }),
      success: (message, title) => publish({ variant: 'success', title, message }),
    }),
    [],
  );

  const removeOne = useCallback((id: number) => dismiss(id), []);

  return (
    <ToastCtx.Provider value={api}>
      {children}
      <div className={styles.toastRegion} aria-live="polite" aria-atomic="true">
        {items.map((t) => (
          <ToastView key={t.id} toast={t} onDismiss={removeOne} />
        ))}
      </div>
    </ToastCtx.Provider>
  );
}

function ToastView({ toast: item, onDismiss }: { toast: ToastItem; onDismiss: (id: number) => void }) {
  const variantClass =
    item.variant === 'error'
      ? styles.toastError
      : item.variant === 'info'
        ? styles.toastInfo
        : styles.toastSuccess;

  useEffect(() => {
    if (!item.duration || item.duration <= 0) return;
    const t = setTimeout(() => onDismiss(item.id), item.duration);
    return () => clearTimeout(t);
  }, [item.id, item.duration, onDismiss]);

  return (
    <div
      className={`${styles.toast} ${variantClass}`}
      role={item.variant === 'error' ? 'alert' : 'status'}
      data-testid={`toast-${item.variant}`}
    >
      <div style={{ flex: 1 }}>
        {item.title && <p className={styles.title}>{item.title}</p>}
        <p className={styles.body}>{item.message}</p>
      </div>
      <button
        type="button"
        className={styles.dismiss}
        aria-label="关闭通知"
        onClick={() => onDismiss(item.id)}
      >
        ×
      </button>
    </div>
  );
}