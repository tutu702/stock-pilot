/**
 * Settings API — typed wrappers (Issue #25 frontend, SPEC §4.10).
 *
 *   GET   /settings                       → SettingsDto
 *   PATCH /settings                       → SettingsDto (bucket-level patches)
 *   POST  /settings/ai/test               → { ok, latency_ms }
 *   POST  /settings/risk-ack              → { risk_acknowledged_at }
 *
 * The PATCH input is split into the four canonical buckets the SPEC
 * names (account / preference / ai_config / data_source). Each leaf
 * field is optional — only present keys are sent on the wire, which
 * matches the backend's `serde(default)` semantics.
 *
 * Important: the backend NEVER returns the API key plaintext. The DTO
 * surfaces `has_api_key: boolean` instead. When the user submits a
 * patch that touches `api_key`, we send the new value verbatim; if
 * they don't touch it we send nothing. The server-side `clear_*`
 * flags handle the "delete stored key" path.
 */

import { api } from './client';

export type ThemeMode = 'light' | 'dark' | 'system';
export type Language = 'zh-CN' | 'en-US';
export type DataSourcePrimary = 'tickflow' | 'wind' | 'choice';

export interface AccountSettings {
  nickname: string;
  avatar_url: string | null;
}

export interface PreferenceSettings {
  theme: ThemeMode;
  language: Language;
  refresh_interval: number;
  default_watchlist_group: string | null;
}

export interface AiConfigPublic {
  provider: string | null;
  has_api_key: boolean;
  base_url: string | null;
  model: string | null;
  temperature: number | null;
  max_tokens: number | null;
  system_prompt: string | null;
  /** Custom HTTP User-Agent override; null falls back to the client default. */
  user_agent: string | null;
  /** Provider-declared context window (input tokens); informational. */
  context_window: number | null;
}

export interface DataSourceSettings {
  primary: DataSourcePrimary;
  fallback: string | null;
  rate_limit_rpm: number | null;
  /** Last error timestamp exposed by the data-source worker (Issue #6). */
  last_error_at?: string | null;
}

export interface SettingsDto {
  account: AccountSettings;
  preference: PreferenceSettings;
  ai_config: AiConfigPublic;
  data_source: DataSourceSettings;
  /** ISO timestamp of risk acknowledgement; null until the user ticks. */
  risk_acknowledged_at: string | null;
}

// ── PATCH buckets — each leaf optional, mirrors backend `serde(default)` ──

export interface AccountPatch {
  nickname?: string;
  avatar_url?: string | null;
  clear_avatar?: boolean;
}

export interface PreferencePatch {
  theme?: ThemeMode;
  language?: Language;
  refresh_interval?: number;
  default_watchlist_group?: string | null;
  clear_default_watchlist_group?: boolean;
}

export interface AiConfigPatch {
  provider?: string | null;
  api_key?: string;
  clear_api_key?: boolean;
  base_url?: string | null;
  clear_base_url?: boolean;
  model?: string | null;
  clear_model?: boolean;
  temperature?: number | null;
  max_tokens?: number | null;
  system_prompt?: string | null;
  clear_system_prompt?: boolean;
  /** Custom HTTP User-Agent override. */
  user_agent?: string | null;
  clear_user_agent?: boolean;
  /** Provider-declared context window (input tokens). */
  context_window?: number | null;
  clear_context_window?: boolean;
}

export interface DataSourcePatch {
  primary?: DataSourcePrimary;
  fallback?: string | null;
  clear_fallback?: boolean;
  rate_limit_rpm?: number | null;
  clear_rate_limit_rpm?: boolean;
}

export interface SettingsPatch {
  account?: AccountPatch;
  preference?: PreferencePatch;
  ai_config?: AiConfigPatch;
  data_source?: DataSourcePatch;
}

export interface AiTestResult {
  ok: boolean;
  latency_ms: number;
}

export interface RiskAckResult {
  risk_acknowledged_at: string;
}

export const THEME_LABELS: Record<ThemeMode, string> = {
  light: '浅色',
  dark: '深色',
  system: '跟随系统',
};

export const LANGUAGE_LABELS: Record<Language, string> = {
  'zh-CN': '简体中文',
  'en-US': 'English',
};

export const DATA_SOURCE_LABELS: Record<DataSourcePrimary, string> = {
  tickflow: 'TickFlow',
  wind: 'Wind',
  choice: 'Choice',
};

export const settingsApi = {
  get: () => api.get<SettingsDto>('/settings'),

  patch: (body: SettingsPatch) => api.patch<SettingsDto>('/settings', body),

  testAi: () => api.post<AiTestResult>('/settings/ai/test'),

  riskAck: () => api.post<RiskAckResult>('/settings/risk-ack'),
};

// ── Validators (mirrored from backend services::settings) ──

export function validateTemperature(t: number): string | null {
  if (!Number.isFinite(t)) return '温度必须是数值';
  if (t < 0 || t > 2) return '温度需在 0-2 之间';
  return null;
}

export function validateMaxTokens(n: number): string | null {
  if (!Number.isFinite(n)) return 'Max tokens 必须是数值';
  if (n < 1 || n > 32_768) return 'Max tokens 需在 1-32768 之间';
  return null;
}

export function validateContextWindow(n: number): string | null {
  if (!Number.isFinite(n)) return '上下文窗口必须是数值';
  if (n < 1 || n > 2_000_000) return '上下文窗口需在 1-2000000 之间';
  return null;
}

export function validateUserAgent(s: string): string | null {
  if (s.length > 512) return 'User-Agent 长度需 ≤ 512 字符';
  return null;
}

export function validateRefreshInterval(n: number): string | null {
  if (!Number.isFinite(n)) return '刷新频率必须是数值';
  if (n < 1 || n > 60) return '刷新频率需在 1-60 秒之间';
  return null;
}

/** Password policy mirrors Issue #20 register validator. */
export function validatePassword(p: string): string | null {
  if (p.length < 8) return '密码至少 8 位';
  if (!/[A-Za-z]/.test(p)) return '密码需包含字母';
  if (!/\d/.test(p)) return '密码需包含数字';
  return null;
}