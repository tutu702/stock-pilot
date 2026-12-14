/**
 * 看板的日期参数 —— URL 真的带上 date= 吗？
 *
 * ★ 组件测试里 marketApi 是被 mock 掉的 —— 它证明「页面把日期交给了
 *   api 层」, 但证明不了「api 层把日期拼进了 URL」。这里直接盯 fetch:
 *   请求的地址里没有 date=, 后端就只会回**实时**行情 —— 页面看着像
 *   「日期没生效」。
 */

import { beforeEach, describe, expect, it, vi } from 'vitest';

import { marketApi } from '../api/market';

function jsonResponse(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { 'Content-Type': 'application/json' },
  });
}

beforeEach(() => {
  vi.restoreAllMocks();
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => jsonResponse({ items: [], advance: 0, decline: 0 })),
  );
});

/** 抓出 mock 记录下来的请求地址。 */
function requestedUrl(): string {
  const calls = vi.mocked(fetch).mock.calls;
  const last = calls[calls.length - 1];
  return String(last[0]);
}

describe('看板接口的日期参数', () => {
  it('给了日期 ⇒ URL 里带 date=', async () => {
    await marketApi.stats('2026-12-09');
    expect(requestedUrl()).toContain('/market/stats?date=2026-12-09');
  });

  it('不给日期 ⇒ URL 里没有 date=', async () => {
    await marketApi.stats();
    expect(requestedUrl()).not.toContain('date=');
  });

  it('四个看板接口都带得上日期', async () => {
    await marketApi.indices('2026-12-09');
    expect(requestedUrl()).toContain('/market/indices?date=2026-12-09');

    await marketApi.rank('gainers', 10, '2026-12-09');
    expect(requestedUrl()).toContain('/market/rank/gainers?limit=10&date=2026-12-09');

    await marketApi.sectors('all', 10, '2026-12-09');
    expect(requestedUrl()).toContain('/market/sectors?kind=all&limit=10&date=2026-12-09');
  });

  it('补齐进度接口带上日期', async () => {
    // 前端轮询它问「那天好了没」—— 不带 date= 就问不到那一天。
    await marketApi.historySync('2026-12-10');
    expect(requestedUrl()).toContain('/market/history/sync?date=2026-12-10');
  });

  it('交易日历接口不带日期 —— 它就是日历本身', async () => {
    await marketApi.tradingDays(120);
    expect(requestedUrl()).toContain('/market/trading-days?limit=120');
  });
});
