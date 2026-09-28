/**
 * P03 Forgot Password (PRD §5.1.3) — Issue #20.
 *
 *   Email → Send code → Enter code → New password → Submit.
 *   On success → toast + redirect to /login.
 *
 * Backend contract (Issue #4):
 *   - verify-code purpose=reset requires the email to exist (else
 *     auth.email_not_registered)
 *   - forgot-password consumes the reset code + rewrites the bcrypt hash
 */

import { useEffect, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';

import { authApi, type ForgotPasswordRequest } from '../api/auth';
import { ApiError } from '../api/client';
import { useSessionStore } from '../auth/store';
import { useCountdown } from '../auth/useCountdown';
import {
  validateEmail,
  validatePassword,
  validateVerificationCode,
} from '../auth/validation';
import { useToast } from '../components/Toast';
import styles from './Auth.module.css';

const CODE_SCOPE = 'forgot';
const CODE_TTL_SECONDS = 300;

export default function ForgotPasswordPage() {
  const navigate = useNavigate();
  const { error: showErrorToast, success: showSuccess } = useToast();

  const [email, setEmail] = useState('');
  const [code, setCode] = useState('');
  const [newPassword, setNewPassword] = useState('');
  const [emailErr, setEmailErr] = useState('');
  const [codeErr, setCodeErr] = useState('');
  const [passwordErr, setPasswordErr] = useState('');
  const [submitting, setSubmitting] = useState(false);
  const [sendingCode, setSendingCode] = useState(false);
  const [codeSent, setCodeSent] = useState(false);

  const { remaining, start: startCooldown, isCooling } = useCountdown({
    seconds: 60,
    scope: CODE_SCOPE,
  });

  useEffect(() => {
    const token = useSessionStore.getState().accessToken;
    if (token) navigate('/', { replace: true });
  }, [navigate]);

  const onSendCode = async () => {
    setCodeErr('');
    const e = validateEmail(email);
    setEmailErr(e.ok ? '' : e.message);
    if (!e.ok) return;

    setSendingCode(true);
    try {
      await authApi.verifyCode({ email: email.trim(), purpose: 'reset' });
      setCodeSent(true);
      startCooldown();
      showSuccess(`验证码已发送，${CODE_TTL_SECONDS} 秒内有效。`, '请查收邮箱');
    } catch (err) {
      if (err instanceof ApiError) {
        if (err.code === 'auth.email_not_registered') {
          setEmailErr('该邮箱未注册');
        } else if (err.code === 'rate_limit.exceeded') {
          startCooldown();
          showErrorToast('请求过于频繁，请稍后再试');
        } else if (err.code === 'validation.invalid_email') {
          setEmailErr('邮箱格式不正确');
        } else {
          showErrorToast(err.message || `发送失败 (${err.code})`);
        }
      } else {
        showErrorToast(String(err));
      }
    } finally {
      setSendingCode(false);
    }
  };

  const onSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const checks = [
      validateEmail(email),
      validatePassword(newPassword),
      validateVerificationCode(code),
    ];
    const [e1, e2, e3] = checks;
    setEmailErr(e1.ok ? '' : e1.message);
    setPasswordErr(e2.ok ? '' : e2.message);
    setCodeErr(e3.ok ? '' : e3.message);
    if (checks.some((c) => !c.ok)) return;

    setSubmitting(true);
    try {
      const body: ForgotPasswordRequest = {
        email: email.trim(),
        verification_code: code.trim(),
        new_password: newPassword,
      };
      await authApi.forgotPassword(body);
      showSuccess('密码已重置，请使用新密码登录。', '完成');
      navigate('/login', { replace: true });
    } catch (err) {
      if (err instanceof ApiError) {
        if (err.code === 'auth.code_mismatch') {
          setCodeErr('验证码错误');
        } else if (err.code === 'auth.code_expired') {
          setCodeErr('验证码已过期，请重新获取');
        } else if (err.code === 'auth.email_not_registered') {
          setEmailErr('该邮箱未注册');
        } else if (err.code === 'validation.weak_password') {
          setPasswordErr(err.message);
        } else {
          showErrorToast(err.message || `重置失败 (${err.code})`);
        }
      } else {
        showErrorToast(String(err));
      }
    } finally {
      setSubmitting(false);
    }
  };

  const sendBtnLabel = isCooling ? `${remaining} 秒后重发` : sendingCode ? '发送中…' : '发送验证码';

  return (
    <main className={styles.page}>
      <div className={styles.card}>
        <div className={styles.brand}>
          <div className={styles.brandLogo} aria-hidden="true">股</div>
          <div className={styles.brandText}>股小二</div>
        </div>

        <h1 className={styles.title}>找回密码</h1>
        <p className={styles.subtitle}>
          {codeSent
            ? '验证码已发送。请输入收到的 6 位数字，并设置新密码。'
            : '输入注册邮箱，发送验证码后即可重置密码。'}
        </p>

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
            <label className={styles.label} htmlFor="code">验证码</label>
            <div className={styles.codeRow}>
              <input
                id="code"
                inputMode="numeric"
                maxLength={6}
                className={`${styles.input} ${codeErr ? styles.inputError : ''}`}
                value={code}
                onChange={(e) => setCode(e.target.value.replace(/\D/g, ''))}
                data-testid="code-input"
              />
              <button
                type="button"
                className={styles.sendCodeBtn}
                onClick={onSendCode}
                disabled={sendingCode || isCooling}
                data-testid="send-code-btn"
              >
                {sendBtnLabel}
              </button>
            </div>
            <p className={styles.error}>{codeErr}</p>
          </div>

          <div className={styles.field}>
            <label className={styles.label} htmlFor="new-password">新密码</label>
            <input
              id="new-password"
              type="password"
              className={`${styles.input} ${passwordErr ? styles.inputError : ''}`}
              value={newPassword}
              autoComplete="new-password"
              onChange={(e) => setNewPassword(e.target.value)}
              data-testid="password-input"
            />
            <p className={styles.error}>{passwordErr}</p>
          </div>

          <button
            type="submit"
            className={styles.submitBtn}
            disabled={submitting}
            data-testid="submit-btn"
          >
            {submitting ? '重置中…' : '重置密码'}
          </button>
        </form>

        <p className={styles.footer}>
          想起来了？<Link to="/login">直接登录</Link>
        </p>
      </div>
    </main>
  );
}