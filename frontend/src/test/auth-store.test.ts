/**
 * Auth store + guard smoke tests. Issue #19 wires the store; #20 fills it
 * in. We still want to lock down:
 *   - default state is unauthenticated
 *   - setSession populates everything
 *   - clearSession wipes it back
 *   - the storage layer never persists the access token (XSS hygiene)
 */

import { describe, it, expect, beforeEach } from 'vitest';
import {
  __resetSessionForTests,
  useSessionStore,
} from '../auth/store';

describe('session store', () => {
  beforeEach(() => {
    __resetSessionForTests();
    window.localStorage.clear();
  });

  it('starts unauthenticated', () => {
    const s = useSessionStore.getState();
    expect(s.accessToken).toBeNull();
    expect(s.userId).toBeNull();
    expect(s.email).toBeNull();
    expect(s.nickname).toBeNull();
  });

  it('setSession populates every field', () => {
    useSessionStore.getState().setSession({
      accessToken: 'tok',
      refreshToken: 'rt',
      userId: 'u-1',
      email: 'a@b.com',
      nickname: '股友',
    });
    const s = useSessionStore.getState();
    expect(s.accessToken).toBe('tok');
    expect(s.refreshToken).toBe('rt');
    expect(s.userId).toBe('u-1');
    expect(s.email).toBe('a@b.com');
    expect(s.nickname).toBe('股友');
  });

  it('clearSession wipes everything', () => {
    useSessionStore.getState().setSession({
      accessToken: 'tok',
      refreshToken: 'rt',
      userId: 'u-1',
      email: 'a@b.com',
      nickname: '股友',
    });
    useSessionStore.getState().clearSession();
    const s = useSessionStore.getState();
    expect(s.accessToken).toBeNull();
    expect(s.userId).toBeNull();
  });

  it('does NOT persist accessToken to localStorage', () => {
    useSessionStore.getState().setSession({
      accessToken: 'short-lived-access-token',
      refreshToken: 'rt',
      userId: 'u-1',
      email: 'a@b.com',
      nickname: '股友',
    });
    // The persist middleware flushes synchronously, so reading localStorage
    // here is fine in jsdom. We must NOT see the access token anywhere.
    const raw = window.localStorage.getItem('stock-pilot.session');
    expect(raw).toBeTruthy();
    expect(raw).not.toContain('short-lived-access-token');
    expect(raw).toContain('rt');
  });
});