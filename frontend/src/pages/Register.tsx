/**
 * P02 Register (PRD §5.1.2) — Issue #20, updated to drop verification
 * code step.
 *
 *   Email + Password + Confirm.
 *   On success:
 *     - tokens are returned directly; we set the session and navigate
 *       to / (auto-login, no detour through /login).
 *     - 409 `auth.email_registered` → inline on email field.
 */

import { useEffect, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';

import { authApi, type RegisterRequest } from '../api/auth';
import { ApiError } from '../api/client';
import { useSessionStore } from '../auth/store';
import {
  validateEmail,
  validatePassword,
  validatePasswordConfirm,
} from '../auth/validation';
import { useToast } from '../components/Toast';
import styles from './Auth.module.css';

export default function RegisterPage() {
  const navigate = useNavigate();
  const setSession = useSessionStore((s) => s.setSession);
  const { error: showErrorToast, success: showSuccess } = useToast();

  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [emailErr, setEmailErr] = useState('');
  const [passwordErr, setPasswordErr] = useState('');
  const [confirmErr, setConfirmErr] = useState('');
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    const token = useSessionStore.getState().accessToken;
    if (token) navigate('/', { replace: true });
  }, [navigate]);

  const onSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const checks = [
      validateEmail(email),
      validatePassword(password),
      validatePasswordConfirm(password, confirm),
    ];
    const [e1, e2, e3] = checks;
    setEmailErr(e1.ok ? '' : e1.message);
    setPasswordErr(e2.ok ? '' : e2.message);
    setConfirmErr(e3.ok ? '' : e3.message);
    if (checks.some((c) => !c.ok)) return;

    setSubmitting(true);
    try {
      const body: RegisterRequest = {
        email: email.trim(),
        password,
      };
      const r = await authApi.register(body);

      // Auto-login: tokens arrive in the same payload as the user.
      setSession({
        accessToken: r.access_token,
        refreshToken: r.refresh_token,
        userId: r.user.id,
        email: r.user.email,
        nickname: r.user.nickname,
      });
      showSuccess('注册成功，欢迎加入！', '完成');
      navigate('/', { replace: true });
    } catch (err) {
      if (err instanceof ApiError) {
        if (err.code === 'auth.email_registered') {
          setEmailErr('该邮箱已注册，请直接登录');
        } else if (err.code === 'validation.weak_password') {
          setPasswordErr(err.message);
        } else if (err.code === 'validation.invalid_email') {
          setEmailErr('邮箱格式不正确');
        } else if (err.code === 'rate_limit.exceeded') {
          showErrorToast('请求过于频繁，请稍后再试');
        } else {
          showErrorToast(err.message || `注册失败 (${err.code})`);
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

        <h1 className={styles.title}>注册</h1>
        <p className={styles.subtitle}>填写邮箱并设置密码即可完成注册。</p>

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
              autoComplete="new-password"
              onChange={(e) => setPassword(e.target.value)}
              data-testid="password-input"
            />
            <p className={styles.error}>{passwordErr}</p>
          </div>

          <div className={styles.field}>
            <label className={styles.label} htmlFor="confirm">确认密码</label>
            <input
              id="confirm"
              type="password"
              className={`${styles.input} ${confirmErr ? styles.inputError : ''}`}
              value={confirm}
              autoComplete="new-password"
              onChange={(e) => setConfirm(e.target.value)}
              data-testid="confirm-input"
            />
            <p className={styles.error}>{confirmErr}</p>
          </div>

          <button
            type="submit"
            className={styles.submitBtn}
            disabled={submitting}
            data-testid="submit-btn"
          >
            {submitting ? '注册中…' : '注册并登录'}
          </button>
        </form>

        <p className={styles.footer}>
          已有账号？<Link to="/login">直接登录</Link>
        </p>
      </div>
    </main>
  );
}