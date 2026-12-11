/**
 * AppShell — Issue #19 + Issue #25.
 *
 * The fixed sidebar used by every authenticated route:
 *   ┌──────────────────┐
 *   │ Brand  (股小二)   │
 *   ├──────────────────┤
 *   │ Nav              │
 *   │  · 首页          │
 *   │  · 行情          │
 *   │  · ...          │
 *   │                 │
 *   │ 系统            │
 *   │  · 设置         │
 *   │  · 关于         │
 *   ├──────────────────┤
 *   │ User card       │   ← avatar + email + subscription tier + logout
 *   └──────────────────┘
 *
 * Behaviour notes:
 *   - Sidebar collapses 220 → 60 px via localStorage. Persists across
 *     reloads (AC: "collapse persists in localStorage").
 *   - The "消息" entry shows the unread badge inline (Issue #25).
 *   - The user card at the bottom carries email, subscription tier
 *     (专业版) and the logout action.
 */

import { ReactElement, useEffect, useState } from 'react';
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom';

import { useSessionStore } from '../auth/store';
import { useMessagesUnread } from '../hooks/useMessagesUnread';
import { useWatchlistGroups, useWatchlistGroupStats } from '../lib/useSharedQueries';
import { useGroupsInNavQuery } from '../lib/watchlist-nav-pref';
import { resolveGroupColor } from '../lib/watchlist-group-colors';
import styles from './AppShell.module.css';

interface NavEntry {
  to: string;
  label: string;
  icon: ReactElement;
}

const HOME_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M3 11.5L12 4l9 6.5" />
    <path d="M5 10.5V20h5v-5h4v5h5v-9.5" />
  </svg>
);
const MARKET_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M3 20h18" />
    <path d="M6 16V10" />
    <path d="M11 16V6" />
    <path d="M16 16V13" />
    <path d="M21 16V8" />
  </svg>
);
const STAR_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M12 3.5l2.6 5.5 6 .9-4.4 4.2 1.1 6-5.3-2.9-5.3 2.9 1.1-6L3.4 9.9l6-.9z" />
  </svg>
);
const STRATEGY_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <circle cx="12" cy="12" r="8" />
    <circle cx="12" cy="12" r="4" />
    <circle cx="12" cy="12" r="1.2" fill="currentColor" />
  </svg>
);
const BACKTEST_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M4 14a8 8 0 0 1 16 0" />
    <path d="M12 14l5-4" />
    <circle cx="12" cy="14" r="1.4" fill="currentColor" />
    <path d="M4 18h16" />
  </svg>
);
const OPTIMIZE_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M4 18h4l3-8 3 5 2-3h4" />
    <circle cx="8" cy="18" r="1.2" fill="currentColor" />
  </svg>
);
const FACTOR_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M4 19h16" />
    <path d="M7 16v-4" />
    <path d="M12 16V8" />
    <path d="M17 16v-6" />
  </svg>
);
const NEWS_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <rect x="3" y="5" width="14" height="14" rx="1.5" />
    <path d="M17 9h3v8a2 2 0 0 1-2 2" />
    <path d="M6 9h8M6 12h8M6 15h5" />
  </svg>
);
const BELL_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <path d="M6 16V10a6 6 0 1 1 12 0v6l1.5 2H4.5z" />
    <path d="M10 20a2 2 0 0 0 4 0" />
  </svg>
);
const SETTINGS_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <circle cx="12" cy="12" r="3" />
    <path d="M19.4 14.4l1.6.9-1.5 2.6-1.7-.7a7 7 0 0 1-1.9 1.1l-.3 1.7h-3l-.3-1.7a7 7 0 0 1-1.9-1.1l-1.7.7-1.5-2.6 1.6-.9a7 7 0 0 1 0-2.2L7.2 11l1.5-2.6 1.7.7a7 7 0 0 1 1.9-1.1l.3-1.7h3l.3 1.7a7 7 0 0 1 1.9 1.1l1.7-.7L20.8 11l-1.6.9a7 7 0 0 1 0 2.2z" />
  </svg>
);
const ABOUT_ICON = (
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
    <circle cx="12" cy="12" r="9" />
    <path d="M12 11v6" />
    <circle cx="12" cy="8" r="1" fill="currentColor" />
  </svg>
);

