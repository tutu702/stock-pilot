/**
 * Top-level router (Issue #19).
 *
 * Layout strategy:
 *   - /login, /register            → standalone (no AppShell)
 *   - /401, /403, /404, /500       → standalone error pages
 *   - everything else              → wrapped in <ProtectedRoute> + <AppShell>
 *
 * ResolutionGate is mounted at the outermost layer so it covers every
 * route. It's intentionally placed inside the router tree (rather than
 * above it) so router hooks are still available within error pages.
 */

import { Route, Routes } from 'react-router-dom';

import AppShell from './components/AppShell';
import ResolutionGate from './components/ResolutionGate';
import { ToastProvider } from './components/Toast';
import { AnonymousOnly, ProtectedRoute } from './auth/guards';
import BacktestPage from './pages/Backtest';
import ForgotPasswordPage from './pages/ForgotPassword';
import HealthProbePage from './pages/HealthProbe';
import HomePage from './pages/Home';
import LoginPage from './pages/Login';
import MarketPage from './pages/Market';
import RegisterPage from './pages/Register';
import StockPage from './pages/Stock';
import StrategiesPage from './pages/Strategies';
import StrategyDetailPage from './pages/StrategyDetail';
import WatchlistPage from './pages/Watchlist';
import {
  ForbiddenPage,
  NotFoundPage,
  ServerErrorPage,
  UnauthorizedPage,
} from './pages/Errors';

function Placeholder({ name }: { name: string }) {
  return (
    <div
      style={{
        padding: '24px',
        background: 'var(--surface-bg)',
        border: '1px solid var(--border-color)',
        borderRadius: 12,
      }}
    >
      <h2 style={{ marginTop: 0 }}>{name}</h2>
      <p style={{ color: 'var(--body-text-muted)' }}>
        该模块将在后续 Issue 中实现。当前页面为 Issue #19 的占位。
      </p>
    </div>
  );
}

export default function App() {
  return (
    <ToastProvider>
      <ResolutionGate>
        <Routes>
          {/* Auth pages — no shell, no guard. */}
          <Route
            path="/login"
            element={
              <AnonymousOnly>
                <LoginPage />
              </AnonymousOnly>
            }
          />
          <Route
            path="/register"
            element={
              <AnonymousOnly>
                <RegisterPage />
              </AnonymousOnly>
            }
          />
          <Route path="/forgot-password" element={<ForgotPasswordPage />} />

          {/* Standalone error pages. */}
          <Route path="/401" element={<UnauthorizedPage />} />
          <Route path="/403" element={<ForbiddenPage />} />
          <Route path="/500" element={<ServerErrorPage />} />

          {/* Authenticated surface — AppShell layout with the side nav. */}
          <Route
            element={
              <ProtectedRoute>
                <AppShell />
              </ProtectedRoute>
            }
          >
            <Route index element={<HomePage />} />
            <Route path="/market" element={<MarketPage />} />
            <Route path="/watchlist" element={<WatchlistPage />} />
            <Route path="/stocks/:code" element={<StockPage />} />
            <Route path="/strategies" element={<StrategiesPage />} />
            <Route path="/strategies/new" element={<StrategyDetailPage />} />
            <Route path="/strategies/:id" element={<StrategyDetailPage />} />
            <Route path="/backtest" element={<BacktestPage />} />
            <Route path="/settings" element={<Placeholder name="设置" />} />
            {/* Tiny sanity-check route, used by Issue #26 smoke tests. */}
            <Route path="/health" element={<HealthProbePage />} />
          </Route>

          {/* 404 — must be last. */}
          <Route path="*" element={<NotFoundPage />} />
        </Routes>
      </ResolutionGate>
    </ToastProvider>
  );
}