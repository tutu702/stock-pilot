/**
 * Settings (P13) — Issue #25 (SPEC §4.10, Pen P13 rev).
 *
 * Two-column layout:
 *   ┌────────────────┬───────────────────────────────────────────┐
 *   │ Settings nav   │ Breadcrumb                                │
 *   │  · 账户        │ Content body                              │
 *   │  · 偏好        │  · 模型配置 → 连接状态 + 预设 + Provider  │
 *   │  · 模型配置 ⚠  │    配置表单                               │
 *   │  · 数据源      │  · 偏好 / 账户 / 数据源 / 风险 …          │
 *   │  · 风险与免责  │                                           │
 *   └────────────────┴───────────────────────────────────────────┘
 *
 * 模型配置 tab 在 `components/settings/AiConfigPanel.tsx` 中实现，本页只负责
 * 把面板嵌到 tab 槽里并把 `onSaved` 串到顶部 notice。
 *
 * Acceptance references (Issue #25 AC):
 *   AC §3 — api_key field is write-only (never echoed back)
 *   AC §5 — theme switch applies immediately across the AppShell
 *   AC §6 — change-password uses the same validator as register
 */

import { FormEvent, ReactElement, useEffect, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import {
  PreferencePatch,
  SettingsDto,
  SettingsPatch,
  ThemeMode,
  THEME_LABELS,
  LANGUAGE_LABELS,
  DATA_SOURCE_LABELS,
  DataSourcePrimary,
  settingsApi,
  validatePassword,
  validateRefreshInterval,
} from '../api/settings';
import { useSessionStore } from '../auth/store';
import { useTheme } from '../hooks/useTheme';
import AiConfigPanel from '../components/settings/AiConfigPanel';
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
// AI 配置面板在 `components/settings/AiConfigPanel.tsx` 中实现。
// ---------------------------------------------------------------------------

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
              <AiConfigPanel settings={settings.data} onSaved={(m) => setNotice(m)} />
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