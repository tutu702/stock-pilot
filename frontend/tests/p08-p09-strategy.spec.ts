/**
 * Visual regression for the strategy pool (P08) and detail (P09) —
 * Issue #23 (SPEC §4.7).
 *
 * Captures two baselines today, before the backend (Issue #14) lands:
 *   1. p08-pool-empty.png  — pool with the backend-missing notice
 *   2. p09-detail-notice.png — detail page with the backend-missing notice
 *
 * The active-stream + edit baselines will be added once Issue #14 ships.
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

async function mockStrategiesApi(
  page: import('@playwright/test').Page,
  status: number,
  body: unknown = { items: [], page: 1, page_size: 20, total: 0 },
) {
  await page.route('**/api/v1/strategies**', (route) => {
    route.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  });
}

test.describe('P08 strategy pool', () => {
  test('renders empty pool with backend-missing notice', async ({ page }) => {
    await seedSession(page);
    await mockStrategiesApi(page, 404);

    await page.goto('/strategies');
    await expect(page.getByTestId('strategies-page')).toBeVisible();
    await expect(page.getByText('策略池')).toBeVisible();
    await expect(page.getByRole('status')).toBeVisible();
    await expect(page.getByText('策略服务暂不可用')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p08-pool-notice.png',
      fullPage: true,
    });
  });

  test('renders toolbar + grid skeleton when pool loads', async ({ page }) => {
    await seedSession(page);
    await mockStrategiesApi(page, 200, {
      items: [],
      page: 1,
      page_size: 20,
      total: 0,
    });

    await page.goto('/strategies');
    await expect(page.getByTestId('strategies-grid')).toBeVisible();
    await expect(page.getByTestId('new-strategy-btn')).toBeVisible();
    await expect(page.getByTestId('owner-filter')).toBeVisible();
    await expect(page.getByTestId('type-filter')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p08-pool-empty.png',
      fullPage: true,
    });
  });

  /**
   * ★ 弹窗里的列表**不许溢出弹窗**（用户报的真缺陷）。
   *
   *   根因是 CSS 的自动最小尺寸：grid track 是 `auto`（= 内容高度），
   *   子项又没写 `min-height: 0` ⇒ 列表把面板顶出 `max-height`。
   *   这条断言盯的是**几何**：列表底边必须在面板底边之内。
   */
  test('the pool list stays inside the dialog', async ({ page }) => {
    await seedSession(page);
    const items = Array.from({ length: 12 }, (_, index) => ({
      id: `s${index}`,
      name: `策略 ${index}`,
      description: '一个用于撑满列表的演示策略',
      category: 'custom',
      category_label: '自定义',
      tags: ['演示'],
      author: 'tester',
      source: 'custom',
      is_public: false,
      can_edit: true,
      star_count: 0,
      starred: false,
      last_run_at: null,
      updated_at: '2026-01-01T00:00:00Z',
      asset_types: ['stock'],
      timeframes: ['1d'],
      research_only: false,
      params: [],
      scoring: {},
      scoring_directions: {},
    }));
    await mockStrategiesApi(page, 200, {
      items,
      page: 1,
      page_size: 20,
      total: items.length,
    });

    await page.goto('/strategies');
    await page.getByTestId('strategies-pool').click();
    const list = page.getByTestId('pool-list');
    await expect(list).toBeVisible();

    const panel = page.locator('[role="dialog"] > div').first();
    const listBox = await list.boundingBox();
    const panelBox = await panel.boundingBox();
    expect(listBox).not.toBeNull();
    expect(panelBox).not.toBeNull();
    // 列表底边不许越过面板底边（超出 = 溢出弹窗）。
    expect(listBox!.y + listBox!.height).toBeLessThanOrEqual(panelBox!.y + panelBox!.height + 1);
  });
});

test.describe('P09 strategy detail', () => {
  test('renders the notice when the backend is missing', async ({ page }) => {
    await seedSession(page);
    await mockStrategiesApi(page, 404);

    await page.goto('/strategies/00000000-0000-0000-0000-000000000042');
    await expect(page.getByTestId('strategy-detail-page')).toBeVisible();
    await expect(page.getByText('策略详情')).toBeVisible();
    await expect(page.getByText('策略服务暂不可用')).toBeVisible();

    await page.screenshot({
      path: 'tests/__snapshots__/p09-detail-notice.png',
      fullPage: true,
    });
  });
});
