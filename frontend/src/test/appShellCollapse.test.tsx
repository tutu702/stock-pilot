/**
 * AppShell 侧边栏 —— 窄窗口下自动收起。
 *
 * ★ 902px 宽的窗口里, 展开的侧边栏占掉 220px, 正文只剩 680px。所以:
 *   用户**表过态**(点过收起/展开)就听用户的; 没表过态就跟着窗口宽度走。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import AppShell from '../components/AppShell';

vi.mock('../api/watchlist', () => ({
  watchlistApi: {
    groups: vi.fn(async () => []),
    groupStats: vi.fn(async () => ({})),
  },
}));

vi.mock('../api/client', () => ({
  api: {
    get: vi.fn(async () => ({ key: 'watchlist.groups_in_nav', value: false })),
    put: vi.fn(),
  },
}));

vi.mock('../hooks/useMessagesUnread', () => ({
  useMessagesUnread: () => ({ data: { unread: 0 } }),
}));

/**
 * 内存版 Storage —— 装到 window.localStorage 与全局 localStorage 上。
 *
 * ★ Node 26 的实验性全局 localStorage 会遮蔽 jsdom 的实现, 本机这两个都是
 *   undefined(AGENTS.md §7)。装一个假的, 用例就能在任何 Node 版本下跑。
 */
function installFakeStorage(): Storage {
  const map = new Map<string, string>();
  const store = {
    get length() {
      return map.size;
    },
    clear: () => map.clear(),
    getItem: (k: string) => (map.has(k) ? (map.get(k) as string) : null),
    key: (i: number) => Array.from(map.keys())[i] ?? null,
    removeItem: (k: string) => {
      map.delete(k);
    },
    setItem: (k: string, v: string) => {
      map.set(k, String(v));
    },
  } as Storage;
  Object.defineProperty(window, 'localStorage', {
    configurable: true,
    writable: true,
    value: store,
  });
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    writable: true,
    value: store,
  });
  return store;
}

function setViewport(width: number, height = 900): void {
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

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={['/']}>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

beforeEach(() => {
  installFakeStorage();
  setViewport(1440);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('AppShell 窄窗口自动收起', () => {
  it('没表过态 + 窄窗口(902) → 自动收起, 给正文让出 160px', () => {
    setViewport(902);
    render(<AppShell />, { wrapper: makeWrapper() });
    expect(screen.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'true');
  });

  it('没表过态 + 宽窗口(1440) → 保持展开', () => {
    setViewport(1440);
    render(<AppShell />, { wrapper: makeWrapper() });
    expect(screen.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'false');
  });

  it('用户明确展开过 → 窄窗口也听用户的', () => {
    window.localStorage.setItem('stock-pilot.shell.collapsed', '0');
    setViewport(902);
    render(<AppShell />, { wrapper: makeWrapper() });
    expect(screen.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'false');
  });

  it('点一下收起 → 表态并记住(之后不再跟窗口宽度走)', () => {
    setViewport(1440);
    render(<AppShell />, { wrapper: makeWrapper() });

    fireEvent.click(screen.getByRole('button', { name: '收起侧栏' }));
    expect(screen.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'true');
    expect(window.localStorage.getItem('stock-pilot.shell.collapsed')).toBe('1');
  });
});
