/**
 * HeaderBar — shared top bar used by every authenticated page.
 *
 *   ┌─────────────────────────────────────────────────────────┐
 *   │ {title} │ 全局搜索 股票/策略/会话  │ 🌞 🔔 ℹ │ email │
 *   └─────────────────────────────────────────────────────────┘
 *
 * Originally lived inside the Home page (Pen P04 + rev); extracted so
 * every page can show the same chrome without duplicating the SVG
 * icons, the theme toggle or the unread badge wiring.
 *
 * Theme persistence writes to `stock-pilot.theme` (mirrors the value
 * already used by `useTheme`).
 */

import { useState } from 'react';
import { Link } from 'react-router-dom';

import { useSessionStore } from '../auth/store';
import { useMessagesUnread } from '../hooks/useMessagesUnread';
import styles from './HeaderBar.module.css';

type ResolvedTheme = 'light' | 'dark';

function readResolvedTheme(): ResolvedTheme {
  if (typeof document === 'undefined') return 'light';
  return document.documentElement.getAttribute('data-theme') === 'dark'
    ? 'dark'
    : 'light';
}

interface HeaderBarProps {
  /** Page title shown on the left, e.g. "首页" / "市场看板". */
  title: string;
}

export default function HeaderBar({ title }: HeaderBarProps) {
  const email = useSessionStore((s) => s.email);
  const unread = useMessagesUnread();
  const unreadCount = unread.data?.unread ?? 0;
  const [theme, setTheme] = useState<ResolvedTheme>(() => readResolvedTheme());

  const toggleTheme = () => {
    const next: ResolvedTheme = theme === 'dark' ? 'light' : 'dark';
    document.documentElement.setAttribute('data-theme', next);
    window.localStorage.setItem('stock-pilot.theme', next);
    setTheme(next);
  };

  return (
    <header className={styles.headerBar} data-testid="header-bar">
      <h2 className={styles.headerTitle}>{title}</h2>

      <div className={styles.headerSearch}>
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="11" cy="11" r="7" />
          <path d="M21 21l-4.5-4.5" />
        </svg>
        <input
          type="search"
          placeholder="全局搜索 股票 / 策略 / 会话"
          aria-label="全局搜索"
          data-testid="global-search"
        />
      </div>

      <div className={styles.headerActions}>
        {email && <span className={styles.headerEmail}>{email}</span>}
        <button
          type="button"
          className={styles.headerIconBtn}
          onClick={toggleTheme}
          aria-label="切换主题"
          title="切换主题"
          data-testid="theme-toggle"
        >
          {theme === 'dark' ? (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="12" cy="12" r="4" />
              <path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M5.6 18.4L7 17M17 7l1.4-1.4" />
            </svg>
          ) : (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M20 14a8 8 0 1 1-9-10 6.5 6.5 0 0 0 9 10z" />
            </svg>
          )}
        </button>
        <Link
          to="/messages"
          className={styles.headerIconBtn}
          aria-label={`消息中心，未读 ${unreadCount}`}
          title="消息中心"
          data-testid="messages-bell"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M6 16V10a6 6 0 1 1 12 0v6l1.5 2H4.5z" />
            <path d="M10 20a2 2 0 0 0 4 0" />
          </svg>
          {unreadCount > 0 && (
            <span
              className={styles.headerIconBadge}
              data-testid="messages-bell-badge"
            >
              {unreadCount > 99 ? '99+' : unreadCount}
            </span>
          )}
        </Link>
        <Link
          to="/about"
          className={styles.headerIconBtn}
          aria-label="关于"
          title="关于"
          data-testid="header-about"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <circle cx="12" cy="12" r="9" />
            <path d="M12 11v6" />
            <circle cx="12" cy="8" r="1" fill="currentColor" />
          </svg>
        </Link>
      </div>
    </header>
  );
}