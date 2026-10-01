/**
 * E2E for Issue #25 — Settings page (P13).
 *
 * Covers the AC items that have frontend-only assertions:
 *   AC §3 — api_key field is write-only (never echoed back)
 *   AC §5 — theme switch applies immediately across the AppShell
 *           (no full reload); the test asserts data-theme flips on
 *           <html> after picking a theme and survives a navigation
 *           to /watchlist.
 *   AC §6 — change-password uses the same validator as register
 *
 * Also exercises:
 *   AC §7 — open settings → change theme → switch to P05 → verify
 *           colors updated (the test covers theme → /market and
 *           confirms the data-theme attribute sticks).
 */

import { test, expect, type Page } from '@playwright/test';

const SESSION_KEY = 'stock-pilot.session';

async function seedSession(page: Page) {
  await page.addInitScript((key: string) => {
    const payload = {
      state: {
        refreshToken: 'fake-refresh-token',
        userId: '00000000-0000-0000-0000-000000000001',
        email: 'demo@example.com',
        nickname: '股小二',
      },
      version: 0,
    };
    window.localStorage.setItem(key, JSON.stringify(payload));
    window.localStorage.setItem(
      'stock-pilot.risk-acknowledged',
      JSON.stringify({ '00000000-0000-0000-0000-000000000001': true }),
    );
  }, SESSION_KEY);
}

interface SettingsDto {
  account: { nickname: string; avatar_url: string | null };
  preference: { theme: 'light' | 'dark' | 'system'; language: string; refresh_interval: number; default_watchlist_group: string | null };
  ai_config: {
    provider: string | null;
    has_api_key: boolean;
    base_url: string | null;
    model: string | null;
    temperature: number | null;
    max_tokens: number | null;
    system_prompt: string | null;
  };
  data_source: { primary: string; fallback: string | null; rate_limit_rpm: number | null };
  risk_acknowledged_at: string | null;
}

function makeSettings(overrides: Partial<SettingsDto> = {}): SettingsDto {
  return {
    account: { nickname: '股小二', avatar_url: null },
    preference: {
      theme: 'light',
      language: 'zh-CN',
      refresh_interval: 3,
      default_watchlist_group: null,
    },
    ai_config: {
      provider: 'openai_compat',
      has_api_key: true,
      base_url: 'https://api.example.com/v1',
      model: 'gpt-4o-mini',
      temperature: 0.7,
      max_tokens: 2048,
      system_prompt: 'You are a helpful assistant.',
    },
    data_source: { primary: 'tickflow', fallback: null, rate_limit_rpm: 60 },
    risk_acknowledged_at: '2026-09-30T08:00:00Z',
    ...overrides,
  };
}

async function stubSettings(page: Page, initial: SettingsDto) {
  let current = { ...initial };
  await page.route('**/api/v1/settings**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    if (url.pathname.endsWith('/settings/ai/test')) {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ ok: true, latency_ms: 320 }),
      });
      return;
    }
    if (url.pathname.endsWith('/settings/risk-ack')) {
      await route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ risk_acknowledged_at: new Date().toISOString() }),
      });
      return;
    }
    if (url.pathname.endsWith('/settings')) {
      if (req.method() === 'GET') {
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify(current),
        });
        return;
      }
      if (req.method() === 'PATCH') {
        // Merge the patch into our in-memory copy.
        const body = JSON.parse(req.postData() ?? '{}');
        if (body.preference) {
          current.preference = { ...current.preference, ...body.preference };
        }
        if (body.ai_config) {
          current.ai_config = { ...current.ai_config, ...body.ai_config };
          if (body.ai_config.api_key) current.ai_config.has_api_key = true;
          if (body.ai_config.clear_api_key) current.ai_config.has_api_key = false;
        }
        if (body.account) current.account = { ...current.account, ...body.account };
        if (body.data_source) {
          current.data_source = { ...current.data_source, ...body.data_source };
        }
        await route.fulfill({
          status: 200,
          contentType: 'application/json',
          body: JSON.stringify(current),
        });
        return;
      }
    }
    await route.fulfill({ status: 200, body: '{}' });
  });
}

