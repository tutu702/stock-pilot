/**
 * Auth guard — wraps a route element so only authenticated users see it.
 *
 * Unauthenticated access redirects to /login with a `next` query param
 * so the login flow can route the user back to where they came from.
 *
 * On 401 from any API call, the api client dispatches an
 * `auth:logout` event; AppShell listens and forwards here via the
 * `useEffect` listener so the redirect is automatic (AC: "401 from API
 * triggers automatic logout + redirect").
 */

import { useEffect, type ReactNode } from 'react';
import { Navigate, useLocation } from 'react-router-dom';

import { AUTH_LOGOUT_EVENT } from '../api/client';
import { useSessionStore } from './store';

export function ProtectedRoute({ children }: { children: ReactNode }) {
  const location = useLocation();
  const accessToken = useSessionStore((s) => s.accessToken);
  const clearSession = useSessionStore((s) => s.clearSession);

  // Cross-cutting 401 listener. Any API call that fails with 401 / token
  // expired fires the event; we tear the session down so the next render
  // re-evaluates the guard and bounces to /login.
  useEffect(() => {
    const onLogout = () => clearSession();
    window.addEventListener(AUTH_LOGOUT_EVENT, onLogout);
    return () => window.removeEventListener(AUTH_LOGOUT_EVENT, onLogout);
  }, [clearSession]);

  if (!accessToken) {
    const next = encodeURIComponent(location.pathname + location.search);
    return <Navigate to={`/login?next=${next}`} replace />;
  }

  return <>{children}</>;
}

/** Inverse guard — sends already-authenticated users away from /login. */
export function AnonymousOnly({ children }: { children: ReactNode }) {
  const accessToken = useSessionStore((s) => s.accessToken);
  if (accessToken) {
    return <Navigate to="/" replace />;
  }
  return <>{children}</>;
}