const PRIMARY_NAV: NavEntry[] = [
  { to: '/', label: '首页', icon: HOME_ICON },
  { to: '/market', label: '行情', icon: MARKET_ICON },
  { to: '/watchlist', label: '自选', icon: STAR_ICON },
  { to: '/strategies', label: '策略', icon: STRATEGY_ICON },
  { to: '/factors', label: '因子', icon: FACTOR_ICON },
  { to: '/backtest', label: '回测', icon: BACKTEST_ICON },
  { to: '/optimize', label: '优化', icon: OPTIMIZE_ICON },
  { to: '/news', label: '资讯', icon: NEWS_ICON },
  { to: '/messages', label: '消息', icon: BELL_ICON },
];

const SYSTEM_NAV: NavEntry[] = [
  { to: '/settings', label: '设置', icon: SETTINGS_ICON },
  { to: '/about', label: '关于', icon: ABOUT_ICON },
];

const COLLAPSE_KEY = 'stock-pilot.shell.collapsed';
const GROUPS_OPEN_KEY = 'stock-pilot.shell.watchlistGroupsOpen';

/** 窄窗口阈值 —— 与页面里的 @media (max-width: 1100px) 断点对齐。 */
const NARROW_W = 1100;

/**
 * 用户对侧边栏**表过态**吗? null = 没表过 —— 那就跟着窗口宽度走。
 *
 * ★ 早先只有「1 = 收起」这一种读法, 于是「从没点过」与「明确展开过」
 *   分不出来: 窄窗口下侧边栏照样占着 220px, 正文只剩 680px。
 */
function readCollapsedPref(): boolean | null {
  if (typeof window === 'undefined') return null;
  const stored = window.localStorage.getItem(COLLAPSE_KEY);
  if (stored === '1') return true;
  if (stored === '0') return false;
  return null;
}

function isNarrow(): boolean {
  return typeof window !== 'undefined' && window.innerWidth < NARROW_W;
}

/** Whether the watchlist group sub-menu is expanded.
 *
 * The group list is **tucked away by default** — the sidebar keeps its
 * compact shape until the user opens it (the 自选 row is the disclosure
 * toggle). An explicit choice is remembered across reloads; without one
 * the list is only open when the app was loaded straight onto the
 * watchlist page, where the groups are what the user came for.
 */
function readGroupsOpen(): boolean {
  if (typeof window === 'undefined') return false;
  const stored = window.localStorage.getItem(GROUPS_OPEN_KEY);
  if (stored === '1') return true;
  if (stored === '0') return false;
  return window.location.pathname === '/watchlist';
}

/** Format a decimal fraction as a signed percentage. */
function fmtPct(pct: number | null | undefined): string {
  if (pct == null || !Number.isFinite(pct)) return '';
  const v = pct * 100;
  return `${v > 0 ? '+' : ''}${v.toFixed(2)}%`;
}

