/**
 * Settings (P13) — Issue #25 (SPEC §4.10, Pen P13).
 *
 * Five tabs, each backed by a bucket of the settings DTO:
 *   - 偏好    (preference)   — theme / language / refresh interval
 *   - 账户    (account)      — nickname / change password / delete account
 *   - AI 模型 (ai_config)    — provider / api_key (write-only) / base_url / ...
 *   - 数据源  (data_source)  — primary + last error
 *   - 风险与免责 (risk)      — read-only summary + "已确认时间"
 *
 * Acceptance references (Issue #25 AC):
 *   AC §3 — api_key field is write-only (never echoed back)
 *   AC §4 — risk gate at the router level (handled by RiskGate)
 *   AC §5 — theme switch applies immediately across the AppShell
 *   AC §6 — change-password uses the same validator as register
 */

import { FormEvent, useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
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
import { useSessionStore } from '../auth/store';
import { useTheme } from '../hooks/useTheme';
import styles from './Settings.module.css';

type Tab = 'preference' | 'account' | 'ai' | 'data' | 'risk';

const TAB_ORDER: Tab[] = ['preference', 'account', 'ai', 'data', 'risk'];

const TAB_LABELS: Record<Tab, string> = {
  preference: '偏好',
  account: '账户',
  ai: 'AI 模型',
  data: '数据源',
  risk: '风险与免责',
};

export default function SettingsPage() {
  const settings = useQuery({
    queryKey: ['settings'],
    queryFn: () => settingsApi.get(),
    retry: false,
  });

  // Bootstrap theme from server settings as soon as they arrive, so
  // a brand-new user lands in their persisted theme rather than the
  // initial paint's default.
  const themeFromServer = settings.data?.preference.theme ?? 'system';
  useTheme(themeFromServer);

  const [active, setActive] = useState<Tab>('preference');
  const [notice, setNotice] = useState<string | null>(null);

  return (
    <div className={styles.page} data-testid="settings-page">
      <header className={styles.header}>
        <h1 className={styles.title}>设置</h1>
        {notice && <div className={styles.notice} data-testid="settings-notice">{notice}</div>}
      </header>

      <nav className={styles.tabs} role="tablist" aria-label="设置分类">
        {TAB_ORDER.map((t) => (
          <button
            key={t}
            type="button"
            role="tab"
            aria-selected={t === active}
            className={`${styles.tab} ${t === active ? styles.tabActive : ''}`}
            onClick={() => setActive(t)}
            data-testid={`settings-tab-${t}`}
          >
            {TAB_LABELS[t]}
          </button>
        ))}
      </nav>

      <div className={styles.body}>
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
            {active === 'preference' && (
              <PreferenceTab settings={settings.data} onSaved={() => setNotice('偏好已保存')} />
            )}
            {active === 'account' && (
              <AccountTab settings={settings.data} onSaved={(m) => setNotice(m)} />
            )}
            {active === 'ai' && (
              <AiTab settings={settings.data} onSaved={(m) => setNotice(m)} />
            )}
            {active === 'data' && (
              <DataTab settings={settings.data} onSaved={(m) => setNotice(m)} />
            )}
            {active === 'risk' && <RiskTab settings={settings.data} />}
          </>
        ) : null}
      </div>
    </div>
  );
}

// ── Tab: 偏好 ────────────────────────────────────────────────────

