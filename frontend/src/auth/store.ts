/**
 * Session store — Zustand-backed JWT/session state.
 *
 * Issue #19 scopes this to in-memory tokens + localStorage persistence.
 * Issue #20 (frontend-auth) will add the actual login/register/forgot
 * flows that populate this state.
 *
 * Storage strategy:
 *   - access_token   in memory only (XSS blast-radius)
 *   - refresh_token  in localStorage (Issue #20 will rotate these)
 *   - session info   in localStorage so the user survives a hard refresh
 */

import { create } from 'zustand';
import { persist, createJSONStorage } from 'zustand/middleware';

interface SessionState {
  /** Bearer token for authenticated API calls. */
  accessToken: string | null;
  /** Long-lived refresh token; opaque to JS callers. */
  refreshToken: string | null;
  userId: string | null;
  email: string | null;
  nickname: string | null;

  setSession: (s: {
    accessToken: string;
    refreshToken: string;
    userId: string;
    email: string;
    nickname: string;
  }) => void;
  clearSession: () => void;
}

/**
 * The session state is split: tokens live in `useSessionStore` (memory),
 * the user info lives in `useSessionStore` too but is persisted via
 * `persist()` for hard-refresh survival. We exclude the access token from
 * persistence — refresh tokens survive across sessions but access tokens
 * are short-lived and must be re-minted on reload.
 */
export const useSessionStore = create<SessionState>()(
  persist(
    (set) => ({
      accessToken: null,
      refreshToken: null,
      userId: null,
      email: null,
      nickname: null,

      setSession: (s) =>
        set({
          accessToken: s.accessToken,
          refreshToken: s.refreshToken,
          userId: s.userId,
          email: s.email,
          nickname: s.nickname,
        }),

      clearSession: () =>
        set({
          accessToken: null,
          refreshToken: null,
          userId: null,
          email: null,
          nickname: null,
        }),
    }),
    {
      name: 'stock-pilot.session',
      storage: createJSONStorage(() => localStorage),
      // Persist only the durable half — never the access token.
      partialize: (s) => ({
        refreshToken: s.refreshToken,
        userId: s.userId,
        email: s.email,
        nickname: s.nickname,
      }),
    },
  ),
);

/** Convenience selector — true iff an access token is in memory. */
export const selectIsAuthenticated = (s: SessionState): boolean =>
  Boolean(s.accessToken);

/** Test seam — resets the store to the initial state. */
export function __resetSessionForTests(): void {
  useSessionStore.getState().clearSession();
}