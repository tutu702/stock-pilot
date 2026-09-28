/**
 * P01 Login (PRD §5.1.1) — Issue #20.
 *
 *   Email + Password + Remember-me + Forgot/Register links.
 *   On submit:
 *     - 200 → setSession({ access_token, refresh_token, ...user }) + redirect to /
 *     - 4xx with a known code → inline message (e.g. invalid_credentials, account_locked)
 *     - 5xx → toast
 *     - the backend locks the account after 5 failed attempts; we surface
 *       auth.account_locked with a yellow warning card.
 */

import { useEffect, useState } from 'react';
import { Link, useLocation, useNavigate } from 'react-router-dom';

import { authApi, type LoginRequest } from '../api/auth';
import { ApiError } from '../api/client';
import { useSessionStore } from '../auth/store';
import {
  validateEmail,
  validatePassword,
} from '../auth/validation';
import { useToast } from '../components/Toast';
import styles from './Auth.module.css';

const REMEMBER_KEY = 'stock-pilot.rememberEmail';

function readRememberedEmail(): string {
  if (typeof window === 'undefined') return '';
  return window.localStorage.getItem(REMEMBER_KEY) ?? '';
}

function persistRememberedEmail(email: string) {
  if (typeof window === 'undefined') return;
  if (email) window.localStorage.setItem(REMEMBER_KEY, email);
  else window.localStorage.removeItem(REMEMBER_KEY);
}

export default function LoginPage() {
  const navigate = useNavigate();
  const location = useLocation();
  const setSession = useSessionStore((s) => s.setSession);
  const { error: showErrorToast } = useToast();

  const next = new URLSearchParams(location.search).get('next') ?? '/';

  const [email, setEmail] = useState<string>(() => readRememberedEmail());
  const [password, setPassword] = useState<string>('');
  const [rememberMe, setRememberMe] = useState<boolean>(() => !!readRememberedEmail());
  const [emailErr, setEmailErr] = useState<string>('');
  const [passwordErr, setPasswordErr] = useState<string>('');
  const [locked, setLocked] = useState<boolean>(false);
  const [submitting, setSubmitting] = useState<boolean>(false);

  // The login route sits behind <AnonymousOnly>; if the user is already
  // logged in we redirect them. This guard handles the case where the
  // store hydrates after the first render.
  useEffect(() => {
    const token = useSessionStore.getState().accessToken;
    if (token) navigate(decodeURIComponent(next), { replace: true });
  }, [navigate, next]);

  const onSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setLocked(false);

    const e1 = validateEmail(email);
    const e2 = validatePassword(password);
    setEmailErr(e1.ok ? '' : e1.message);
    setPasswordErr(e2.ok ? '' : e2.message);
    if (!e1.ok || !e2.ok) return;

    setSubmitting(true);
    try {
      const body: LoginRequest = {
        email: email.trim(),
        password,
        remember_me: rememberMe,
      };
      const r = await authApi.login(body);

      setSession({
        accessToken: r.access_token,
        refreshToken: r.refresh_token,
        userId: r.user.id,
        email: r.user.email,
        nickname: r.user.nickname,
      });
      if (rememberMe) persistRememberedEmail(email.trim());
      else persistRememberedEmail('');

      navigate(decodeURIComponent(next), { replace: true });
    } catch (err) {
      if (err instanceof ApiError) {
        if (err.code === 'auth.account_locked') {
          setLocked(true);
        } else if (err.code === 'auth.invalid_credentials' || err.code === 'auth.email_not_registered') {
          setPasswordErr('邮箱或密码错误');
        } else if (err.code === 'validation.invalid_email') {
          setEmailErr('邮箱格式不正确');
        } else if (err.code === 'validation.weak_password') {
          setPasswordErr(err.message);
        } else {
          showErrorToast(err.message || `登录失败 (${err.code})`);
        }
      } else {
        showErrorToast(String(err));
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <main className={styles.page}>
      <div className={styles.card}>
        <div className={styles.brand}>
          <div className={styles.brandLogo} aria-hidden="true">股</div>
          <div className={styles.brandText}>股小二</div>
        </div>

        <h1 className={styles.title}>登录</h1>
        <p className={styles.subtitle}>使用注册时的邮箱和密码登录。</p>

        {locked && (
          <div className={styles.lockout} role="alert" data-testid="lockout-banner">
            登录失败次数过多，账户已锁定 5 分钟，请稍后再试。
          </div>
        )}

        <form className={styles.form} onSubmit={onSubmit} noValidate>
          <div className={styles.field}>
            <label className={styles.label} htmlFor="email">邮箱</label>
            <input
              id="email"
              type="email"
              className={`${styles.input} ${emailErr ? styles.inputError : ''}`}
              value={email}
              autoComplete="username"
              onChange={(e) => setEmail(e.target.value)}
              data-testid="email-input"
            />
            <p className={styles.error}>{emailErr}</p>
          </div>

          <div className={styles.field}>
            <label className={styles.label} htmlFor="password">密码</label>
            <input
              id="password"
              type="password"
              className={`${styles.input} ${passwordErr ? styles.inputError : ''}`}
              value={password}
              autoComplete="current-password"
              onChange={(e) => setPassword(e.target.value)}
              data-testid="password-input"
            />
            <p className={styles.error}>{passwordErr}</p>
          </div>

          <div className={styles.row}>
            <label className={styles.rememberLabel}>
              <input
                type="checkbox"
                checked={rememberMe}
                onChange={(e) => setRememberMe(e.target.checked)}
                data-testid="remember-checkbox"
              />
              <span>记住邮箱</span>
            </label>
            <Link to="/forgot-password" className={styles.linkBtn}>
              忘记密码？
            </Link>
          </div>

          <button
            type="submit"
            className={styles.submitBtn}
            disabled={submitting}
            data-testid="submit-btn"
          >
            {submitting ? '登录中…' : '登录'}
          </button>
        </form>

        <p className={styles.footer}>
          没有账号？<Link to="/register">立即注册</Link>
        </p>
      </div>
    </main>
  );
}