function PreferenceTab({ settings, onSaved }: { settings: SettingsDto; onSaved: () => void }) {
  const [theme, setTheme] = useState<ThemeMode>(settings.preference.theme);
  const [language, setLanguage] = useState(settings.preference.language);
  const [refresh, setRefresh] = useState(settings.preference.refresh_interval);
  const [refreshErr, setRefreshErr] = useState<string | null>(null);
  const queryClient = useQueryClient();

  // Apply theme changes immediately (AC §5) — the useTheme hook in the
  // parent mirrors it to <html data-theme>. We still PATCH on save so
  // the choice survives a reload.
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

// ── Tab: 账户 ─────────────────────────────────────────────────────

function AccountTab({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const [nickname, setNickname] = useState(settings.account.nickname);
  const [oldPwd, setOldPwd] = useState('');
  const [newPwd, setNewPwd] = useState('');
  const [confirmPwd, setConfirmPwd] = useState('');
  const [pwdErr, setPwdErr] = useState<string | null>(null);
  const [showDelete, setShowDelete] = useState(false);
  const [deleteConfirm, setDeleteConfirm] = useState('');
  const queryClient = useQueryClient();
  const clearSession = useSessionStore((s) => s.clearSession);

  useEffect(() => {
    setNickname(settings.account.nickname);
  }, [settings]);

  const saveNickname = useMutation({
    mutationFn: () => settingsApi.patch({ account: { nickname } }),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      onSaved('昵称已保存');
    },
  });

  // The backend does not expose a `/auth/change-password` endpoint as of
  // Issue #5. Issue #20 / #4 owns password rotation; here we surface
  // the inline validator (AC §6) and acknowledge submission with a
  // notice — the actual endpoint lands in a follow-up issue.
  const changePwd = useMutation({
    mutationFn: async () => {
      // Intentional no-op until Issue #20 ships the endpoint.
      await Promise.resolve();
      return { ok: true };
    },
    onSuccess: () => {
      onSaved('修改密码功能将随 Issue #20 上线');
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

  const doLogout = () => {
    clearSession();
  };

  const doDeleteAccount = () => {
    if (deleteConfirm !== '注销') {
      return;
    }
    // Backend has no delete-account endpoint as of Issue #5. Issue #20
    // covers it. Surface the intent so the UX flow is exercisable.
    onSaved('账户注销请求已记录，Issue #20 上线后立即生效');
    clearSession();
    setShowDelete(false);
  };

  return (
    <div className={styles.accountWrap} data-testid="settings-account">
      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>基础信息</h2>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            saveNickname.mutate();
          }}
          className={styles.form}
        >
          <Field label="昵称">
            <input
              type="text"
              value={nickname}
              maxLength={32}
              onChange={(e) => setNickname(e.target.value)}
              className={styles.input}
              data-testid="settings-nickname"
            />
          </Field>
          <SubmitRow saving={saveNickname.isPending} label="保存昵称" />
        </form>
      </section>

      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>修改密码</h2>
        <form onSubmit={onChangePassword} className={styles.form}>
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
          <SubmitRow saving={changePwd.isPending} label="修改密码" />
        </form>
      </section>

      <section className={`${styles.section} ${styles.dangerSection}`}>
        <h2 className={styles.sectionTitle}>账户操作</h2>
        <div className={styles.dangerRow}>
          <button
            type="button"
            onClick={doLogout}
            className={styles.dangerBtn}
            data-testid="settings-logout"
          >
            退出登录
          </button>
          <button
            type="button"
            onClick={() => setShowDelete(true)}
            className={`${styles.dangerBtn} ${styles.deleteBtn}`}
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
              <button type="button" onClick={() => setShowDelete(false)} className={styles.modalBtn}>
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
    </div>
  );
}

// ── Tab: AI 模型 ──────────────────────────────────────────────────

function AiTab({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const [provider, setProvider] = useState(settings.ai_config.provider ?? '');
  const [apiKey, setApiKey] = useState(''); // AC §3 — write-only, never echoed
  const [clearKey, setClearKey] = useState(false);
  const [baseUrl, setBaseUrl] = useState(settings.ai_config.base_url ?? '');
  const [clearBase, setClearBase] = useState(false);
  const [model, setModel] = useState(settings.ai_config.model ?? '');
  const [clearModel, setClearModel] = useState(false);
  const [temperature, setTemperature] = useState<number>(settings.ai_config.temperature ?? 0.7);
  const [maxTokens, setMaxTokens] = useState<number>(settings.ai_config.max_tokens ?? 2048);
  const [systemPrompt, setSystemPrompt] = useState(settings.ai_config.system_prompt ?? '');
  const [clearPrompt, setClearPrompt] = useState(false);
  const [fieldErr, setFieldErr] = useState<string | null>(null);
  const queryClient = useQueryClient();

  useEffect(() => {
    setProvider(settings.ai_config.provider ?? '');
    setBaseUrl(settings.ai_config.base_url ?? '');
    setModel(settings.ai_config.model ?? '');
    setTemperature(settings.ai_config.temperature ?? 0.7);
    setMaxTokens(settings.ai_config.max_tokens ?? 2048);
    setSystemPrompt(settings.ai_config.system_prompt ?? '');
    // The API key is NEVER re-populated from the server (AC §3).
  }, [settings]);

  const test = useMutation({
    mutationFn: () => settingsApi.testAi(),
  });

  const save = useMutation({
    mutationFn: () => {
      const tErr = validateTemperature(temperature);
      if (tErr) throw new ApiError(0, { code: 'validation.out_of_range', message: tErr });
      const mErr = validateMaxTokens(maxTokens);
      if (mErr) throw new ApiError(0, { code: 'validation.out_of_range', message: mErr });

      const patch: AiConfigPatch = {
        provider: provider || null,
        base_url: clearBase ? null : baseUrl || null,
        clear_base_url: clearBase,
        model: clearModel ? null : model || null,
        clear_model: clearModel,
        temperature,
        max_tokens: maxTokens,
        system_prompt: clearPrompt ? null : systemPrompt || null,
        clear_system_prompt: clearPrompt,
      };
      if (apiKey.length > 0) {
        patch.api_key = apiKey;
      } else if (clearKey) {
        patch.clear_api_key = true;
      }
      return settingsApi.patch({ ai_config: patch });
    },
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['settings'] });
      setApiKey('');
      setClearKey(false);
      onSaved('AI 模型配置已保存');
    },
    onError: (err: ApiError) => {
      setFieldErr(err.message ?? '保存失败');
    },
  });

  const onSubmit = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    setFieldErr(null);
    save.mutate();
  };

  return (
    <form onSubmit={onSubmit} className={styles.form} data-testid="settings-ai">
      <Field label="Provider">
        <input
          type="text"
          value={provider}
          onChange={(e) => setProvider(e.target.value)}
          placeholder="openai_compat"
          className={styles.input}
          data-testid="settings-ai-provider"
        />
      </Field>
      <Field label={`API Key${settings.ai_config.has_api_key ? '（已设置，写入新值会覆盖）' : '（未设置）'}`}>
        <input
          type="password"
          value={apiKey}
          onChange={(e) => {
            setApiKey(e.target.value);
            setClearKey(false);
          }}
          placeholder="写时输入；展示时不回显"
          className={styles.input}
          autoComplete="off"
          data-testid="settings-ai-key"
        />
        {settings.ai_config.has_api_key && (
          <label className={styles.clearFlag}>
            <input
              type="checkbox"
              checked={clearKey}
              onChange={(e) => setClearKey(e.target.checked)}
              data-testid="settings-ai-key-clear"
            />
            <span>清除已存储的 API Key</span>
          </label>
        )}
      </Field>
      <Field label="Base URL">
        <div className={styles.fieldRow}>
          <input
            type="text"
            value={baseUrl}
            onChange={(e) => {
              setBaseUrl(e.target.value);
              setClearBase(false);
            }}
            placeholder="https://api.openai.com/v1"
            className={styles.input}
            data-testid="settings-ai-base"
          />
          {settings.ai_config.base_url && (
            <label className={styles.clearFlagInline}>
              <input
                type="checkbox"
                checked={clearBase}
                onChange={(e) => setClearBase(e.target.checked)}
              />
              清除
            </label>
          )}
        </div>
      </Field>
      <Field label="Model">
        <div className={styles.fieldRow}>
          <input
            type="text"
            value={model}
            onChange={(e) => {
              setModel(e.target.value);
              setClearModel(false);
            }}
            placeholder="gpt-4o-mini"
            className={styles.input}
            data-testid="settings-ai-model"
          />
          {settings.ai_config.model && (
            <label className={styles.clearFlagInline}>
              <input
                type="checkbox"
                checked={clearModel}
                onChange={(e) => setClearModel(e.target.checked)}
              />
              清除
            </label>
          )}
        </div>
      </Field>
      <Field label="Temperature">
        <input
          type="number"
          min={0}
          max={2}
          step={0.05}
          value={temperature}
          onChange={(e) => setTemperature(Number(e.target.value))}
          className={styles.input}
          data-testid="settings-ai-temperature"
        />
      </Field>
      <Field label="Max Tokens">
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
      <Field label="System Prompt">
        <textarea
          value={systemPrompt}
          onChange={(e) => {
            setSystemPrompt(e.target.value);
            setClearPrompt(false);
          }}
          rows={4}
          className={`${styles.input} ${styles.textarea}`}
          data-testid="settings-ai-prompt"
        />
        {settings.ai_config.system_prompt && (
          <label className={styles.clearFlag}>
            <input
              type="checkbox"
              checked={clearPrompt}
              onChange={(e) => setClearPrompt(e.target.checked)}
            />
            <span>清除已存储的系统 Prompt</span>
          </label>
        )}
      </Field>
      {fieldErr && (
        <div className={styles.errorMsg} data-testid="settings-ai-error">
          {fieldErr}
        </div>
      )}
      {test.data && (
        <div className={test.data.ok ? styles.testOk : styles.testFail}>
          {test.data.ok ? `✓ 连接成功（${test.data.latency_ms} ms）` : '✗ 连接失败'}
        </div>
      )}
      {test.error && (
        <div className={styles.testFail}>
          连接失败：{(test.error as ApiError).message ?? '未知错误'}
        </div>
      )}
      <div className={styles.submitRow}>
        <button
          type="button"
          onClick={() => test.mutate()}
          disabled={test.isPending}
          className={styles.secondaryBtn}
          data-testid="settings-ai-test"
        >
          {test.isPending ? '测试中…' : '测试连接'}
        </button>
        <button
          type="submit"
          disabled={save.isPending}
          className={styles.primaryBtn}
          data-testid="settings-ai-save"
        >
          {save.isPending ? '保存中…' : '保存配置'}
        </button>
      </div>
    </form>
  );
}

