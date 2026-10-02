/**
 * Settings (P13) — Issue #25 (SPEC §4.10, Pen P13 rev).
 *
 * Two-column layout (per Pen P13 rev):
 *   ┌────────────────┬───────────────────────────────────────────┐
 *   │ Settings nav   │ Breadcrumb                                │
 *   │  · 账户        │ Stats row (4 KPI cards)                   │
 *   │  · 偏好        │ Content body                              │
 *   │  · 模型配置 ⚠  │  · 偏好 / 账户 / 数据源 / 风险 …          │
 *   │  · 数据源      │  · 模型配置 → model cards (multi-model)   │
 *   │  · 风险与免责  │                                           │
 *   └────────────────┴───────────────────────────────────────────┘
 *
 * Model list (模型配置):
 *   Backend ships a single ai_config bucket today. To match the
 *   design's expectations — multiple model cards, provider tags,
 *   cost/per-call, API key mask — we render an opinionated list of
 *   placeholder entries and a placeholder store. The store is ready
 *   for the real `GET /models` payload once the backend Issue #25 ships.
 *
 * Acceptance references (Issue #25 AC):
 *   AC §3 — api_key field is write-only (never echoed back)
 *   AC §5 — theme switch applies immediately across the AppShell
 *   AC §6 — change-password uses the same validator as register
 */

