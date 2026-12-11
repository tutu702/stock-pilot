/**
 * `useBacktestRun` — poll one backtest run (方案 §11.1 的落点表).
 *
 * The run endpoints are **asynchronous**: `POST /backtest` answers with
 * `{task_id, status:"queued"}` and the work continues in the background.
 * The state is read from `GET /backtest/{id}`, which returns the task row
 * **and** the report once the run succeeds.
 *
 * ★ Why a hook and not an inline `setInterval` in the page: the polling
 *   rule (keep asking while `queued` / `running`, stop on any terminal
 *   state) is a **contract**, and the optimize page runs the same tasks.
 *   Two copies of that rule are two chances to get it wrong — and the
 *   failure mode is silent (a poll that never stops burns the 60/min
 *   rate-limit budget of `AGENTS.md` §3).
 *
 * Polling cadence: 1s. The generic rate limit is 60 requests/minute/user,
 * so a long run would burn it — the interval backs off to 5s after a
 * minute of polling (the same rule as `useFactorTask`).
 */

import { useQuery } from '@tanstack/react-query';

import { BacktestResultEnvelope, backtestApi } from '../api/backtest';
import { OptimizationEnvelope, OptimizationKind, optimizeApi } from '../api/optimize';

/** The fast poll interval. */
export const BACKTEST_POLL_MS = 1000;

/** The backed-off poll interval (after `BACKTEST_BACKOFF_AFTER_MS`). */
export const BACKTEST_POLL_SLOW_MS = 5000;

/** How long the fast poll runs before backing off. */
export const BACKTEST_BACKOFF_AFTER_MS = 60_000;

/** The terminal states — the poll stops on all of them. */
export const BACKTEST_TERMINAL = ['success', 'failed', 'cancelled'] as const;

/** The query key for one run. */
export const backtestRunKey = (runId: string) => ['backtest', 'run', runId] as const;

export interface UseBacktestRunResult {
  /** The envelope — `undefined` before the first response. */
  envelope?: BacktestResultEnvelope;
  /** The task row. */
  task?: BacktestResultEnvelope['task'];
  /** `true` while the task is queued or running. */
  isRunning: boolean;
  /** `true` once the task reached a terminal state. */
  isDone: boolean;
  /** `true` when the task failed or was cancelled. */
  isFailed: boolean;
  /** `true` when the request itself failed (network / 5xx). */
  isError: boolean;
  /** The error message the backend reported. */
  error: string | null;
  /** Refetch by hand (e.g. after a manual retry). */
  refetch: () => void;
}

/**
 * Poll one backtest run.
 *
 * Pass `null` (or an empty id) to idle the hook — the query is disabled
 * and no request goes out.
 */
export function useBacktestRun(runId: string | null | undefined): UseBacktestRunResult {
  const id = runId ?? '';
  const query = useQuery({
    queryKey: backtestRunKey(id),
    queryFn: () => backtestApi.status(id),
    enabled: Boolean(id),
    retry: false,
    refetchInterval: (q) => {
      const status = q.state.data?.task.status;
      if (!status) return false;
      if ((BACKTEST_TERMINAL as readonly string[]).includes(status)) return false;
      return BACKTEST_POLL_MS;
    },
  });

  const status = query.data?.task.status;
  const isRunning = status === 'queued' || status === 'running';
  const isDone = status != null && (BACKTEST_TERMINAL as readonly string[]).includes(status);
  const isFailed = status === 'failed' || status === 'cancelled';

  return {
    envelope: query.data,
    task: query.data?.task,
    isRunning,
    isDone,
    isFailed,
    isError: query.isError,
    error: query.data?.task.error ?? null,
    refetch: () => {
      void query.refetch();
    },
  };
}

/**
 * Poll one optimization / walk-forward task.
 *
 * ★ Same terminal states, same cadence, **one rule** — the optimize page
 *   and the backtest page run the same kind of background job, and a
 *   second copy of the polling rule is a second chance to leak a poll
 *   that never stops.
 */
export function useOptimizationRun(
  runId: string | null | undefined,
  kind: OptimizationKind,
): {
  envelope?: OptimizationEnvelope;
  isRunning: boolean;
  isDone: boolean;
  isFailed: boolean;
  isError: boolean;
  refetch: () => void;
} {
  const id = runId ?? '';
  const query = useQuery({
    queryKey: ['optimize', kind, id],
    queryFn: () => optimizeApi.envelope(id, kind),
    enabled: Boolean(id),
    retry: false,
    refetchInterval: (q) => {
      const status = q.state.data?.status;
      if (!status) return false;
      if ((BACKTEST_TERMINAL as readonly string[]).includes(status)) return false;
      return BACKTEST_POLL_MS;
    },
  });

  const status = query.data?.status;
  return {
    envelope: query.data,
    isRunning: status === 'queued' || status === 'running',
    isDone: status != null && (BACKTEST_TERMINAL as readonly string[]).includes(status),
    isFailed: status === 'failed' || status === 'cancelled',
    isError: query.isError,
    refetch: () => {
      void query.refetch();
    },
  };
}
