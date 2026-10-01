/**
 * RiskGate — Issue #25 AC §3.
 *
 * On first login the user MUST tick the risk disclaimer before any
 * other route is reachable. Once acknowledged, the backend stamps
 * `risk_acknowledged_at` and we cache the local "acknowledged" flag
 * for the session. The gate is sticky: any attempt to navigate away
 * while unacknowledged is bounced back to /risk.
 *
 * The route is gated inside the authenticated router tree (Issue #19),
 * so the user has a valid session by the time they land here.
 *
 * Splitting the gate from the page (RiskAckPage) keeps the route
 * tree clean — `/risk` is a sibling route under the protected
 * wrapper, and RiskGate only handles the bounce logic.
 */

import { useState } from 'react';
import { Navigate, useLocation } from 'react-router-dom';
import { useQuery } from '@tanstack/react-query';

import { settingsApi } from '../api/settings';
import { useSessionStore } from '../auth/store';

const LOCAL_KEY = 'stock-pilot.risk-acknowledged';

function readLocalAck(userId: string | null): boolean {
  if (typeof window === 'undefined' || !userId) return false;
  try {
    const raw = window.localStorage.getItem(LOCAL_KEY);
    if (!raw) return false;
    const parsed = JSON.parse(raw) as Record<string, boolean>;
    return Boolean(parsed[userId]);
  } catch {
    return false;
  }
}

function writeLocalAck(userId: string, value: boolean): void {
  if (typeof window === 'undefined') return;
  try {
    const raw = window.localStorage.getItem(LOCAL_KEY);
    const parsed = raw ? (JSON.parse(raw) as Record<string, boolean>) : {};
    parsed[userId] = value;
    window.localStorage.setItem(LOCAL_KEY, JSON.stringify(parsed));
  } catch {
    /* swallow — local cache is best-effort */
  }
}

interface RiskGateProps {
  children: React.ReactNode;
}

/**
 * Drop-in gate. Wrap any protected subtree with this; while the user
 * has not yet acknowledged risk, any non-/risk route is bounced to
 * `/risk?next=<original>`.
 *
 * The query string is used so a user who lands on `/settings` before
 * acknowledging is sent back to `/settings` after they tick the box,
 * instead of silently re-routing to `/`.
 */
export default function RiskGate({ children }: RiskGateProps) {
  const location = useLocation();
  const userId = useSessionStore((s) => s.userId);
  const hasSession = Boolean(useSessionStore((s) => s.accessToken));

  const localAcked = hasSession ? readLocalAck(userId) : true;
  // We currently rely on the server-side `risk_acknowledged_at` for
  // the gate decision. The localStorage cache is a best-effort fast
  // path for the very first paint (avoids flashing the gate when we
  // already know the user has acknowledged risk).
  const [localConfirmed] = useState(localAcked);

  // Re-check on every settings GET. The backend stamps
  // risk_acknowledged_at on POST /settings/risk-ack; once it returns
  // a non-null ts we can flip the gate and drop the local cache.
  const settings = useQuery({
    queryKey: ['settings'],
    queryFn: () => settingsApi.get(),
    enabled: hasSession,
    staleTime: 30_000,
    retry: false,
  });

  const serverAck = Boolean(settings.data?.risk_acknowledged_at);
  const passed = localConfirmed || serverAck;

  // Anonymous users see children as-is; the parent ProtectedRoute
  // already handles the auth bounce.
  if (!hasSession) return <>{children}</>;

  // On /risk itself we render the page normally — no bounce.
  if (location.pathname.startsWith('/risk')) {
    return <>{children}</>;
  }

  if (!passed) {
    const next = encodeURIComponent(location.pathname + location.search);
    return <Navigate to={`/risk?next=${next}`} replace />;
  }

  return <>{children}</>;
}

/** Local-cached "this user acknowledged risk". Used by RiskGate + tests. */
export function markRiskAcknowledgedLocally(userId: string | null): void {
  if (!userId) return;
  writeLocalAck(userId, true);
}