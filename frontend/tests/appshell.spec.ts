/**
 * Visual regression for the AppShell (Issue #19 AC).
 *
 * We don't have Storybook; Playwright snapshots are the equivalent. Two
 * passes:
 *   1. AppShell expanded  → /, default state
 *   2. AppShell collapsed  → /, after clicking the collapse button
 *
 * Both seed an access token into localStorage so the protected layout
 * is what gets captured (unauthenticated users get redirected to /login).
 */

import { test, expect } from '@playwright/test';

const SESSION_KEY = 'stock-pilot.session';

async function seedSession(page: import('@playwright/test').Page) {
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
  }, SESSION_KEY);
}

test.describe('AppShell layout', () => {
  test('expanded — sidebar 220px with brand + nav + collapse button', async ({ page }) => {
    await seedSession(page);
    await page.goto('/');
    await expect(page.getByTestId('app-shell')).toBeVisible();
    await expect(page.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'false');

    await page.screenshot({
      path: 'tests/__snapshots__/appshell-expanded.png',
      fullPage: true,
    });
  });

  test('collapsed — sidebar 60px, labels hidden, nav still navigable', async ({ page }) => {
    await seedSession(page);
    await page.goto('/');
    await page.getByRole('button', { name: '收起侧栏' }).click();

    await expect(page.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'true');
    await page.screenshot({
      path: 'tests/__snapshots__/appshell-collapsed.png',
      fullPage: true,
    });
  });

  test('collapse persists across reloads (localStorage)', async ({ page }) => {
    await seedSession(page);
    await page.goto('/');
    await page.getByRole('button', { name: '收起侧栏' }).click();
    await expect(page.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'true');

    await page.reload();
    await expect(page.getByTestId('app-shell')).toHaveAttribute('data-collapsed', 'true');
  });
});