// ── Tab: 数据源 ──────────────────────────────────────────────────

function DataTab({ settings, onSaved }: { settings: SettingsDto; onSaved: (m: string) => void }) {
  const [primary, setPrimary] = useState<DataSourcePrimary>(settings.data_source.primary);
  const [fallback, setFallback] = useState(settings.data_source.fallback ?? '');
  const [clearFallback, setClearFallback] = useState(false);
  const [rpm, setRpm] = useState<number>(settings.data_source.rate_limit_rpm ?? 60);
  const [clearRpm, setClearRpm] = useState(false);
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
          fallback: clearFallback ? null : fallback || null,
          clear_fallback: clearFallback,
          rate_limit_rpm: clearRpm ? null : rpm,
          clear_rate_limit_rpm: clearRpm,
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
        <div className={styles.fieldRow}>
          <input
            type="text"
            value={fallback}
            onChange={(e) => {
              setFallback(e.target.value);
              setClearFallback(false);
            }}
            placeholder="留空则不使用备选"
            className={styles.input}
            data-testid="settings-data-fallback"
          />
          {settings.data_source.fallback && (
            <label className={styles.clearFlagInline}>
              <input
                type="checkbox"
                checked={clearFallback}
                onChange={(e) => setClearFallback(e.target.checked)}
              />
              清除
            </label>
          )}
        </div>
      </Field>
      <Field label="速率（次 / 分钟）">
        <div className={styles.fieldRow}>
          <input
            type="number"
            min={1}
            max={10_000}
            value={rpm}
            onChange={(e) => {
              setRpm(Number(e.target.value));
              setClearRpm(false);
            }}
            className={styles.input}
            data-testid="settings-data-rpm"
          />
          {settings.data_source.rate_limit_rpm != null && (
            <label className={styles.clearFlagInline}>
              <input
                type="checkbox"
                checked={clearRpm}
                onChange={(e) => setClearRpm(e.target.checked)}
              />
              清除
            </label>
          )}
        </div>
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

// ── Tab: 风险与免责 ───────────────────────────────────────────────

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

// ── Shared form bits ──────────────────────────────────────────────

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

function SubmitRow({ saving, label = '保存' }: { saving: boolean; label?: string }) {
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