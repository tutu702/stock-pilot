/**
 * AI 个股分析 API client.
 *
 * The report is streamed over SSE (`POST /analysis/stock/stream`); the JSON
 * endpoints cover the report archive.
 */

import { api } from './client';
import { PriceLevel } from './stocks';

/** One archived stock-analysis report. */
export interface StockAnalysisReport {
  id: string;
  code: string;
  name: string;
  focus: string;
  /** The Markdown body. */
  content: string;
  summary: string;
  close: number | null;
  levels: Record<string, PriceLevel[]> | null;
  created_at: string;
}

/** The payload of the `analysis.meta` SSE event. */
export interface AnalysisMeta {
  code: string;
  name: string;
  /** One-line price-level summary — the report quotes the same numbers. */
  summary: string;
  close: number | null;
  levels: Record<string, PriceLevel[]>;
  asset_type: string;
}

export const stockAnalysisApi = {
  reports: (code?: string) =>
    api.get<{ reports: StockAnalysisReport[] }>('/analysis/stock/reports', {
      query: code ? { code } : undefined,
    }),

  save: (body: {
    code: string;
    name: string;
    focus: string;
    content: string;
    summary: string;
    close: number | null;
    levels: Record<string, PriceLevel[]> | null;
  }) =>
    api.post<{ ok: boolean; report: StockAnalysisReport }>(
      '/analysis/stock/reports',
      body,
    ),

  remove: (id: string) =>
    api.delete<void>(`/analysis/stock/reports/${encodeURIComponent(id)}`),
};
