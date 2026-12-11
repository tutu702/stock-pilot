/**
 * ResolutionGate —— 只在**真正的地板**以下拦人。
 *
 * ★ 实测: 902×1029 的窗口被「请使用更大屏幕」整屏挡住 —— 什么也做不了。
 *   而页面早已按 720 / 900 / 960 / 1100px 逐级做了窄屏适配, 侧边栏在窄
 *   窗口下还会自动收起(AppShell)。1280×800 是**设计基线**, 不是可用性
 *   下限 —— 把它当门槛用, 等于把那些适配全废掉。
 */

import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import ResolutionGate from '../components/ResolutionGate';

function setViewport(width: number, height: number): void {
  Object.defineProperty(window, 'innerWidth', {
    writable: true,
    configurable: true,
    value: width,
  });
  Object.defineProperty(window, 'innerHeight', {
    writable: true,
    configurable: true,
    value: height,
  });
}

function renderGate() {
  return render(
    <ResolutionGate>
      <div data-testid="app">应用</div>
    </ResolutionGate>,
  );
}

beforeEach(() => setViewport(1280, 800));
afterEach(() => vi.useRealTimers());

describe('ResolutionGate', () => {
  it('渲染应用 —— 设计基线 1280×800', () => {
    renderGate();
    expect(screen.getByTestId('app')).toBeInTheDocument();
    expect(screen.queryByTestId('resolution-gate')).not.toBeInTheDocument();
  });

  it('渲染应用 —— 902×1029(实测被整屏挡住的那个窗口)', () => {
    setViewport(902, 1029);
    renderGate();
    expect(screen.getByTestId('app')).toBeInTheDocument();
    expect(screen.queryByTestId('resolution-gate')).not.toBeInTheDocument();
  });

  it('仍然拦住真正没法用的窗口(低于 720×480)', () => {
    setViewport(640, 400);
    renderGate();
    expect(screen.getByTestId('resolution-gate')).toBeInTheDocument();
    expect(screen.queryByTestId('app')).not.toBeInTheDocument();
  });

  it('窗口尺寸变了会重新判定', () => {
    vi.useFakeTimers();
    setViewport(1280, 800);
    renderGate();
    expect(screen.getByTestId('app')).toBeInTheDocument();

    setViewport(640, 400);
    act(() => {
      window.dispatchEvent(new Event('resize'));
      // 组件对 resize 做了 120ms 去抖
      vi.advanceTimersByTime(200);
    });
    expect(screen.getByTestId('resolution-gate')).toBeInTheDocument();
  });
});
