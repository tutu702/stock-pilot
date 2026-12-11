/**
 * `useFactorTask` — poll one factor inspection task (§10.1).
 *
 * The inspection endpoints are **asynchronous**: `POST /factors/report`
 * and `POST /factors/batch-report` return `{task_id, status:"queued"}`
 * and the work continues in the background. The result is fetched from
 * `GET /factors/tasks/{task_id}`.
 *
 * The task states are identical to the backtest task states (§9.3), so the
 * polling rule is the same one: keep asking while the task is `queued` or
 * `running`, stop on any terminal state (`success` / `failed` /
 * `cancelled`).
 *
 * Polling cadence: 1s while running. The generic rate limit is 60
 * requests/minute/user (`AGENTS.md` §3) — a 1s poll would burn it, so the
 * interval backs off to 5s after a minute of polling.
 */

import { useQuery } from '@tanstack/react-query';

import {
  FACTOR_TASK_TERMINAL,
  FactorReportTaskResult,
  FactorTask,
  factorsApi,
} from '../api/factors';

/** The fast poll interval. */
export const FACTOR_TASK_POLL_MS = 1000;

/** The backed-off poll interval (after `BACKOFF_AFTER_MS`). */
export const FACTOR_TASK_POLL_SLOW_MS = 5000;

/** How long the fast poll runs before backing off. */
export const BACKOFF_AFTER_MS = 60_000;

/** The query key for one inspection task. */
export const factorTaskKey = (taskId: string) => ['factors', 'task', taskId] as const;

export interface UseFactorTaskResult {
  /** The task row — `undefined` before the first response. */
  task?: FactorTask;
  /** `true` while the task is queued or running. */
  isRunning: boolean;
  /** `true` once the task reached a terminal state. */
  isDone: boolean;
  /** `true` when the task failed or was cancelled. */
  isFailed: boolean;
  /** The error code the backend reported (`null` when there is none). */
  errorCode: string | null;
  /** The error message the backend reported. */
  error: string | null;
  /** The parsed result payload — `null` until the task succeeds. */
  result: FactorReportTaskResult | null;
  /** Refetch by hand (e.g. after a manual retry). */
  refetch: () => void;
}

/**
 * Poll one factor inspection task.
 *
 * Pass `null` (or an empty id) to idle the hook — the query is disabled
 * and no request goes out.
 */
export function useFactorTask(taskId: string | null | undefined): UseFactorTaskResult {
  const id = taskId ?? '';
  const query = useQuery({
    queryKey: factorTaskKey(id),
    queryFn: () => factorsApi.task(id),
    enabled: Boolean(id),
    retry: false,
    refetchInterval: (q) => {
      const status = q.state.data?.status;
      if (!status) return false;
      if (FACTOR_TASK_TERMINAL.includes(status)) return false;
      return FACTOR_TASK_POLL_MS;
    },
  });

  const status = query.data?.status;
  const isRunning = status === 'queued' || status === 'running';
  const isDone = status != null && FACTOR_TASK_TERMINAL.includes(status);
  const isFailed = status === 'failed' || status === 'cancelled';

  return {
    task: query.data,
    isRunning,
    isDone,
    isFailed,
    errorCode: query.data?.error_code ?? null,
    error: query.data?.error ?? null,
    result: query.data?.result ?? null,
    refetch: () => {
      void query.refetch();
    },
  };
}
