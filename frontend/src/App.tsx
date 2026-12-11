/**
 * Top-level router (Issue #19 + Issue #25).
 *
 * Layout strategy:
 *   - /login, /register            → standalone (no AppShell)
 *   - /401, /403, /404, /500       → standalone error pages
 *   - /risk                        → standalone (full-screen RiskAckPage)
 *   - everything else              → wrapped in <ProtectedRoute> + <RiskGate>
 *                                   + <AppShell>
 *
 * RiskGate is mounted at the outermost layer so it covers every
 * authenticated route. It's intentionally placed inside the router
 * tree (rather than above it) so router hooks are still available
 * within error pages.
 */

import { Route, Routes } from 'react-router-dom';

import AppShell from './components/AppShell';
import ResolutionGate from './components/ResolutionGate';
import RiskGate from './components/RiskGate';
import { ToastProvider } from './components/Toast';
import { useQuoteStream } from './hooks/useQuoteStream';
import { AnonymousOnly, ProtectedRoute } from './auth/guards';
import BacktestPage from './pages/Backtest';
import ForgotPasswordPage from './pages/ForgotPassword';
import FactorsPage from './pages/Factors';
import HealthProbePage from './pages/HealthProbe';
import AboutPage from './pages/About';
import HomePage from './pages/Home';
import LoginPage from './pages/Login';
import MarketPage from './pages/Market';
import MessagesPage from './pages/Messages';
import OptimizePage from './pages/Optimize';
import NewsPage from './pages/News';
import RegisterPage from './pages/Register';
import RiskAckPage from './pages/Risk';
import SettingsPage from './pages/Settings';
import StockPage from './pages/Stock';
import StockAnalysisPage from './pages/StockAnalysis';
import StrategiesPage from './pages/Strategies';
import StrategyDetailPage from './pages/StrategyDetail';
import WatchlistPage from './pages/Watchlist';
import {
  ForbiddenPage,
  NotFoundPage,
  ServerErrorPage,
  UnauthorizedPage,
} from './pages/Errors';

/**
 * QuoteStreamMount — single mount of the SSE listener inside the
 * authenticated surface. Only renders its children after auth so the
 * EventSource doesn't fire before the user logs in (server requires JWT).
 */
function QuoteStreamMount({ children }: { children: React.ReactNode }) {
  useQuoteStream();
  return <>{children}</>;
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

          {/* Risk acknowledgement — full-screen, no AppShell.
              Gated by ProtectedRoute so anonymous users hit /login. */}
          <Route
            path="/risk"
            element={
              <ProtectedRoute>
                <RiskAckPage />
              </ProtectedRoute>
            }
          />

          {/* Authenticated surface — AppShell layout with the side nav.
              Wrapped in QuoteStreamMount so the SSE listener only fires
              after the user is authenticated. */}
          <Route
            element={
              <ProtectedRoute>
                <RiskGate>
                  <QuoteStreamMount>
                    <AppShell />
                  </QuoteStreamMount>
                </RiskGate>
              </ProtectedRoute>
            }
          >
            <Route index element={<HomePage />} />
            <Route path="/market" element={<MarketPage />} />
            <Route path="/watchlist" element={<WatchlistPage />} />
            <Route path="/stocks/:code" element={<StockPage />} />
            <Route path="/stocks/:code/analysis" element={<StockAnalysisPage />} />
            <Route path="/strategies" element={<StrategiesPage />} />
            <Route path="/strategies/:id" element={<StrategyDetailPage />} />
            <Route path="/factors" element={<FactorsPage />} />
            <Route path="/backtest" element={<BacktestPage />} />
            {/* M7 —— 参数优化与滚动样本外（方案 §8.10）。 */}
            <Route path="/optimize" element={<OptimizePage />} />
            <Route path="/optimize/:id" element={<OptimizePage />} />
            <Route path="/walk-forward/:id" element={<OptimizePage />} />
            <Route path="/news" element={<NewsPage />} />
            <Route path="/messages" element={<MessagesPage />} />
            <Route path="/settings" element={<SettingsPage />} />
            <Route path="/about" element={<AboutPage />} />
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
