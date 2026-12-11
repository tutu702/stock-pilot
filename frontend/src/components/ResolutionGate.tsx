/**
 * ResolutionGate — PRD §8.4.
 *
 * Stock Pilot is desktop-first; the design baseline is 1280×800. 但那**不是
 * 硬门槛**: 页面已经按 720 / 900 / 960 / 1100px 逐级做了窄屏适配(行情三栏
 * → 单栏、设置双栏 → 单栏、报价窗 → 单列), 侧边栏在窄窗口下还会自动收起
 * (见 AppShell)。原先一低于 1280 就整屏挡住, 等于把这些适配全废掉 ——
 * 用户在 902×1029 的窗口里看到的是一张「请使用更大屏幕」, 什么也做不了。
 *
 * 所以这里只保留**真正的地板** —— 再窄就真的没法用了。
 *
 * Listens to window resize (debounced) so flipping the dev-tools panel
 * open at runtime correctly re-evaluates.
 */

import { useEffect, useState } from 'react';
import styles from './ResolutionGate.module.css';

/**
 * 硬地板 —— 低于它直接拦掉。与 tokens.css 的 --min-supported-* 保持一致。
 *
 * ★ 不要改回 1280×800: 那是**设计基线**, 不是可用性下限。
 */
const MIN_W = 720;
const MIN_H = 480;

/** 设计基线 —— 只写进提示文案, 不拦人。 */
const BASELINE_W = 1280;
const BASELINE_H = 800;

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
          Stock Pilot 的设计基线是 {BASELINE_W} × {BASELINE_H}，但这个窗口已经小到
          无法正常使用了。请把浏览器窗口调大（或收起开发者工具）后再试。
        </p>
        <code className={styles.spec}>
          ≥ {MIN_W} × {MIN_H}（当前 {size.width} × {size.height}）
        </code>
      </div>
    </div>
  );
}