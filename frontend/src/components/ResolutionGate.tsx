/**
 * ResolutionGate — PRD §8.4.
 *
 * Stock Pilot is desktop-first; the design baseline is 1280×800. Anything
 * below that gets a friendly full-screen banner telling the user to use
 * a larger screen, instead of trying to scale the UI down and producing a
 * broken layout.
 *
 * Listens to window resize (debounced) so flipping the dev-tools panel
 * open at runtime correctly re-evaluates.
 */

import { useEffect, useState } from 'react';
import styles from './ResolutionGate.module.css';

const MIN_W = 1280;
const MIN_H = 800;

function currentViewport(): { width: number; height: number } {
  return { width: window.innerWidth, height: window.innerHeight };
}

export default function ResolutionGate({ children }: { children: React.ReactNode }) {
  const [size, setSize] = useState<{ width: number; height: number }>(() => ({
    width: typeof window === 'undefined' ? MIN_W : window.innerWidth,
    height: typeof window === 'undefined' ? MIN_H : window.innerHeight,
  }));

  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const onResize = () => {
      // debounce — resize fires many times per second on drag
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => setSize(currentViewport()), 120);
    };
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('resize', onResize);
      if (timer) clearTimeout(timer);
    };
  }, []);

  const tooSmall = size.width < MIN_W || size.height < MIN_H;

  if (!tooSmall) return <>{children}</>;

  return (
    <div className={styles.banner} role="alert" data-testid="resolution-gate">
      <div className={styles.card}>
        <div className={styles.icon} aria-hidden="true">
          🖥️
        </div>
        <h1 className={styles.title}>请使用更大屏幕</h1>
        <p className={styles.body}>
          Stock Pilot 的设计基线是桌面端大屏。在更小的窗口下继续浏览可能导致布局错乱，
          请将浏览器窗口调整到推荐分辨率后再使用。
        </p>
        <code className={styles.spec}>
          ≥ {MIN_W} × {MIN_H}（当前 {size.width} × {size.height}）
        </code>
      </div>
    </div>
  );
}