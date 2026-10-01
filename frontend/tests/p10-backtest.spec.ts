/**
 * Visual regression for the backtest page (P10) — Issue #24 (SPEC §4.8).
 *
 * Captures two baselines today, before the backend (Issue #16) lands:
 *   1. p10-backtest-empty.png    — fresh page with the empty right pane
 *   2. p10-backtest-notice.png   — same with the backend-missing notice
 *
 * The full "report rendered" baseline will be added once Issue #16 ships
 * and we have a way to inject canned reports in tests.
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

async function mockBacktestApis(
  page: import('@playwright/test').Page,
  status: number,
) {
  await page.route('**/api/v1/strategies**', (route) => {
    route.fulfill({
      status,
      contentType: 'application/json',
      body: JSON.stringify({ items: [], page: 1, page_size: 20, total: 0 }),
    });
  });
  await page.route('**/api/v1/backtest**', (route) => {
    route.fulfill({
      status,
      contentType: 'application/json',
      body: JSON.stringify({ items: [] }),
    });
  });
}

test.describe('P10 backtest page', () => {
  test('renders empty right pane + config form', async ({ page }) => {
    await seedSession(page);
    await mockBacktestApis(page, 200);

    await page.goto('/backtest');
    await expect(page.getByTestId('backtest-page')).toBeVisible();
    await expect(page.getByTestId('backtest-config')).toBeVisible();
    await expect(page.getByTestId('backtest-report')).toBeVisible();
    await expect(page.getByTestId('run-btn')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p10-backtest-empty.png',
      fullPage: true,
    });
  });

  test('renders backend-missing notice when APIs 404', async ({ page }) => {
    await seedSession(page);
    await mockBacktestApis(page, 404);

    await page.goto('/backtest');
    await expect(page.getByTestId('backtest-notice')).toBeVisible();
    await expect(page.getByText('回测服务暂不可用')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p10-backtest-notice.png',
      fullPage: true,
    });
  });
});