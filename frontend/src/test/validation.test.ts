/**
 * Validation rule tests — Issue #20 AC: "All three forms validate per
 * PRD §5.1.1". Mirrors backend's regex + strength rules; if the backend
 * ever relaxes these, we surface it here first.
 */

import { describe, it, expect } from 'vitest';
import {
  validateEmail,
  validatePassword,
  validatePasswordConfirm,
  validateVerificationCode,
} from '../auth/validation';

describe('validateEmail', () => {
  it('accepts a canonical address', () => {
    expect(validateEmail('user@example.com').ok).toBe(true);
  });
  it('accepts + tags and subdomains', () => {
    expect(validateEmail('first.last+tag@sub.domain.io').ok).toBe(true);
  });
  it('rejects empty', () => {
    const r = validateEmail('');
    expect(r.ok).toBe(false);
  });
  it('rejects bare host', () => {
    expect(validateEmail('a@b').ok).toBe(false);
  });
  it('rejects no @', () => {
    expect(validateEmail('nope').ok).toBe(false);
  });
  it('rejects leading @', () => {
    expect(validateEmail('@b.c').ok).toBe(false);
  });
});

describe('validatePassword', () => {
  it('accepts ≥8 chars with letter + digit', () => {
    expect(validatePassword('Passw0rd').ok).toBe(true);
    expect(validatePassword('Aa1!aaaa').ok).toBe(true);
  });
  it('rejects empty', () => {
    expect(validatePassword('').ok).toBe(false);
  });
  it('rejects 7-char password', () => {
    expect(validatePassword('short1A').ok).toBe(false);
  });
  it('rejects all-letters', () => {
    expect(validatePassword('onlyletters').ok).toBe(false);
  });
  it('rejects all-digits', () => {
    expect(validatePassword('12345678').ok).toBe(false);
  });
});

describe('validatePasswordConfirm', () => {
  it('accepts matching values', () => {
    expect(validatePasswordConfirm('Passw0rd', 'Passw0rd').ok).toBe(true);
  });
  it('rejects mismatch', () => {
    expect(validatePasswordConfirm('Passw0rd', 'different').ok).toBe(false);
  });
  it('rejects empty confirm', () => {
    expect(validatePasswordConfirm('Passw0rd', '').ok).toBe(false);
  });
});

describe('validateVerificationCode', () => {
  it('accepts 6-digit code', () => {
    expect(validateVerificationCode('012345').ok).toBe(true);
    expect(validateVerificationCode('999999').ok).toBe(true);
  });
  it('rejects 5 digits', () => {
    expect(validateVerificationCode('12345').ok).toBe(false);
  });
  it('rejects 7 digits', () => {
    expect(validateVerificationCode('1234567').ok).toBe(false);
  });
  it('rejects letters', () => {
    expect(validateVerificationCode('abcdef').ok).toBe(false);
  });
  it('rejects empty', () => {
    expect(validateVerificationCode('').ok).toBe(false);
  });
});