/**
 * AI 大盘复盘 API client.
 *
 * The report itself is streamed over SSE (`POST /recap/stream`); the
 * JSON endpoints cover the market overview, the prompt settings and the
 * report archive.
 *
 * `locked_prompt` is part of the response contract but not rendered —
 * the compliance block is appended server-side and the panel only edits
 * the prompt body.
 */

import { api } from './client';

/** One core index of the overview. */
export interface OverviewIndex {
  code: string;
  name: string;
  price: number | null;
  /** Percent number — `1.23` means `+1.23%`. */
  change_pct: number | null;
}

export interface Breadth {
  total: number;
  up: number;
  down: number;
  flat: number;
  up_pct: number;
  down_pct: number;
  avg_pct: number;
  median_pct: number;
  strong_up: number;
  strong_down: number;
}

export interface LimitStats {
  limit_up: number;
  broken: number;
  limit_down: number;
  max_boards: number;
  /** Percent — `limit_up / (limit_up + broken)`. */
  seal_rate: number;
  tiers: Array<{ boards: number; count: number }>;
}

export interface TrendStats {
  above_ma5: number;
  above_ma20: number;
  above_ma60: number;
  above_ma5_pct: number;
  above_ma20_pct: number;
  above_ma60_pct: number;
  new_high: number;
  new_low: number;
}

export interface ActivityStats {
  avg_turnover: number;
  high_turnover: number;
  high_vol_ratio: number;
  vol_ratio: number;
}

export interface EmotionRadarEntry {
  key: string;
  label: string;
  value: number;
}

export interface EmotionScore {
  /** 0..=100. */
  score: number;
  /** 强势 / 偏暖 / 震荡 / 偏冷 / 冰点. */
  label: string;
  radar: EmotionRadarEntry[];
}

export interface SectorRankItem {
  name: string;
  count: number;
  /** Percent number. */
  avg_pct: number;
  up_count: number;
  down_count: number;
  leader: { code: string; name: string; change_pct: number } | null;
}

export interface MarketOverview {
  /** `YYYY-MM-DD` — the trading day the numbers belong to. */
  as_of: string | null;
  /**
   * `YYYY-MM-DD` — the day the local daily-metrics table covers. It
   * lags behind `as_of` when the daily sync has not caught up yet.
   */
  local_date: string | null;
  /** `tickflow` normally, `degraded` when the upstream was stale. */
  data_source: string;
  indices: OverviewIndex[];
  breadth: Breadth;
  /** Traded value in yuan. */
  total_amount: number;
  limit: LimitStats;
  trend: TrendStats;
  activity: ActivityStats;
  emotion: EmotionScore;
  industry_rank: SectorRankItem[];
  industry_lagging: SectorRankItem[];
}

/** One archived recap report. */
export interface RecapReport {
  id: string;
  as_of: string;
  focus: string;
  /** The Markdown body. */
  content: string;
  summary: string;
  emotion_score: number | null;
  emotion_label: string;
  created_at: string;
}

/** The payload of the `recap.meta` SSE event. */
export interface RecapMeta {
  as_of: string | null;
  emotion_score: number;
  emotion_label: string;
  summary: string;
  data_source: string;
}

/**
 * The recap prompt as the server sees it.
 *
 * `prompt` is the editable half (the user's custom text, or the default
 * template). `locked_prompt` is the compliance block the backend always
 * appends — never sent back, and the dialog no longer shows it.
 */
export interface RecapPromptDto {
  prompt: string;
  default_prompt: string;
  locked_prompt: string;
  is_custom: boolean;
  max_chars: number;
}

export const recapApi = {
  /** The market overview — the recap prompt is built from the same data. */
  overview: (asOf?: string) =>
    api.get<MarketOverview>('/recap/overview', {
      query: asOf ? { as_of: asOf } : undefined,
    }),

  /** Current recap prompt, the default template and the locked redlines. */
  getPrompt: () => api.get<RecapPromptDto>('/recap/prompt'),

  /** Save a custom prompt; `null` (or empty) restores the default. */
  savePrompt: (prompt: string | null) =>
    api.put<RecapPromptDto>('/recap/prompt', { prompt }),

  reports: () => api.get<{ reports: RecapReport[] }>('/recap/reports'),

  save: (body: {
    as_of: string;
    focus: string;
    content: string;
    summary: string;
    emotion_score: number | null;
    emotion_label: string;
  }) => api.post<{ ok: boolean; report: RecapReport }>('/recap/reports', body),

  remove: (id: string) =>
    api.delete<void>(`/recap/reports/${encodeURIComponent(id)}`),
};
