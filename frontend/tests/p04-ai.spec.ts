/**
 * Visual regression for the AI conversation page (P04) — Issue #22 (SPEC §4.9).
 *
 * Two baselines are captured today, before the backend (Issue #12) lands:
 *   1. p04-empty.png    — drawer + scene tabs, no conversation selected
 *   2. p04-notice.png   — same layout with the "AI 服务暂不可用" notice
 *                         when the backend returns 404 on /ai/conversations
 *
 * The full streaming baseline will be added once Issue #12 ships and the
 * SSE pipeline is wired end-to-end.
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

async function mockConversationsApi(
  page: import('@playwright/test').Page,
  status: number,
  body: unknown = { items: [] },
) {
  await page.route('**/api/v1/ai/conversations**', (route) => {
    route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  });
}

test.describe('P04 AI conversation page', () => {
  test('empty state — drawer + scene tabs render with no conversation', async ({ page }) => {
    await seedSession(page);
    await mockConversationsApi(page, 200, { items: [] });

    await page.goto('/');
    await expect(page.getByTestId('ai-page')).toBeVisible();
    await expect(page.getByTestId('scene-tab-market')).toBeVisible();
    await expect(page.getByTestId('new-session-btn')).toBeVisible();
    await expect(page.getByTestId('chat-input')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p04-empty.png',
      fullPage: true,
    });
  });

  test('notice state — renders the backend-missing banner when /ai/conversations 404s', async ({ page }) => {
    await seedSession(page);
    await mockConversationsApi(page, 404);

    await page.goto('/');
    // The notice is rendered with role=status — wait for it.
    await expect(page.getByRole('status')).toBeVisible();
    await expect(page.getByText('AI 服务暂不可用')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p04-notice.png',
      fullPage: true,
    });
  });

  test('scene tab switching highlights the active scene (AC §4)', async ({ page }) => {
    await seedSession(page);
    await mockConversationsApi(page, 200, { items: [] });

    await page.goto('/');
    await expect(page.getByTestId('scene-tab-stock')).toBeVisible();

    await page.getByTestId('scene-tab-stock').click();
    await expect(page.getByTestId('scene-tab-stock')).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByTestId('scene-tab-market')).toHaveAttribute('aria-pressed', 'false');

    await page.screenshot({
      path: 'tests/__snapshots__/p04-scene-stock.png',
      fullPage: true,
    });
  });
});