export default function AppShell() {
  const navigate = useNavigate();
  const [collapsedPref, setCollapsedPref] = useState<boolean | null>(() => readCollapsedPref());
  const [narrow, setNarrow] = useState<boolean>(() => isNarrow());

  // 窗口变窄 / 变宽时跟着走 —— 只在用户没表过态时生效(见 collapsed)。
  useEffect(() => {
    const onResize = () => setNarrow(isNarrow());
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  // 用户表过态就听用户的; 没表过态 —— 窄窗口自动收起, 给正文让出 160px。
  const collapsed = collapsedPref ?? narrow;
  const email = useSessionStore((s) => s.email);
  const clearSession = useSessionStore((s) => s.clearSession);
  const unread = useMessagesUnread();
  const unreadCount = unread.data?.unread ?? 0;

  // Watchlist groups as a sub-menu under 自选 — opt-in via the group
  // manager's「显示在侧边栏」switch. Once enabled, the 自选 row itself
  // collapses / expands the sub-menu.
  const groupsInNav = useGroupsInNavQuery().data ?? false;
  const groupsQuery = useWatchlistGroups();
  const groups = groupsInNav ? (groupsQuery.data ?? []) : [];

  // The sub-menu only exists when the switch is on and the sidebar is
  // expanded — a collapsed sidebar shows icons only.
  const subMenuVisible = groupsInNav && !collapsed && groups.length > 0;
  const [groupsOpen, setGroupsOpen] = useState<boolean>(() => readGroupsOpen());
  const statsQuery = useWatchlistGroupStats(subMenuVisible && groupsOpen);
  const stats = statsQuery.data ?? {};

  // The active group comes from the query string, not from NavLink's
  // `isActive` — every `/watchlist?group=…` link shares the same path, so
  // NavLink would mark all of them active at once.
  const location = useLocation();
  const onWatchlist = location.pathname === '/watchlist';
  const activeGroup = onWatchlist
    ? new URLSearchParams(location.search).get('group') ?? 'all'
    : '';

  const toggleGroups = () => {
    setGroupsOpen((prev) => {
      const next = !prev;
      window.localStorage.setItem(GROUPS_OPEN_KEY, next ? '1' : '0');
      return next;
    });
  };

  const toggle = () => {
    // 从这一刻起是**用户表过态** —— 之后不再跟着窗口宽度走。
    const next = !collapsed;
    setCollapsedPref(next);
    window.localStorage.setItem(COLLAPSE_KEY, next ? '1' : '0');
  };

  const logout = () => {
    clearSession();
    navigate('/login', { replace: true });
  };

  const shellClass = `${styles.shell} ${collapsed ? styles.shellCollapsed : ''}`;
  const userInitial = (email ?? 'U').charAt(0).toUpperCase();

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

        <nav className={styles.nav} aria-label="主要功能">
          {PRIMARY_NAV.map((entry) => {
            const isMessages = entry.to === '/messages';
            const isWatchlist = entry.to === '/watchlist';
            return (
              <div key={entry.to} className={styles.navGroup}>
                {isWatchlist && subMenuVisible ? (
                  /* The 自选 row becomes the sub-menu header: clicking it
                     folds / unfolds the group list. */
                  <button
                    type="button"
                    className={`${styles.navItem} ${styles.navItemToggle} ${
                      activeGroup === 'all' ? styles.navItemActive : ''
                    }`}
                    onClick={toggleGroups}
                    aria-expanded={groupsOpen}
                    aria-controls="watchlist-subnav"
                    data-testid="nav-自选"
                  >
                    <span className={styles.navIcon} aria-hidden="true">
                      {entry.icon}
                    </span>
                    <span className={styles.navLabel}>{entry.label}</span>
                    <span
                      className={styles.navChevron}
                      data-open={groupsOpen ? 'true' : 'false'}
                      aria-hidden="true"
                    >
                      <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                        <path d="M6 9l6 6 6-6" />
                      </svg>
                    </span>
                  </button>
                ) : (
                  <NavLink
                    to={entry.to}
                    end={entry.to === '/'}
                    className={({ isActive }) =>
                      `${styles.navItem} ${isActive ? styles.navItemActive : ''}`
                    }
                    title={collapsed ? entry.label : undefined}
                    data-testid={`nav-${entry.label}`}
                  >
                    <span className={styles.navIcon} aria-hidden="true">
                      {entry.icon}
                    </span>
                    <span
                      className={`${styles.navLabel} ${
                        collapsed ? styles.navLabelHidden : ''
                      }`}
                    >
                      {entry.label}
                    </span>
                    {isMessages && unreadCount > 0 && (
                      <span
                        className={styles.navBadge}
                        data-testid="messages-nav-badge"
                      >
                        {unreadCount > 99 ? '99+' : unreadCount}
                      </span>
                    )}
                  </NavLink>
                )}

                {/* Watchlist groups as a sub-menu under 自选. */}
                {isWatchlist && subMenuVisible && groupsOpen && (
                  <div
                    className={styles.subNav}
                    id="watchlist-subnav"
                    data-testid="watchlist-subnav"
                  >
                    <NavLink
                      to="/watchlist"
                      end
                      className={`${styles.subNavItem} ${
                        activeGroup === 'all' ? styles.active : ''
                      }`}
                      data-active={activeGroup === 'all' ? 'true' : 'false'}
                      data-testid="subnav-all"
                    >
                      <span
                        className={styles.subNavDot}
                        style={{ background: 'var(--color-n-400)' }}
                        aria-hidden="true"
                      />
                      <span className={styles.subNavLabel}>全部</span>
                      <SubNavPct pct={stats.all?.pct} />
                    </NavLink>
                    {groups.map((g) => {
                      const color = resolveGroupColor(g.color);
                      const pct = stats[g.id]?.pct;
                      return (
                        <NavLink
                          key={g.id}
                          to={`/watchlist?group=${g.id}`}
                          className={`${styles.subNavItem} ${
                            activeGroup === g.id ? styles.active : ''
                          }`}
                          title={`${g.name} (${g.count} 只)`}
                          data-active={activeGroup === g.id ? 'true' : 'false'}
                          data-testid={`subnav-group-${g.id}`}
                        >
                          <span
                            className={styles.subNavDot}
                            style={{
                              background: g.color ?? 'var(--color-n-400)',
                            }}
                            aria-hidden="true"
                          />
                          <span
                            className={styles.subNavLabel}
                            data-color={color?.id}
                          >
                            {g.name}
                          </span>
                          <SubNavPct pct={pct} />
                        </NavLink>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })}
        </nav>

        <div className={styles.navSection}>
          <div
            className={`${styles.navSectionLabel} ${
              collapsed ? styles.navSectionLabelHidden : ''
            }`}
          >
            系统
          </div>
          <nav className={styles.nav} aria-label="系统">
            {SYSTEM_NAV.map((entry) => (
              <NavLink
                key={entry.to}
                to={entry.to}
                className={({ isActive }) =>
                  `${styles.navItem} ${isActive ? styles.navItemActive : ''}`
                }
                title={collapsed ? entry.label : undefined}
                data-testid={`nav-${entry.label}`}
              >
                <span className={styles.navIcon} aria-hidden="true">
                  {entry.icon}
                </span>
                <span
                  className={`${styles.navLabel} ${
                    collapsed ? styles.navLabelHidden : ''
                  }`}
                >
                  {entry.label}
                </span>
              </NavLink>
            ))}
          </nav>
        </div>

        <div className={styles.userCard} data-testid="user-card">
          <div className={styles.userAvatar} aria-hidden="true">
            {userInitial}
          </div>
          <div
            className={`${styles.userInfo} ${collapsed ? styles.userInfoHidden : ''}`}
          >
            <div className={styles.userEmail} title={email ?? ''}>
              {email ?? '未登录'}
            </div>
            <button
              type="button"
              className={styles.userTier}
              aria-label="专业版"
            >
              专业版
            </button>
          </div>
          <button
            type="button"
            className={styles.userLogout}
            onClick={logout}
            aria-label="退出登录"
            title="退出登录"
            data-testid="logout-btn"
          >
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M14 4h4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-4" />
              <path d="M10 17l-5-5 5-5" />
              <path d="M15 12H5" />
            </svg>
          </button>
        </div>

        <button
          type="button"
          className={styles.collapseBtn}
          onClick={toggle}
          aria-label={collapsed ? '展开侧栏' : '收起侧栏'}
          aria-expanded={!collapsed}
          title={collapsed ? '展开侧栏' : '收起侧栏'}
        >
          <span aria-hidden="true">{collapsed ? '»' : '«'}</span>
          <span
            className={`${styles.collapseLabel} ${
              collapsed ? styles.collapseLabelHidden : ''
            }`}
          >
            收起
          </span>
        </button>
      </aside>

      <main className={styles.content}>
        <div className={styles.contentInner}>
          <Outlet />
        </div>
      </main>
    </div>
  );
}

/**
 * The average change of one group, rendered on the right of its
 * sub-menu row. Renders nothing when the group has no quote data.
 */
function SubNavPct({ pct }: { pct: number | null | undefined }) {
  const text = fmtPct(pct);
  if (!text) return null;
  const cls = pct == null ? '' : pct > 0 ? styles.pctUp : pct < 0 ? styles.pctDown : '';
  return (
    <span className={`${styles.subNavPct} ${cls}`} data-testid="subnav-pct">
      {text}
    </span>
  );
}
