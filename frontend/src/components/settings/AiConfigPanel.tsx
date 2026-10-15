/**
 * AI 配置面板 (Issue: 模型配置 redesign).
 *
 * Three sections stacked top-to-bottom:
 *   1. 连接状态  — wifi indicator + 模型 · Key 摘要 + "测试" 按钮
 *   2. 快速预设  — chip row (custom / OpenAI / DeepSeek / 通义千问 / 智谱 GLM / Kimi)
 *      选中 chip 仅做表内 fill，不调接口；提交由 "保存修改" 完成
 *   3. 当前预设 配置表单 — API 地址 / 模型 / API Key / USER-AGENT / tokens
 *
 * Presets catalogue lives in `lib/aiPresets.ts`; this component only
 * consumes it. "custom" preset reads back the backend's saved values.
 */

import { FormEvent, ReactNode, useEffect, useState } from 'react';
import { useMutation, useQueryClient } from '@tanstack/react-query';

import {
  AiConfigPatch,
  SettingsDto,
  settingsApi,
  validateContextWindow,
  validateMaxTokens,
  validateUserAgent,
} from '../../api/settings';
import { ApiError } from '../../api/error';
import { AI_PRESETS, DEFAULT_PRESET_ID, findPreset } from '../../lib/aiPresets';
import styles from '../../pages/Settings.module.css';

interface FormErrors {
  maxTokens?: string;
  context?: string;
  userAgent?: string;
}

