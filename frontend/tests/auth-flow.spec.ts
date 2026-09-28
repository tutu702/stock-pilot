/**
 * E2E for Issue #20 + the "drop verification code from register" update:
 *   open /register → fill email + password → expect redirect to /.
 *
 * We stub the backend via Playwright's route() so the test runs without
 * a live DB / Redis. The full UI flow is exercised: client-side
 * validation, register submission, auto-login, redirect to /.
 */

import { test, expect, type Page } from '@playwright/test';

const TEST_EMAIL = 'e2e+register@example.com';
const TEST_PASSWORD = 'Passw0rd!';
const TEST_USER_ID = '11111111-1111-1111-1111-111111111111';

/** Standard envelope for a successful auth response. */
function authResponse() {
  return {
    user: {
      id: TEST_USER_ID,
      email: TEST_EMAIL,
      nickname: '股小二',
    },
    access_token: 'fake-access-token',
    refresh_token: 'fake-refresh-token',
    access_expires_in: 900,
    refresh_expires_in: 604800,
  };
}

async function stubRegister(page: Page, status = 200, body: unknown = authResponse()) {
  await page.route('**/api/v1/auth/register', async (route) => {
    await route.fulfill({
      status,
      contentType: 'application/json',
      body: JSON.stringify(body),
    });
  });
  // Authenticated probe — return success if the app happens to hit it.
  await page.route('**/api/v1/me', async (route) => {
    await route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ user_id: TEST_USER_ID, token_type: 'access' }),
    });
  });
}

test.describe('P02 Register flow', () => {
  test('validates required fields before submitting', async ({ page }) => {
    await stubRegister(page);
    await page.goto('/register');

    await page.getByTestId('submit-btn').click();

    await expect(page.getByText('请输入邮箱')).toBeVisible();
    await expect(page.getByText('请输入密码')).toBeVisible();
    await expect(page.getByText('请再次输入密码')).toBeVisible();
  });

  test('password mismatch surfaces inline error', async ({ page }) => {
    await stubRegister(page);
    await page.goto('/register');

    await page.getByTestId('email-input').fill(TEST_EMAIL);
    await page.getByTestId('password-input').fill(TEST_PASSWORD);
    await page.getByTestId('confirm-input').fill('Different!');
    await page.getByTestId('submit-btn').click();

    await expect(page.getByText('两次密码输入不一致')).toBeVisible();
  });

  test('full happy path → register, auto-login, land on home', async ({ page }) => {
    await stubRegister(page);
    await page.goto('/register');

    await page.getByTestId('email-input').fill(TEST_EMAIL);
    await page.getByTestId('password-input').fill(TEST_PASSWORD);
    await page.getByTestId('confirm-input').fill(TEST_PASSWORD);
    await page.getByTestId('submit-btn').click();

    // Auto-login: tokens arrive in the same payload as the user.
    await expect(page).toHaveURL('/');
    await expect(page.getByText(/欢迎.*股小二/)).toBeVisible();
  });

  test('duplicate email shows inline message and blocks submit', async ({ page }) => {
    await stubRegister(page, 409, {
      code: 'auth.email_registered',
      message: '邮箱已被注册',
    });
    await page.goto('/register');

    await page.getByTestId('email-input').fill('dup@example.com');
    await page.getByTestId('password-input').fill(TEST_PASSWORD);
    await page.getByTestId('confirm-input').fill(TEST_PASSWORD);
    await page.getByTestId('submit-btn').click();

    await expect(page.getByText('该邮箱已注册，请直接登录')).toBeVisible();
  });
});

test.describe('P01 Login flow', () => {
  test('shows account_locked banner on too many failures', async ({ page }) => {
    await page.route('**/api/v1/auth/login', async (route) => {
      await route.fulfill({
        status: 423,
        contentType: 'application/json',
        body: JSON.stringify({
          code: 'auth.account_locked',
          message: '登录失败次数过多，账户已锁定 5 分钟',
        }),
      });
    });

    await page.goto('/login');
    await page.getByTestId('email-input').fill(TEST_EMAIL);
    await page.getByTestId('password-input').fill('wrongpass1');
    await page.getByTestId('submit-btn').click();

    await expect(page.getByTestId('lockout-banner')).toBeVisible();
  });
});

test.describe('P03 Forgot Password flow', () => {
  test('unregistered email → inline error', async ({ page }) => {
    await page.route('**/api/v1/auth/verify-code', async (route) => {
      await route.fulfill({
        status: 400,
        contentType: 'application/json',
        body: JSON.stringify({
          code: 'auth.email_not_registered',
          message: '邮箱未注册',
        }),
      });
    });
    await page.goto('/forgot-password');

    await page.getByTestId('email-input').fill('ghost@example.com');
    await page.getByTestId('send-code-btn').click();

    await expect(page.getByText('该邮箱未注册')).toBeVisible();
  });
});