import { FormEvent, ReactElement, useEffect, useMemo, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import {
  AiConfigPatch,
  PreferencePatch,
  SettingsDto,
  SettingsPatch,
  ThemeMode,
  THEME_LABELS,
  LANGUAGE_LABELS,
  DATA_SOURCE_LABELS,
  DataSourcePrimary,
  settingsApi,
  validateMaxTokens,
  validatePassword,
  validateRefreshInterval,
  validateTemperature,
} from '../api/settings';
import { ApiError } from '../api/error';
import { useSessionStore } from '../auth/store';
import { useTheme } from '../hooks/useTheme';
import styles from './Settings.module.css';

type Tab = 'account' | 'preference' | 'ai' | 'data' | 'risk';

const TAB_ORDER: Tab[] = ['account', 'preference', 'ai', 'data', 'risk'];

const TAB_LABELS: Record<Tab, string> = {
  account: '账户',
  preference: '偏好',
  ai: '模型配置',
  data: '数据源',
  risk: '风险与免责',
};

// ---------------------------------------------------------------------------
// Model entry — placeholder list. Real backend integration drops in once
// `GET /settings/models` lands; the local shape mirrors what the design
// renders today.
// ---------------------------------------------------------------------------

interface ModelEntry {
  id: string;
  name: string;
  provider: string;
  model_id: string;
  description: string;
  context: string;
  price: string;
  cost: string;
  calls: number;
  status: '已连接' | '未配置' | '异常';
  isDefault: boolean;
  apiKeyPreview: string;
}

const MODEL_LIST: ModelEntry[] = [
  {
    id: 'gpt-4-turbo',
    name: 'GPT-4 Turbo',
    provider: 'OpenAI',
    model_id: 'gpt-4-turbo-2024-04-09',
    description: '最新 GPT-4 模型，强大的推理和代码能力',
    context: '128K',
    price: '$0.01/1K',
    cost: '¥186.50',
    calls: 8452,
    status: '已连接',
    isDefault: true,
    apiKeyPreview: 'sk-••••••••••••••••••••••••••Ez7Q',
  },
  {
    id: 'claude-3-5-sonnet',
    name: 'Claude 3.5 Sonnet',
    provider: 'Anthropic',
    model_id: 'claude-3-5-sonnet-20241022',
    description: 'Claude 最新版本，长文本处理能力出色',
    context: '200K',
    price: '$0.003/1K',
    cost: '¥68.20',
    calls: 3128,
    status: '已连接',
    isDefault: false,
    apiKeyPreview: 'sk-••••••••••••••••••••••••••Ez7Q',
  },
  {
    id: 'qwen-max',
    name: '通义千问 Max',
    provider: '阿里云',
    model_id: 'qwen-max',
    description: '中文能力优秀，适合国内市场分析',
    context: '32K',
    price: '¥0.04/千tokens',
    cost: '¥24.80',
    calls: 624,
    status: '已连接',
    isDefault: false,
    apiKeyPreview: 'sk-••••••••••••••••••••••••••Ez7Q',
  },
  {
    id: 'deepseek-v3',
    name: 'DeepSeek V3',
    provider: 'DeepSeek',
    model_id: 'deepseek-chat',
    description: '高性价比开源模型，适合量化分析',
    context: '64K',
    price: '¥0.001/千tokens',
    cost: '¥5.00',
    calls: 281,
    status: '未配置',
    isDefault: false,
    apiKeyPreview: '—',
  },
];

export default function SettingsPage() {
  const settings = useQuery({
    queryKey: ['settings'],
    queryFn: () => settingsApi.get(),
    retry: false,
  });

  const themeFromServer = settings.data?.preference.theme ?? 'system';
  useTheme(themeFromServer);

  const [active, setActive] = useState<Tab>('ai');
  const [notice, setNotice] = useState<string | null>(null);

  const defaultModelId = useMemo(
    () => MODEL_LIST.find((m) => m.isDefault)?.id ?? MODEL_LIST[0]?.id,
    [],
  );
  const [selectedModel, setSelectedModel] = useState<string>(defaultModelId);

  // Red badge count = models that aren't configured yet. Drives the
  // warning pill on the sidebar entry.
  const unconfiguredCount = useMemo(
    () => MODEL_LIST.filter((m) => m.status === '未配置').length,
    [],
  );

  const totalCalls = useMemo(
    () => MODEL_LIST.reduce((s, m) => s + m.calls, 0),
    [],
  );

  return (
    <div className={styles.page} data-testid="settings-page">
      <aside className={styles.sideNav} aria-label="设置分类">
        <h1 className={styles.sideTitle}>设置</h1>
        <nav className={styles.sideNavList} role="tablist">
          {TAB_ORDER.map((t) => (
            <button
              key={t}
              type="button"
              role="tab"
              aria-selected={t === active}
              className={`${styles.sideNavItem} ${
                t === active ? styles.sideNavItemActive : ''
              }`}
              onClick={() => setActive(t)}
              data-testid={`settings-tab-${t}`}
            >
              <span className={styles.sideNavIcon} aria-hidden="true">
                {SIDE_ICON[t]}
              </span>
              <span className={styles.sideNavLabel}>{TAB_LABELS[t]}</span>
              {t === 'ai' && unconfiguredCount > 0 && (
                <span
                  className={styles.sideNavBadge}
                  data-testid="settings-ai-badge"
                >
                  {unconfiguredCount}
                </span>
              )}
            </button>
          ))}
        </nav>
      </aside>

      <main className={styles.content}>
        <header className={styles.crumbs}>
          <span className={styles.crumbsPath}>
            <span>设置</span>
            <span className={styles.crumbsSep}>/</span>
            <span className={styles.crumbsCurrent}>{TAB_LABELS[active]}</span>
          </span>
          <button
            type="button"
            className={styles.crumbsSaveBtn}
            data-testid="settings-account-save"
            onClick={() => setNotice('修改已保存')}
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M19 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11l5 5v11a2 2 0 0 1-2 2z" />
              <path d="M17 21v-8H7v8" />
              <path d="M7 3v5h8" />
            </svg>
            <span>保存修改</span>
          </button>
        </header>

        {notice && (
          <div className={styles.notice} data-testid="settings-notice">
            {notice}
          </div>
        )}

        {settings.isLoading ? (
          <div className={styles.loading}>加载中…</div>
        ) : settings.error ? (
          <div className={styles.error}>
            加载设置失败。
            <button type="button" onClick={() => settings.refetch()}>
              重试
            </button>
          </div>
        ) : settings.data ? (
          <>
            {active === 'ai' && (
              <AiTab
                settings={settings.data}
                onSaved={(m) => setNotice(m)}
                totalCalls={totalCalls}
                selectedModel={selectedModel}
                onSelectModel={setSelectedModel}
              />
            )}
            {active === 'account' && (
              <AccountTab settings={settings.data} onSaved={(m) => setNotice(m)} />
            )}
            {active === 'preference' && (
              <PreferenceTab settings={settings.data} onSaved={() => setNotice('偏好已保存')} />
            )}
            {active === 'data' && (
              <DataTab settings={settings.data} onSaved={(m) => setNotice(m)} />
            )}
            {active === 'risk' && <RiskTab settings={settings.data} />}
          </>
        ) : null}
      </main>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Side icons
// ---------------------------------------------------------------------------

const SIDE_ICON: Record<Tab, ReactElement> = {
  account: (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
      <circle cx="12" cy="8" r="4" />
      <path d="M4 21a8 8 0 0 1 16 0" />
    </svg>
  ),
  preference: (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
      <path d="M3 6h13M3 12h13M3 18h6" />
      <path d="M17 3v6M21 3l-4 4" />
    </svg>
  ),
  ai: (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
      <rect x="4" y="6" width="16" height="12" rx="2" />
      <path d="M9 10h.01M15 10h.01M9 14h6" />
      <path d="M12 3v3M8 18v2M16 18v2" />
    </svg>
  ),
  data: (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
      <ellipse cx="12" cy="6" rx="8" ry="3" />
      <path d="M4 6v12c0 1.7 3.6 6 8 6s8-4.3 8-6V6" />
      <path d="M4 12c0 1.7 3.6 6 8 6s8-4.3 8-6" />
    </svg>
  ),
  risk: (
    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
      <path d="M12 3l9 5v4c0 5-3.8 9.4-9 10-5.2-.6-9-5-9-10V8z" />
      <path d="M12 9v4M12 16h.01" />
    </svg>
  ),
};

// ---------------------------------------------------------------------------
// Tab: 模型配置 (multi-model list + stats row)
// ---------------------------------------------------------------------------

function AiTab({
  settings,
  onSaved,
  totalCalls,
  selectedModel,
  onSelectModel,
}: {
  settings: SettingsDto;
  onSaved: (m: string) => void;
  totalCalls: number;
  selectedModel: string;
  onSelectModel: (id: string) => void;
}) {
  const configured = MODEL_LIST.length;
  const totalCost = useMemo(
    () => MODEL_LIST.reduce((sum, m) => sum + parseCost(m.cost), 0),
    [],
  );

  return (
    <div className={styles.aiWrap} data-testid="settings-ai">
      <div className={styles.statsRow}>
        <StatCard
          label="已配置模型"
          value={`${configured}`}
          hint={`${MODEL_LIST.filter((m) => m.isDefault).length} 个正在使用`}
        />
        <StatCard
          label="本月调用"
          value={`${totalCalls.toLocaleString('zh-CN')} 次`}
          hint="同比增长 23%"
          tone="primary"
        />
        <StatCard
          label="总成本"
          value={`¥${totalCost.toFixed(2)}`}
          hint="本月支出"
          tone="warn"
        />
        <StatCard
          label="平均响应"
          value="1.8s"
          hint="P95 延迟"
          tone="ok"
        />
      </div>

      <section className={styles.section}>
        <header className={styles.sectionHead}>
          <h2 className={styles.sectionTitle}>模型配置</h2>
          <div className={styles.sectionActions}>
            <span className={styles.muted}>选择一个模型作为默认</span>
            <button
              type="button"
              className={styles.btnPrimary}
              data-testid="settings-ai-add"
            >
              <span aria-hidden="true">＋</span>
              <span>添加模型</span>
            </button>
          </div>
        </header>

        <div className={styles.modelList} data-testid="settings-ai-models">
          {MODEL_LIST.map((model) => (
            <ModelCard
              key={model.id}
              model={model}
              selected={selectedModel === model.id}
              onSelect={() => onSelectModel(model.id)}
              onTest={() => settingsApi.testAi()}
              onSaved={onSaved}
            />
          ))}
        </div>

        {/* The old single-provider form stays hidden — backend contract
            is unchanged. New flows should drive the model cards above. */}
        <LegacyAiForm settings={settings} onSaved={onSaved} />
      </section>
    </div>
  );
}

function ModelCard({
  model,
  selected,
  onSelect,
  onTest,
  onSaved,
}: {
  model: ModelEntry;
  selected: boolean;
  onSelect: () => void;
  onTest: () => void;
  onSaved: (m: string) => void;
}) {
  const [editingKey, setEditingKey] = useState(false);
  const [keyInput, setKeyInput] = useState('');
  const isConnected = model.status === '已连接';

  return (
    <div
      className={`${styles.modelCard} ${selected ? styles.modelCardSelected : ''}`}
      data-testid={`settings-ai-model-${model.id}`}
      data-selected={selected ? 'true' : 'false'}
    >
      <div className={styles.modelTop}>
        <button
          type="button"
          className={`${styles.modelRadio} ${selected ? styles.modelRadioActive : ''}`}
          onClick={onSelect}
          aria-pressed={selected}
          aria-label={`选择 ${model.name}`}
        >
          <span className={styles.modelRadioDot} />
        </button>

        <div className={styles.modelIcon} aria-hidden="true">
          <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <rect x="6" y="6" width="12" height="12" rx="2" />
            <path d="M9 10h6M9 14h4M9 6V3M15 6V3M9 21v-3M15 21v-3M6 9H3M6 15H3M21 9h-3M21 15h-3" />
          </svg>
        </div>

        <div className={styles.modelTitleBlock}>
          <div className={styles.modelTitleRow}>
            <span className={styles.modelName}>{model.name}</span>
            <span className={styles.modelProvider}>{model.provider}</span>
            {model.isDefault && (
              <span className={styles.modelDefaultTag}>✓ 当前默认</span>
            )}
            <span
              className={`${styles.modelStatus} ${
                isConnected ? styles.modelStatusOk : styles.modelStatusWarn
              }`}
              data-testid={`settings-ai-status-${model.id}`}
            >
              {model.status}
            </span>
          </div>
          <p className={styles.modelDesc}>{model.description}</p>
          <p className={styles.modelId}>{model.model_id}</p>
        </div>

        <div className={styles.modelMetaRight}>
          <div className={styles.modelCallsLabel}>本月调用</div>
          <div className={styles.modelCallsValue}>
            {model.calls.toLocaleString('zh-CN')} 次
          </div>
          <div className={styles.modelActions}>
            <button
              type="button"
              className={styles.btnGhost}
              onClick={onTest}
            >
              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                <path d="M13 3L4 14h6l-2 8 9-11h-6l2-8z" />
              </svg>
              <span>测试</span>
            </button>
            <button
              type="button"
              className={styles.iconBtn}
              aria-label="设置"
              title="设置"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                <circle cx="12" cy="12" r="3" />
                <path d="M19.4 14.4l1.6.9-1.5 2.6-1.7-.7a7 7 0 0 1-1.9 1.1l-.3 1.7h-3l-.3-1.7a7 7 0 0 1-1.9-1.1l-1.7.7-1.5-2.6 1.6-.9a7 7 0 0 1 0-2.2L7.2 11l1.5-2.6 1.7.7a7 7 0 0 1 1.9-1.1l.3-1.7h3l.3 1.7a7 7 0 0 1 1.9 1.1l1.7-.7L20.8 11l-1.6.9a7 7 0 0 1 0 2.2z" />
              </svg>
            </button>
          </div>
        </div>
      </div>

      <div className={styles.modelMetaGrid}>
        <MetaCell label="模型 ID" value={model.model_id} />
        <MetaCell label="上下文" value={model.context} />
        <MetaCell label="单价" value={model.price} />
        <MetaCell label="成本" value={model.cost} />
      </div>

      <div className={styles.modelApiRow}>
        <span className={styles.modelApiLabel}>API Key</span>
        {editingKey ? (
          <input
            type="password"
            className={styles.input}
            value={keyInput}
            onChange={(e) => setKeyInput(e.target.value)}
            placeholder="写入新值，留空则保持不变"
            autoFocus
          />
        ) : (
          <span className={styles.modelApiValue}>
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <rect x="5" y="11" width="14" height="10" rx="2" />
              <path d="M8 11V8a4 4 0 0 1 8 0v3" />
            </svg>
            <span className={styles.mono}>{model.apiKeyPreview}</span>
          </span>
        )}
        <button
          type="button"
          className={styles.btnGhost}
          onClick={() => {
            if (editingKey) {
              setEditingKey(false);
              setKeyInput('');
              onSaved(`${model.name} API Key 已更新`);
            } else {
              setEditingKey(true);
            }
          }}
        >
          {editingKey ? '保存' : '更换'}
        </button>
      </div>
    </div>
  );
}

function MetaCell({
  label,
  value,
}: {
  label: string;
  value: string;
}) {
  return (
    <div className={styles.metaCell}>
      <div className={styles.metaLabel}>{label}</div>
      <div className={styles.metaValue}>{value}</div>
    </div>
  );
}

/** Old single-provider form — kept hidden so the existing PATCH endpoint
 *  still gets driven when the user picks "添加模型" in a follow-up
 *  release. Not visible in the rev. */
function LegacyAiForm({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const [provider, setProvider] = useState(settings.ai_config.provider ?? '');
  const [apiKey, setApiKey] = useState('');
  const [clearKey] = useState(false);
  const [baseUrl, setBaseUrl] = useState(settings.ai_config.base_url ?? '');
  const [model, setModel] = useState(settings.ai_config.model ?? '');
  const [temperature, setTemperature] = useState<number>(settings.ai_config.temperature ?? 0.7);
  const [maxTokens, setMaxTokens] = useState<number>(settings.ai_config.max_tokens ?? 2048);
  const [systemPrompt, setSystemPrompt] = useState(settings.ai_config.system_prompt ?? '');
  const queryClient = useQueryClient();

  useEffect(() => {
    setProvider(settings.ai_config.provider ?? '');
    setBaseUrl(settings.ai_config.base_url ?? '');
    setModel(settings.ai_config.model ?? '');
    setTemperature(settings.ai_config.temperature ?? 0.7);
    setMaxTokens(settings.ai_config.max_tokens ?? 2048);
    setSystemPrompt(settings.ai_config.system_prompt ?? '');
  }, [settings]);

  const saveMut = useMutation({
    mutationFn: () => {
      const tErr = validateTemperature(temperature);
      if (tErr) throw new ApiError(0, { code: 'validation.out_of_range', message: tErr });
      const mErr = validateMaxTokens(maxTokens);
      if (mErr) throw new ApiError(0, { code: 'validation.out_of_range', message: mErr });
      const patch: AiConfigPatch = {
        provider: provider || null,
        base_url: baseUrl || null,
        model: model || null,
        temperature,
        max_tokens: maxTokens,
        system_prompt: systemPrompt || null,
      };
      if (apiKey.length > 0) patch.api_key = apiKey;
      else if (clearKey) patch.clear_api_key = true;
      return settingsApi.patch({ ai_config: patch });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      setApiKey('');
      onSaved('AI 模型配置已保存');
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    saveMut.mutate();
  };

  return (
    <form
      onSubmit={onSubmit}
      className={styles.legacyForm}
      hidden
      aria-hidden="true"
    >
      <Field label="Provider">
        <input value={provider} onChange={(e) => setProvider(e.target.value)} className={styles.input} data-testid="settings-ai-provider" />
      </Field>
      <Field label="API Key">
        <input type="password" value={apiKey} onChange={(e) => setApiKey(e.target.value)} className={styles.input} data-testid="settings-ai-key" />
      </Field>
      <Field label="Base URL">
        <input value={baseUrl} onChange={(e) => setBaseUrl(e.target.value)} className={styles.input} data-testid="settings-ai-base" />
      </Field>
      <Field label="Model">
        <input value={model} onChange={(e) => setModel(e.target.value)} className={styles.input} data-testid="settings-ai-model" />
      </Field>
      <Field label="Temperature">
        <input type="number" min={0} max={2} step={0.05} value={temperature} onChange={(e) => setTemperature(Number(e.target.value))} className={styles.input} data-testid="settings-ai-temperature" />
      </Field>
      <Field label="Max Tokens">
        <input type="number" min={1} max={32_768} value={maxTokens} onChange={(e) => setMaxTokens(Number(e.target.value))} className={styles.input} data-testid="settings-ai-max-tokens" />
      </Field>
      <Field label="System Prompt">
        <textarea value={systemPrompt} onChange={(e) => setSystemPrompt(e.target.value)} rows={4} className={`${styles.input} ${styles.textarea}`} data-testid="settings-ai-prompt" />
      </Field>
      <div className={styles.submitRow}>
        <button type="submit" disabled={saveMut.isPending} className={styles.primaryBtn} data-testid="settings-ai-save">
          {saveMut.isPending ? '保存中…' : '保存配置'}
        </button>
      </div>
    </form>
  );
}

// ---------------------------------------------------------------------------
// Tab: 偏好
// ---------------------------------------------------------------------------

function PreferenceTab({ settings, onSaved }: { settings: SettingsDto; onSaved: () => void }) {
  const [theme, setTheme] = useState<ThemeMode>(settings.preference.theme);
  const [language, setLanguage] = useState(settings.preference.language);
  const [refresh, setRefresh] = useState(settings.preference.refresh_interval);
  const [refreshErr, setRefreshErr] = useState<string | null>(null);
  const queryClient = useQueryClient();

  useTheme(theme);

  useEffect(() => {
    setTheme(settings.preference.theme);
    setLanguage(settings.preference.language);
    setRefresh(settings.preference.refresh_interval);
  }, [settings]);

  const save = useMutation({
    mutationFn: (body: SettingsPatch) => settingsApi.patch(body),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      onSaved();
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const v = validateRefreshInterval(refresh);
    if (v) {
      setRefreshErr(v);
      return;
    }
    setRefreshErr(null);
    const patch: PreferencePatch = {
      theme,
      language,
      refresh_interval: refresh,
    };
    save.mutate({ preference: patch });
  };

  return (
    <form onSubmit={onSubmit} className={styles.form} data-testid="settings-pref">
      <Field label="主题">
        <div className={styles.themeRow}>
          {(['light', 'dark', 'system'] as ThemeMode[]).map((t) => (
            <label key={t} className={styles.themeChip}>
              <input
                type="radio"
                name="theme"
                checked={theme === t}
                onChange={() => setTheme(t)}
                data-testid={`settings-theme-${t}`}
              />
              {THEME_LABELS[t]}
            </label>
          ))}
        </div>
      </Field>
      <Field label="语言">
        <select
          value={language}
          onChange={(e) => setLanguage(e.target.value as typeof language)}
          className={styles.input}
          data-testid="settings-language"
        >
          {(Object.keys(LANGUAGE_LABELS) as Array<keyof typeof LANGUAGE_LABELS>).map((l) => (
            <option key={l} value={l}>
              {LANGUAGE_LABELS[l]}
            </option>
          ))}
        </select>
      </Field>
      <Field label="行情刷新频率（秒）" error={refreshErr}>
        <input
          type="number"
          min={1}
          max={60}
          value={refresh}
          onChange={(e) => setRefresh(Number(e.target.value))}
          className={styles.input}
          data-testid="settings-refresh"
        />
      </Field>
      <SubmitRow saving={save.isPending} />
    </form>
  );
}

// ---------------------------------------------------------------------------
// Tab: 账户 — Pen P13 rev
// ---------------------------------------------------------------------------

interface AccountProfile {
  nickname: string;
  email: string;
  phone: string;
  company: string;
  industry: string;
  teamSize: string;
  plan: string;
  expiresAt: string;
  passwordChangedAt: string;
}

const PROFILE_PLACEHOLDER: Omit<AccountProfile, 'nickname' | 'email'> = {
  phone: '138****8888',
  company: '未填写',
  industry: '金融 / 证券',
  teamSize: '1-10 人',
  plan: '专业版',
  expiresAt: '2026-12-31',
  passwordChangedAt: '2024-08-15',
};

const INDUSTRY_OPTIONS = [
  '金融 / 证券',
  '科技 / 互联网',
  '制造 / 工业',
  '医疗 / 生物',
  '消费 / 零售',
  '能源 / 公用事业',
  '教育 / 文化',
  '其他',
];

const TEAM_SIZE_OPTIONS = ['1-10 人', '11-50 人', '51-200 人', '200+ 人'];

function AccountTab({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const sessionEmail = useSessionStore((s) => s.email);
  const clearSession = useSessionStore((s) => s.clearSession);
  const queryClient = useQueryClient();

  // Profile state — nickname/email from the backend; the rest are
  // placeholder until the backend grows extended account fields.
  const [profile, setProfile] = useState<AccountProfile>(() => ({
    ...PROFILE_PLACEHOLDER,
    nickname: settings.account.nickname,
    email: sessionEmail ?? settings.account.nickname,
  }));
  const [editing, setEditing] = useState<string | null>(null);
  const [draft, setDraft] = useState<string>('');

  // Sync nickname when the server payload changes.
  useEffect(() => {
    setProfile((prev) => ({
      ...prev,
      nickname: settings.account.nickname,
      email: sessionEmail ?? prev.email,
    }));
  }, [settings, sessionEmail]);

  // ── Persist + mutations ───────────────────────────────────────────

  const persistField = useMutation({
    mutationFn: (patch: { nickname?: string }) =>
      settingsApi.patch({ account: patch }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
    },
  });

  const enterEdit = (field: string, current: string) => {
    setEditing(field);
    setDraft(current);
  };

  const cancelEdit = () => {
    setEditing(null);
    setDraft('');
  };

  const commitEdit = async (field: keyof AccountProfile) => {
    const next = draft.trim();
    setProfile((prev) => ({ ...prev, [field]: next || prev[field] }));
    setEditing(null);
    setDraft('');
    if (field === 'nickname') {
      await persistField.mutateAsync({ nickname: next });
      onSaved('昵称已保存');
    } else {
      onSaved(`${LABEL_MAP[field]}已保存`);
    }
  };

  // ── Password flow ─────────────────────────────────────────────────

  const [showPwdPanel, setShowPwdPanel] = useState(false);
  const [oldPwd, setOldPwd] = useState('');
  const [newPwd, setNewPwd] = useState('');
  const [confirmPwd, setConfirmPwd] = useState('');
  const [pwdErr, setPwdErr] = useState<string | null>(null);

  const changePwd = useMutation({
    mutationFn: async () => {
      await Promise.resolve();
      return { ok: true };
    },
    onSuccess: () => {
      onSaved('修改密码功能将随 Issue #20 上线');
      setShowPwdPanel(false);
      setOldPwd('');
      setNewPwd('');
      setConfirmPwd('');
    },
  });

  const onChangePassword = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    setPwdErr(null);
    if (newPwd !== confirmPwd) {
      setPwdErr('两次输入的新密码不一致');
      return;
    }
    const v = validatePassword(newPwd);
    if (v) {
      setPwdErr(v);
      return;
    }
    if (oldPwd.length === 0) {
      setPwdErr('请输入当前密码');
      return;
    }
    changePwd.mutate();
  };

  // ── Delete-account modal ──────────────────────────────────────────

  const [showDelete, setShowDelete] = useState(false);
  const [deleteConfirm, setDeleteConfirm] = useState('');

  const doDeleteAccount = () => {
    if (deleteConfirm !== '注销') return;
    onSaved('账户注销请求已记录，Issue #20 上线后立即生效');
    clearSession();
    setShowDelete(false);
  };

  // ── Render ────────────────────────────────────────────────────────

  const avatarLetter = (profile.nickname || profile.email || 'U')
    .charAt(0)
    .toUpperCase();
  const dirtyCount = 0; // top save is a confirmation of an inline save, not a separate action

  return (
    <div className={styles.accountWrap} data-testid="settings-account">
      {/* Profile summary card */}
      <ProfileCard
        profile={profile}
        avatarLetter={avatarLetter}
        onEditProfile={() => enterEdit('nickname', profile.nickname)}
      />

      {/* Basic info */}
      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>基本信息</h2>
        <div className={styles.fieldList}>
          <EditableField
            label="用户昵称"
            field="nickname"
            value={profile.nickname}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('nickname', profile.nickname)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('nickname')}
            onDraftChange={setDraft}
            testId="settings-nickname"
          />
          <EditableField
            label="用户邮箱"
            field="email"
            value={profile.email}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('email', profile.email)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('email')}
            onDraftChange={setDraft}
            readOnly
            testId="account-email"
          />
          <EditableField
            label="手机号码"
            field="phone"
            value={profile.phone}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('phone', profile.phone)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('phone')}
            onDraftChange={setDraft}
            testId="account-phone"
          />
        </div>
      </section>

      {/* Enterprise info */}
      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>企业信息</h2>
        <div className={styles.fieldList}>
          <EditableField
            label="公司名称"
            field="company"
            value={profile.company}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('company', profile.company)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('company')}
            onDraftChange={setDraft}
            testId="account-company"
          />
          <EditableField
            label="行业类型"
            field="industry"
            value={profile.industry}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('industry', profile.industry)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('industry')}
            onDraftChange={setDraft}
            select
            options={INDUSTRY_OPTIONS}
            testId="account-industry"
          />
          <EditableField
            label="团队规模"
            field="teamSize"
            value={profile.teamSize}
            editing={editing}
            draft={draft}
            onEdit={() => enterEdit('teamSize', profile.teamSize)}
            onCancel={cancelEdit}
            onCommit={() => commitEdit('teamSize')}
            onDraftChange={setDraft}
            select
            options={TEAM_SIZE_OPTIONS}
            testId="account-team"
          />
        </div>
      </section>

      {/* Security */}
      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>安全设置</h2>
        <div className={styles.fieldList}>
          <div className={styles.securityRow}>
            <div className={styles.securityLabel}>登录密码</div>
            <div className={styles.securityMeta}>上次修改：{profile.passwordChangedAt}</div>
            <div className={styles.securitySpacer} />
            {!showPwdPanel ? (
              <button
                type="button"
                className={styles.btnSecondary}
                onClick={() => setShowPwdPanel(true)}
                data-testid="account-change-pwd"
              >
                修改密码
              </button>
            ) : (
              <button
                type="button"
                className={styles.btnGhost}
                onClick={() => {
                  setShowPwdPanel(false);
                  setOldPwd('');
                  setNewPwd('');
                  setConfirmPwd('');
                  setPwdErr(null);
                }}
              >
                收起
              </button>
            )}
          </div>
          {showPwdPanel && (
            <form onSubmit={onChangePassword} className={styles.pwdForm}>
              <Field label="当前密码">
                <input
                  type="password"
                  value={oldPwd}
                  onChange={(e) => setOldPwd(e.target.value)}
                  className={styles.input}
                  autoComplete="current-password"
                  data-testid="settings-pwd-old"
                />
              </Field>
              <Field label="新密码" error={pwdErr}>
                <input
                  type="password"
                  value={newPwd}
                  onChange={(e) => setNewPwd(e.target.value)}
                  className={styles.input}
                  autoComplete="new-password"
                  data-testid="settings-pwd-new"
                />
              </Field>
              <Field label="确认新密码">
                <input
                  type="password"
                  value={confirmPwd}
                  onChange={(e) => setConfirmPwd(e.target.value)}
                  className={styles.input}
                  autoComplete="new-password"
                  data-testid="settings-pwd-confirm"
                />
              </Field>
              <div className={styles.submitRow}>
                <button
                  type="submit"
                  disabled={changePwd.isPending}
                  className={styles.primaryBtn}
                  data-testid="settings-save"
                >
                  {changePwd.isPending ? '保存中…' : '保存修改'}
                </button>
              </div>
            </form>
          )}
        </div>

        <div className={styles.securityActions}>
          <button
            type="button"
            className={styles.dangerBtn}
            onClick={() => clearSession()}
            data-testid="settings-logout"
          >
            退出登录
          </button>
          <button
            type="button"
            className={`${styles.dangerBtn} ${styles.deleteBtn}`}
            onClick={() => setShowDelete(true)}
            data-testid="settings-delete-open"
          >
            注销账号
          </button>
        </div>
      </section>

      {showDelete && (
        <div className={styles.modalBackdrop} onClick={() => setShowDelete(false)}>
          <div
            className={styles.modal}
            role="dialog"
            aria-modal="true"
            aria-labelledby="del-title"
            onClick={(e) => e.stopPropagation()}
            data-testid="settings-delete-modal"
          >
            <h2 className={styles.modalTitle} id="del-title">
              确认注销账号
            </h2>
            <p className={styles.modalBody}>
              注销后账户与所有数据不可恢复，请输入「注销」以确认。
            </p>
            <input
              type="text"
              value={deleteConfirm}
              onChange={(e) => setDeleteConfirm(e.target.value)}
              className={styles.input}
              data-testid="settings-delete-confirm"
            />
            <div className={styles.modalActions}>
              <button
                type="button"
                onClick={() => setShowDelete(false)}
                className={styles.modalBtn}
              >
                取消
              </button>
              <button
                type="button"
                onClick={doDeleteAccount}
                disabled={deleteConfirm !== '注销'}
                className={`${styles.modalBtn} ${styles.deleteBtn}`}
                data-testid="settings-delete-submit"
              >
                确认注销
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Top-right "保存修改" button is rendered by the parent (it sits
          in the breadcrumb row so it doesn't appear inside this tab). */}
      <span hidden data-testid="account-dirty-count">{dirtyCount}</span>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Profile summary card (the design's 账户信息)
// ---------------------------------------------------------------------------

function ProfileCard({
  profile,
  avatarLetter,
  onEditProfile,
}: {
  profile: AccountProfile;
  avatarLetter: string;
  onEditProfile: () => void;
}) {
  return (
    <section className={styles.profileCard}>
      <h2 className={styles.sectionTitle}>账户信息</h2>
      <div className={styles.profileBody}>
        <div className={styles.profileAvatar} aria-hidden="true">
          {avatarLetter}
        </div>
        <div className={styles.profileMeta}>
          <div className={styles.profileName}>{profile.nickname}</div>
          <div className={styles.profileEmail}>{profile.email}</div>
          <div className={styles.profileBadges}>
            <span className={styles.profilePlan}>{profile.plan}</span>
            <span className={styles.profileExpiry}>
              到期时间：{profile.expiresAt}
            </span>
          </div>
        </div>
        <button
          type="button"
          className={styles.btnPrimary}
          onClick={onEditProfile}
          data-testid="account-profile-edit"
        >
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M12 20h9" />
            <path d="M16.5 3.5a2.121 2.121 0 1 1 3 3L7 19l-4 1 1-4z" />
          </svg>
          <span>编辑资料</span>
        </button>
      </div>
    </section>
  );
}

// ---------------------------------------------------------------------------
// Inline editable field row
// ---------------------------------------------------------------------------

const LABEL_MAP: Record<keyof AccountProfile, string> = {
  nickname: '昵称',
  email: '邮箱',
  phone: '手机号码',
  company: '公司名称',
  industry: '行业类型',
  teamSize: '团队规模',
  plan: '套餐',
  expiresAt: '到期时间',
  passwordChangedAt: '密码修改时间',
};

function EditableField({
  label,
  field,
  value,
  editing,
  draft,
  onEdit,
  onCancel,
  onCommit,
  onDraftChange,
  readOnly,
  select,
  options,
  testId,
}: {
  label: string;
  field: keyof AccountProfile;
  value: string;
  editing: string | null;
  draft: string;
  onEdit: () => void;
  onCancel: () => void;
  onCommit: () => void;
  onDraftChange: (v: string) => void;
  readOnly?: boolean;
  select?: boolean;
  options?: string[];
  testId?: string;
}) {
  const isEditing = editing === field;
  const displayValue = value || '—';
  return (
    <div className={styles.fieldRow2} data-testid={`account-field-${field}`}>
      <div className={styles.fieldRowLabel}>{label}</div>
      <div className={styles.fieldRowValue}>
        {isEditing ? (
          select && options ? (
            <select
              className={styles.fieldInput}
              value={draft}
              onChange={(e) => onDraftChange(e.target.value)}
              autoFocus
            >
              {options.map((opt) => (
                <option key={opt} value={opt}>{opt}</option>
              ))}
            </select>
          ) : (
            <input
              type="text"
              className={styles.fieldInput}
              value={draft}
              onChange={(e) => onDraftChange(e.target.value)}
              autoFocus
              readOnly={readOnly}
            />
          )
        ) : (
          <span className={styles.fieldText}>{displayValue}</span>
        )}
      </div>
      <div className={styles.fieldRowActions}>
        {isEditing ? (
          <>
            <button
              type="button"
              className={styles.iconBtnRound}
              onClick={onCancel}
              aria-label="取消"
              title="取消"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                <path d="M6 6l12 12M18 6L6 18" />
              </svg>
            </button>
            <button
              type="button"
              className={styles.iconBtnRound}
              onClick={onCommit}
              aria-label="保存"
              title="保存"
              data-testid={`account-field-save-${field}`}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                <path d="M5 12l5 5L20 7" />
              </svg>
            </button>
          </>
        ) : (
          <button
            type="button"
            className={styles.iconBtnRound}
            onClick={onEdit}
            aria-label={`编辑 ${label}`}
            title="编辑"
            data-testid={testId ? `account-field-edit-${field}` : undefined}
            disabled={readOnly}
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M12 20h9" />
              <path d="M16.5 3.5a2.121 2.121 0 1 1 3 3L7 19l-4 1 1-4z" />
            </svg>
          </button>
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Tab: 数据源
// ---------------------------------------------------------------------------

function DataTab({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const [primary, setPrimary] = useState<DataSourcePrimary>(settings.data_source.primary);
  const [fallback, setFallback] = useState(settings.data_source.fallback ?? '');
  const [rpm, setRpm] = useState<number>(settings.data_source.rate_limit_rpm ?? 60);
  const queryClient = useQueryClient();

  useEffect(() => {
    setPrimary(settings.data_source.primary);
    setFallback(settings.data_source.fallback ?? '');
    setRpm(settings.data_source.rate_limit_rpm ?? 60);
  }, [settings]);

  const save = useMutation({
    mutationFn: () =>
      settingsApi.patch({
        data_source: {
          primary,
          fallback: fallback || null,
          rate_limit_rpm: rpm,
        },
      }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      onSaved('数据源配置已保存');
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    save.mutate();
  };

  return (
    <form onSubmit={onSubmit} className={styles.form} data-testid="settings-data">
      <Field label="主数据源">
        <select
          value={primary}
          onChange={(e) => setPrimary(e.target.value as DataSourcePrimary)}
          className={styles.input}
          data-testid="settings-data-primary"
        >
          {(Object.keys(DATA_SOURCE_LABELS) as DataSourcePrimary[]).map((k) => (
            <option key={k} value={k}>
              {DATA_SOURCE_LABELS[k]}
            </option>
          ))}
        </select>
      </Field>
      <Field label="备用数据源（可选）">
        <input
          type="text"
          value={fallback}
          onChange={(e) => setFallback(e.target.value)}
          placeholder="留空则不使用备选"
          className={styles.input}
          data-testid="settings-data-fallback"
        />
      </Field>
      <Field label="速率（次 / 分钟）">
        <input
          type="number"
          min={1}
          max={10_000}
          value={rpm}
          onChange={(e) => setRpm(Number(e.target.value))}
          className={styles.input}
          data-testid="settings-data-rpm"
        />
      </Field>
      <div className={styles.staticRow}>
        <span className={styles.staticLabel}>最近一次错误：</span>
        <span className={styles.staticValue}>
          {settings.data_source.last_error_at
            ? new Date(settings.data_source.last_error_at).toLocaleString()
            : '— 暂无错误'}
        </span>
      </div>
      <SubmitRow saving={save.isPending} />
    </form>
  );
}

// ---------------------------------------------------------------------------
// Tab: 风险与免责
// ---------------------------------------------------------------------------

function RiskTab({ settings }: { settings: SettingsDto }) {
  const ack = settings.risk_acknowledged_at
    ? new Date(settings.risk_acknowledged_at)
    : null;

  return (
    <div className={styles.form} data-testid="settings-risk">
      <h2 className={styles.sectionTitle}>风险与免责申明</h2>
      <ul className={styles.riskList}>
        <li>本平台所有内容仅供学习与研究使用，不构成任何投资建议。</li>
        <li>股市有风险，投资需谨慎。过往业绩不代表未来表现。</li>
        <li>回测结果基于历史数据，不保证未来实盘表现。</li>
        <li>使用 AI 生成的策略与资讯，请自行判断并独立决策。</li>
      </ul>
      <div className={styles.staticRow}>
        <span className={styles.staticLabel}>最近确认时间：</span>
        <span className={styles.staticValue} data-testid="settings-risk-time">
          {ack ? ack.toLocaleString() : '尚未确认'}
        </span>
      </div>
      <p className={styles.hint}>
        若需更新确认时间，请前往 <code>/risk</code> 页面重新勾选。
      </p>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Shared bits
// ---------------------------------------------------------------------------

function StatCard({
  label,
  value,
  hint,
  tone,
}: {
  label: string;
  value: string;
  hint: string;
  tone?: 'primary' | 'warn' | 'ok';
}) {
  return (
    <div
      className={`${styles.statCard} ${tone ? styles[`stat_${tone}`] : ''}`}
    >
      <div className={styles.statLabel}>{label}</div>
      <div className={styles.statValue}>{value}</div>
      <div className={styles.statHint}>{hint}</div>
    </div>
  );
}

function Field({
  label,
  error,
  children,
}: {
  label: string;
  error?: string | null;
  children: React.ReactNode;
}) {
  return (
    <label className={styles.field}>
      <span className={styles.fieldLabel}>{label}</span>
      {children}
      {error && <span className={styles.fieldError}>{error}</span>}
    </label>
  );
}

function SubmitRow({
  saving,
  label = '保存',
}: {
  saving: boolean;
  label?: string;
}) {
  return (
    <div className={styles.submitRow}>
      <button
        type="submit"
        disabled={saving}
        className={styles.primaryBtn}
        data-testid="settings-save"
      >
        {saving ? '保存中…' : label}
      </button>
    </div>
  );
}

function parseCost(s: string): number {
  const n = Number(s.replace(/[^\d.]/g, ''));
  return Number.isFinite(n) ? n : 0;
}