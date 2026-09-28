/**
 * AppShell — Issue #19.
 *
 * The fixed layout used by every authenticated route:
 *   ┌─────────┬──────────────────────────────┐
 *   │ Brand   │  Top bar (user + logout)    │
 *   │         ├──────────────────────────────┤
 *   │ Nav     │                              │
 *   │ (220px) │  Page content                │
 *   │         │                              │
 *   │ ──────  │                              │
 *   │ Collapse│                              │
 *   └─────────┴──────────────────────────────┘
 *
 * Behaviour notes:
 *   - Sidebar collapses 220 → 60 px via the localStorage-backed
 *     `useUiStore`. Persists across reloads (AC: "collapse persists in
 *     localStorage").
 *   - `currentUser.email` is shown in the top bar; logout clears the
 *     session store and routes to /login.
 *   - The 6 menu entries map 1:1 to Issues #22–#25 — placeholders exist
 *     for the not-yet-built routes so the shell renders end-to-end.
 */

import { useState } from 'react';
import { NavLink, Outlet, useNavigate } from 'react-router-dom';

import { useSessionStore } from '../auth/store';
import styles from './AppShell.module.css';

interface NavEntry {
  to: string;
  label: string;
  icon: string;
}

const NAV: NavEntry[] = [
  { to: '/', label: '首页', icon: '🏠' },
  { to: '/market', label: '行情', icon: '📈' },
  { to: '/watchlist', label: '自选', icon: '⭐' },
  { to: '/strategies', label: '策略', icon: '🎯' },
  { to: '/backtest', label: '回测', icon: '🧪' },
  { to: '/settings', label: '设置', icon: '⚙️' },
];

const COLLAPSE_KEY = 'stock-pilot.shell.collapsed';

function readCollapsed(): boolean {
  if (typeof window === 'undefined') return false;
  return window.localStorage.getItem(COLLAPSE_KEY) === '1';
}

export default function AppShell() {
  const navigate = useNavigate();
  const [collapsed, setCollapsed] = useState<boolean>(() => readCollapsed());
  const email = useSessionStore((s) => s.email);
  const clearSession = useSessionStore((s) => s.clearSession);

  const toggle = () => {
    setCollapsed((prev) => {
      const next = !prev;
      window.localStorage.setItem(COLLAPSE_KEY, next ? '1' : '0');
      return next;
    });
  };

  const logout = () => {
    clearSession();
    navigate('/login', { replace: true });
  };

  const shellClass = `${styles.shell} ${collapsed ? styles.shellCollapsed : ''}`;

  return (
    <div className={shellClass} data-testid="app-shell" data-collapsed={collapsed ? 'true' : 'false'}>
      <aside className={styles.sidebar} aria-label="主导航">
        <div className={styles.brand}>
          <div className={styles.brandLogo} aria-hidden="true">
            股
          </div>
          <span className={`${styles.brandText} ${collapsed ? styles.brandTextHidden : ''}`}>
            股小二
          </span>
        </div>

        <nav className={styles.nav}>
          {NAV.map((entry) => (
            <NavLink
              key={entry.to}
              to={entry.to}
              end={entry.to === '/'}
              className={({ isActive }) =>
                `${styles.navItem} ${isActive ? styles.navItemActive : ''}`
              }
              title={collapsed ? entry.label : undefined}
            >
              <span className={styles.navIcon} aria-hidden="true">
                {entry.icon}
              </span>
              <span className={`${styles.navLabel} ${collapsed ? styles.navLabelHidden : ''}`}>
                {entry.label}
              </span>
            </NavLink>
          ))}
        </nav>

        <div className={styles.sidebarFooter}>
          <button
            type="button"
            className={styles.collapseBtn}
            onClick={toggle}
            aria-label={collapsed ? '展开侧栏' : '收起侧栏'}
            aria-expanded={!collapsed}
          >
            <span aria-hidden="true">{collapsed ? '»' : '«'}</span>
            <span className={`${styles.collapseLabel} ${collapsed ? styles.collapseLabelHidden : ''}`}>
              收起
            </span>
          </button>
        </div>
      </aside>

      <header className={styles.topbar}>
        <div /> {/* spacer — left side intentionally empty for now */}
        <div className={styles.topbarRight}>
          {email && <span className={styles.userEmail}>{email}</span>}
          <button
            type="button"
            className={styles.logoutBtn}
            onClick={logout}
            data-testid="logout-btn"
          >
            退出登录
          </button>
        </div>
      </header>

      <main className={styles.content}>
        <div className={styles.contentInner}>
          <Outlet />
        </div>
      </main>
    </div>
  );
}