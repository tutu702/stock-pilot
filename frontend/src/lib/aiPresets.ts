/**
 * AI provider presets — hard-coded catalogue (Issue: 模型配置 redesign).
 *
 * The frontend renders these as chips in the "快速预设" row and fills the
 * config form with each preset's defaults when the user clicks a chip.
 * Switching a chip NEVER issues a PATCH — that happens only when the user
 * hits the breadcrumb "保存修改" button. The currently saved
 * `ai_config` from the backend is shown verbatim under the "自定义" chip.
 */

export interface ProviderPreset {
  /** Stable id — sent to the backend as `ai_config.provider`. */
  id: string;
  /** Display name on the chip and the section title. */
  name: string;
  /** One-line description under the chip row. */
  description: string;
  /** Vendor homepage host (no scheme). Rendered as a clickable link. */
  website?: string;
  /** Default `base_url` prefilled when the chip is picked. */
  defaultBaseUrl: string;
  /** Default model id prefilled when the chip is picked. */
  defaultModel: string;
  /** Right-side caption on the config card (e.g. "Chat Completions 接口"). */
  apiType: string;
  /** Inline badge on the chip (e.g. "优惠"). */
  badge?: string;
  /**
   * `true` for the "自定义" chip — clicking it pulls the *current* backend
   * values back into the form instead of any preset defaults.
   */
  custom?: boolean;
  /**
   * `true` for entries rendered as an external link (e.g. "Codex CLI ›")
   * rather than a config-form trigger.
   *
   * Currently no preset in the catalogue uses this — reserved for future
   * entries that should open an external docs page instead of filling
   * the form.
   */
  external?: boolean;
  /** External href when `external` is set. */
  externalHref?: string;
}

export const AI_PRESETS: ProviderPreset[] = [
  {
    id: 'custom',
    name: '自定义',
    description: '使用当前已保存的自定义配置',
    custom: true,
    defaultBaseUrl: '',
    defaultModel: '',
    apiType: 'OpenAI 兼容',
  },
  {
    id: 'openai',
    name: 'OpenAI',
    description: 'OpenAI 官方接口',
    website: 'openai.com',
    defaultBaseUrl: 'https://api.openai.com/v1',
    defaultModel: 'gpt-4o-mini',
    apiType: 'Chat Completions 接口',
  },
  {
    id: 'deepseek',
    name: 'DeepSeek',
    description: 'DeepSeek 官方 OpenAI 兼容接口',
    website: 'deepseek.com',
    defaultBaseUrl: 'https://api.deepseek.com',
    defaultModel: 'deepseek-v4-pro',
    apiType: 'Chat Completions 接口',
  },
  {
    id: 'qwen',
    name: '通用千问',
    description: '阿里云通义千问 OpenAI 兼容接口',
    website: 'qwen.ai',
    defaultBaseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
    defaultModel: 'qwen-plus',
    apiType: 'Chat Completions 接口',
  },
  {
    id: 'glm',
    name: '智谱 GLM',
    description: '智谱 GLM OpenAI 兼容接口',
    website: 'bigmodel.cn',
    defaultBaseUrl: 'https://open.bigmodel.cn/api/paas/v4',
    defaultModel: 'glm-4-flash',
    apiType: 'Chat Completions 接口',
  },
  {
    id: 'kimi',
    name: 'Kimi',
    description: 'Moonshot Kimi OpenAI 兼容接口',
    website: 'moonshot.cn',
    defaultBaseUrl: 'https://api.moonshot.cn/v1',
    defaultModel: 'moonshot-v1-8k',
    apiType: 'Chat Completions 接口',
  },
];

/** Lookup by id with a safe fallback to "custom". */
export function findPreset(id: string | null | undefined): ProviderPreset {
  if (!id) return AI_PRESETS[0];
  return AI_PRESETS.find((p) => p.id === id) ?? AI_PRESETS[0];
}

/** Default provider id used when the backend has never saved one. */
export const DEFAULT_PRESET_ID = 'deepseek';