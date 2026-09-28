/**
 * Frontend validation rules — mirrors the SPEC §4.3 + PRD §5.1.1 contract
 * that the backend enforces (regex_lite_email + password strength).
 *
 * Functions are pure and return a tagged result so callers can decide
 * whether to show inline errors or surface a toast. The same functions
 * are unit-tested in `src/test/validation.test.ts`.
 */

/** SPEC §4.3: ^[\w.+-]+@[\w-]+\.[\w.-]+$ */
const EMAIL_RE = /^[\w.+-]+@[\w-]+\.[\w.-]+$/;

/** PRD §5.1.1: ≥ 8 chars, must contain at least one letter and one digit. */
const PASSWORD_RE = /^(?=.*[A-Za-z])(?=.*\d).{8,}$/;

/** 6-digit verification code, exactly. */
const CODE_RE = /^\d{6}$/;

export type ValidationResult =
  | { ok: true }
  | { ok: false; message: string };

const ok: ValidationResult = { ok: true };

export function validateEmail(email: string): ValidationResult {
  const v = email.trim();
  if (!v) return { ok: false, message: '请输入邮箱' };
  if (!EMAIL_RE.test(v)) return { ok: false, message: '邮箱格式不正确' };
  return ok;
}

export function validatePassword(password: string): ValidationResult {
  if (!password) return { ok: false, message: '请输入密码' };
  if (password.length < 8) {
    return { ok: false, message: '密码至少 8 位' };
  }
  if (!PASSWORD_RE.test(password)) {
    return { ok: false, message: '密码需包含字母和数字' };
  }
  return ok;
}

export function validatePasswordConfirm(
  password: string,
  confirm: string,
): ValidationResult {
  if (!confirm) return { ok: false, message: '请再次输入密码' };
  if (password !== confirm) {
    return { ok: false, message: '两次密码输入不一致' };
  }
  return ok;
}

export function validateVerificationCode(code: string): ValidationResult {
  if (!code) return { ok: false, message: '请输入 6 位验证码' };
  if (!CODE_RE.test(code.trim())) {
    return { ok: false, message: '验证码必须为 6 位数字' };
  }
  return ok;
}