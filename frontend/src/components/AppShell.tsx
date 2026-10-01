/**
 * AppShell — Issue #19 + Issue #25.
 *
 * The fixed layout used by every authenticated route:
 *   ┌─────────┬──────────────────────────────┐
 *   │ Brand   │  Top bar (unread + logout)  │
 *   │         ├──────────────────────────────┤
 *   │ Nav     │                              │
 *   │ (220px) │  Page content                │
 *   │         │                              │
 *   │ ──────  │                              │
 *   │ Collapse│                              │
 *   └─────────┴──────────────────────────────┘
 *
 * Behaviour notes:
 *   - Sidebar collapses 220 → 60 px via localStorage. Persists across
 *     reloads (AC: "collapse persists in localStorage").
 *   - The 7 menu entries map to Issues #21–#25 plus the home index.
 *   - The top bar carries a messages bell with the unread badge; it
 *     fetches on mount and refetches on window focus via
 *     `useMessagesUnread` (Issue #25 AC §2).
 *   - `currentUser.email` is shown next to the bell; logout clears the
 *     session store and routes to /login.
 */

import { useState } from 'react';
import { Link, NavLink, Outlet, useNavigate } from 'react-router-dom';

import { useSessionStore } from '../auth/store';
import { useMessagesUnread } from '../hooks/useMessagesUnread';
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
  { to: '/news', label: '资讯', icon: '📰' },
  { to: '/messages', label: '消息', icon: '🔔' },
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
  const unread = useMessagesUnread();
  const unreadCount = unread.data?.unread ?? 0;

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
          <Link
            to="/messages"
            className={styles.bellLink}
            aria-label={`消息中心，未读 ${unreadCount}`}
            data-testid="messages-bell"
          >
            <span aria-hidden="true">🔔</span>
            {unreadCount > 0 && (
              <span className={styles.bellBadge} data-testid="messages-bell-badge">
                {unreadCount > 99 ? '99+' : unreadCount}
              </span>
            )}
          </Link>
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