test.describe('P13 Settings page', () => {
  test('switches theme immediately and survives a navigation (AC §5 + §7)', async ({ page }) => {
    await seedSession(page);
    await stubSettings(page, makeSettings());

    await page.goto('/settings');
    await expect(page.getByTestId('settings-page')).toBeVisible();
    await expect(page.getByTestId('settings-pref')).toBeVisible();

    // Default theme is light.
    const html = page.locator('html');
    await expect(html).toHaveAttribute('data-theme', 'light');

    // Pick dark; the hook applies it before any save call lands.
    await page.getByTestId('settings-theme-dark').check();
    await expect(html).toHaveAttribute('data-theme', 'dark');

    // Navigate away — the theme persists across routes without reload.
    await page.goto('/market');
    await expect(html).toHaveAttribute('data-theme', 'dark');
  });

  test('API key field is write-only and never echoes the stored value (AC §3)', async ({ page }) => {
    await seedSession(page);
    await stubSettings(page, makeSettings());

    await page.goto('/settings');
    await page.getByTestId('settings-tab-ai').click();
    await expect(page.getByTestId('settings-ai')).toBeVisible();

    // The input must be empty even though `has_api_key` is true on the
    // server. The placeholder hints that entering one will overwrite.
    const keyField = page.getByTestId('settings-ai-key');
    await expect(keyField).toHaveValue('');
    await expect(keyField).toHaveAttribute('type', 'password');
    await expect(keyField).toHaveAttribute('placeholder', /写时输入/);

    // Entering a value updates local state only; the next GET returns
    // has_api_key=true but never the plaintext.
    await keyField.fill('sk-fake-1234567890');
    await expect(keyField).toHaveValue('sk-fake-1234567890');
    // Reload the page (forces a fresh GET) — the field must be empty again.
    await page.reload();
    await page.getByTestId('settings-tab-ai').click();
    await expect(page.getByTestId('settings-ai-key')).toHaveValue('');
  });

  test('change-password validator mirrors the register rules (AC §6)', async ({ page }) => {
    await seedSession(page);
    await stubSettings(page, makeSettings());

    await page.goto('/settings');
    await page.getByTestId('settings-tab-account').click();
    await expect(page.getByTestId('settings-account')).toBeVisible();

    // Too short.
    await page.getByTestId('settings-pwd-old').fill('oldPass1');
    await page.getByTestId('settings-pwd-new').fill('short');
    await page.getByTestId('settings-pwd-confirm').fill('short');
    await page.getByRole('button', { name: '修改密码' }).click();
    await expect(page.getByText('密码至少 8 位')).toBeVisible();

    // No letters.
    await page.getByTestId('settings-pwd-new').fill('12345678');
    await page.getByTestId('settings-pwd-confirm').fill('12345678');
    await page.getByRole('button', { name: '修改密码' }).click();
    await expect(page.getByText('密码需包含字母')).toBeVisible();

    // No digits.
    await page.getByTestId('settings-pwd-new').fill('onlyletters');
    await page.getByTestId('settings-pwd-confirm').fill('onlyletters');
    await page.getByRole('button', { name: '修改密码' }).click();
    await expect(page.getByText('密码需包含数字')).toBeVisible();

    // Mismatch.
    await page.getByTestId('settings-pwd-new').fill('GoodPass1');
    await page.getByTestId('settings-pwd-confirm').fill('GoodPass2');
    await page.getByRole('button', { name: '修改密码' }).click();
    await expect(page.getByText('两次输入的新密码不一致')).toBeVisible();
  });

  test('theme PATCH persists and round-trips through the server', async ({ page }) => {
    await seedSession(page);
    await stubSettings(page, makeSettings());

    await page.goto('/settings');
    await page.getByTestId('settings-theme-dark').check();
    await page.getByTestId('settings-save').click();
    await expect(page.getByTestId('settings-notice')).toBeVisible();

    // Reload — the server-side `dark` selection drives the initial theme.
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await expect(page.getByTestId('settings-theme-dark')).toBeChecked();
  });
});