export default function AiConfigPanel({
  settings,
  onSaved,
}: {
  settings: SettingsDto;
  onSaved: (m: string) => void;
}) {
  const queryClient = useQueryClient();
  const ai = settings.ai_config;

  // 当前选中的预设 id（保存提交后从后端拉回）
  const [presetId, setPresetId] = useState<string>(ai.provider ?? DEFAULT_PRESET_ID);
  const preset = findPreset(presetId);

  // 表单字段
  const [baseUrl, setBaseUrl] = useState(ai.base_url ?? '');
  const [model, setModel] = useState(ai.model ?? '');
  const [apiKey, setApiKey] = useState('');
  const [showApiKey, setShowApiKey] = useState(false);
  const [useCustomUA, setUseCustomUA] = useState(Boolean(ai.user_agent));
  const [userAgent, setUserAgent] = useState(ai.user_agent ?? '');
  const [maxTokens, setMaxTokens] = useState<number>(ai.max_tokens ?? 16384);
  const [contextWindow, setContextWindow] = useState<number>(ai.context_window ?? 128000);

  // 行内校验错误
  const [errors, setErrors] = useState<FormErrors>({});

  // 后端数据更新时回填
  useEffect(() => {
    setPresetId(ai.provider ?? DEFAULT_PRESET_ID);
    setBaseUrl(ai.base_url ?? '');
    setModel(ai.model ?? '');
    setUserAgent(ai.user_agent ?? '');
    setUseCustomUA(Boolean(ai.user_agent));
    setMaxTokens(ai.max_tokens ?? 16384);
    setContextWindow(ai.context_window ?? 128000);
  }, [
    ai.provider,
    ai.base_url,
    ai.model,
    ai.user_agent,
    ai.max_tokens,
    ai.context_window,
  ]);

  // 切换 chip：仅填表，不调接口
  const onSelectPreset = (id: string) => {
    setPresetId(id);
    setErrors({});
    const next = findPreset(id);
    if (next.external) return;
    if (next.custom) {
      setBaseUrl(ai.base_url ?? '');
      setModel(ai.model ?? '');
    } else {
      setBaseUrl(next.defaultBaseUrl);
      setModel(next.defaultModel);
    }
  };

  // ── 保存 ──────────────────────────────────────────────────────────

  const saveMut = useMutation({
    mutationFn: () => {
      const next: FormErrors = {};
      const mErr = validateMaxTokens(maxTokens);
      if (mErr) next.maxTokens = mErr;
      const cErr = validateContextWindow(contextWindow);
      if (cErr) next.context = cErr;
      const uErr = useCustomUA ? validateUserAgent(userAgent) : null;
      if (uErr) next.userAgent = uErr;
      if (Object.keys(next).length > 0) {
        setErrors(next);
        throw new ApiError(0, {
          code: 'validation.out_of_range',
          message: '请检查表单输入',
        });
      }

      const patch: AiConfigPatch = {
        provider: presetId,
        base_url: baseUrl.trim() || null,
        model: model.trim() || null,
        max_tokens: maxTokens,
        context_window: contextWindow,
      };

      // USER-AGENT 三态：开关关闭 → 清空；开关打开 + 有值 → 设置；
      // 开关打开 + 空 → 清空（避免存空字符串）
      if (useCustomUA) {
        if (userAgent.trim()) patch.user_agent = userAgent.trim();
        else patch.clear_user_agent = true;
      } else {
        patch.clear_user_agent = true;
      }

      if (apiKey.trim()) patch.api_key = apiKey.trim();

      return settingsApi.patch({ ai_config: patch });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      setApiKey('');
      onSaved('AI 配置已保存');
    },
  });

  // ── 测试连接（用后端已保存的值） ──────────────────────────────

  const testMut = useMutation({
    mutationFn: () => settingsApi.testAi(),
    onSuccess: (res) => onSaved(`连接正常 · ${res.latency_ms}ms`),
    onError: (e: unknown) => {
      const err = e as ApiError;
      onSaved(`连接失败 · ${err?.message ?? '请稍后再试'}`);
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    saveMut.mutate();
  };

  // ── 渲染 ────────────────────────────────────────────────────────

  const statusLabel = ai.has_api_key ? 'AI 已连接' : 'AI 未配置';
  const statusSubtitle = ai.has_api_key
    ? `${ai.model ?? preset.defaultModel ?? '—'} · API Key 已配置`
    : `${ai.model ?? preset.defaultModel ?? '—'} · API Key 未配置`;

  return (
    <div className={styles.aiWrap} data-testid="settings-ai">
      {/* ───── 连接状态 ──────────────────────────────────────────── */}
      <section className={styles.section}>
        <header className={styles.sectionHead}>
          <h2 className={styles.sectionTitle}>连接状态</h2>
          <button
            type="button"
            className={styles.btnGhost}
            onClick={() => testMut.mutate()}
            disabled={testMut.isPending}
            data-testid="settings-ai-test"
          >
            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="M5 12.55a11 11 0 0 1 14.08 0" />
              <path d="M1.42 9a16 16 0 0 1 21.16 0" />
              <path d="M8.53 16.11a6 6 0 0 1 6.95 0" />
              <circle cx="12" cy="20" r="1" />
            </svg>
            <span>{testMut.isPending ? '测试中…' : '测试'}</span>
          </button>
        </header>

        <div className={styles.statusRow}>
          <div
            className={`${styles.statusDot} ${
              ai.has_api_key ? styles.statusDotOk : styles.statusDotIdle
            }`}
            aria-hidden="true"
          >
            <svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
              <path d="M5 12.55a11 11 0 0 1 14.08 0" />
              <path d="M1.42 9a16 16 0 0 1 21.16 0" />
              <path d="M8.53 16.11a6 6 0 0 1 6.95 0" />
              <circle cx="12" cy="20" r="1.2" fill="currentColor" />
            </svg>
          </div>
          <div className={styles.statusMeta}>
            <div
              className={styles.statusName}
              data-testid="settings-ai-status-label"
            >
              {statusLabel}
            </div>
            <div className={styles.statusSub}>{statusSubtitle}</div>
          </div>
        </div>
      </section>

      {/* ───── 快速预设 ──────────────────────────────────────────── */}
      <section className={styles.section}>
        <header className={styles.sectionHead}>
          <h2 className={styles.sectionTitle}>快速预设</h2>
        </header>

        <div className={styles.chipsRow} role="tablist" aria-label="Provider 预设">
          {AI_PRESETS.map((p) => {
            if (p.external) {
              return (
                <a
                  key={p.id}
                  className={styles.chip}
                  href={p.externalHref}
                  target="_blank"
                  rel="noopener noreferrer"
                  data-testid={`settings-ai-preset-${p.id}`}
                >
                  <span>{p.name}</span>
                  <span aria-hidden="true" className={styles.chipArrow}>›</span>
                </a>
              );
            }
            const isActive = presetId === p.id;
            return (
              <button
                key={p.id}
                type="button"
                className={`${styles.chip} ${isActive ? styles.chipActive : ''}`}
                aria-pressed={isActive}
                onClick={() => onSelectPreset(p.id)}
                data-testid={`settings-ai-preset-${p.id}`}
              >
                <span>{p.name}</span>
                {p.badge && <span className={styles.chipBadge}>{p.badge}</span>}
              </button>
            );
          })}
        </div>

        <div className={styles.presetMeta}>
          <p className={styles.presetDesc}>{preset.description}</p>
          {preset.website && (
            <a
              className={styles.presetLink}
              href={`https://${preset.website}`}
              target="_blank"
              rel="noopener noreferrer"
            >
              <span>{preset.website}</span>
              <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                <path d="M7 17L17 7M7 7h10v10" />
              </svg>
            </a>
          )}
        </div>
      </section>

      {/* ───── 当前预设 配置表单 ────────────────────────────────── */}
      <form onSubmit={onSubmit} className={styles.providerForm} data-testid="settings-ai-form">
        <section className={styles.section}>
          <header className={styles.sectionHead}>
            <h2 className={styles.sectionTitle}>{preset.name} 配置</h2>
            <span className={styles.apiType}>{preset.apiType}</span>
          </header>

          <div className={styles.formGrid}>
            <Field label="API 地址" full>
              <input
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                placeholder="https://api.example.com/v1"
                className={styles.input}
                data-testid="settings-ai-base"
              />
            </Field>

            <Field label="模型">
              <input
                value={model}
                onChange={(e) => setModel(e.target.value)}
                placeholder="model-id"
                className={styles.input}
                data-testid="settings-ai-model"
              />
            </Field>

            <Field label="API KEY">
              <div className={styles.apiKeyRow}>
                <input
                  type={showApiKey ? 'text' : 'password'}
                  value={apiKey}
                  onChange={(e) => setApiKey(e.target.value)}
                  placeholder={
                    ai.has_api_key ? '已保存 · 留空则保持不变' : '请输入 API Key'
                  }
                  className={styles.input}
                  data-testid="settings-ai-key"
                />
                <button
                  type="button"
                  className={styles.iconBtn}
                  onClick={() => setShowApiKey((s) => !s)}
                  aria-label={showApiKey ? '隐藏 API Key' : '显示 API Key'}
                  title={showApiKey ? '隐藏' : '显示'}
                  data-testid="settings-ai-key-toggle"
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                    {showApiKey ? (
                      <>
                        <path d="M17.94 17.94A10.94 10.94 0 0 1 12 20c-7 0-11-8-11-8a19.6 19.6 0 0 1 5.06-5.94" />
                        <path d="M9.9 4.24A10.94 10.94 0 0 1 12 4c7 0 11 8 11 8a19.7 19.7 0 0 1-3.17 4.19" />
                        <path d="M14.12 14.12a3 3 0 1 1-4.24-4.24" />
                        <line x1="1" y1="1" x2="23" y2="23" />
                      </>
                    ) : (
                      <>
                        <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
                        <circle cx="12" cy="12" r="3" />
                      </>
                    )}
                  </svg>
                </button>
              </div>
            </Field>

            <Field label="自定义 USER-AGENT" full>
              <div className={styles.uaRow}>
                <button
                  type="button"
                  className={`${styles.toggle} ${useCustomUA ? styles.toggleOn : ''}`}
                  onClick={() => setUseCustomUA((s) => !s)}
                  aria-pressed={useCustomUA}
                  aria-label="自定义 USER-AGENT"
                  title="自定义 USER-AGENT"
                  data-testid="settings-ai-ua-toggle"
                  role="switch"
                >
                  <span className={styles.toggleKnob} />
                </button>
                {useCustomUA ? (
                  <>
                    <input
                      value={userAgent}
                      onChange={(e) => setUserAgent(e.target.value)}
                      placeholder="Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) ..."
                      className={`${styles.input} ${styles.inputMono}`}
                      data-testid="settings-ai-ua"
                    />
                    <button
                      type="button"
                      className={styles.btnGhost}
                      onClick={() => setUserAgent(randomUserAgent())}
                      data-testid="settings-ai-ua-random"
                    >
                      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                        <path d="M16 3h5v5" />
                        <path d="M4 20L21 3" />
                        <path d="M21 16v5h-5" />
                        <path d="M15 15l6 6" />
                        <path d="M4 4l5 5" />
                      </svg>
                      <span>随机</span>
                    </button>
                  </>
                ) : (
                  <span className={styles.uaHint}>
                    关闭时使用 reqwest 默认 UA · 开启后可填写自定义值
                  </span>
                )}
              </div>
              {errors.userAgent && (
                <span className={styles.fieldError}>{errors.userAgent}</span>
              )}
            </Field>

            <Field label="输出上限 MAX_TOKENS" error={errors.maxTokens}>
              <input
                type="number"
                min={1}
                max={32_768}
                value={maxTokens}
                onChange={(e) => setMaxTokens(Number(e.target.value))}
                className={styles.input}
                data-testid="settings-ai-max-tokens"
              />
            </Field>

            <Field label="上下文窗口（输入上限）" error={errors.context}>
              <input
                type="number"
                min={1}
                max={2_000_000}
                value={contextWindow}
                onChange={(e) => setContextWindow(Number(e.target.value))}
                className={styles.input}
                data-testid="settings-ai-context"
              />
            </Field>
          </div>

          <div className={styles.submitRow}>
            <button
              type="submit"
              disabled={saveMut.isPending}
              className={styles.primaryBtn}
              data-testid="settings-ai-save"
            >
              {saveMut.isPending ? '保存中…' : '保存修改'}
            </button>
          </div>
        </section>
      </form>
    </div>
  );
}

function Field({
  label,
  error,
  full,
  children,
}: {
  label: string;
  error?: string;
  full?: boolean;
  children: ReactNode;
}) {
  return (
    <label className={`${styles.field} ${full ? styles.fieldFull : ''}`}>
      <span className={styles.fieldLabel}>{label}</span>
      {children}
      {error && <span className={styles.fieldError}>{error}</span>}
    </label>
  );
}

const UA_POOL: string[] = [
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36',
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36',
  'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36',
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:121.0) Gecko/20100101 Firefox/121.0',
  'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.2 Safari/605.1.15',
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/121.0.0.0 Safari/537.36 Edg/121.0.0.0',
];

function randomUserAgent(): string {
  return UA_POOL[Math.floor(Math.random() * UA_POOL.length)];
}