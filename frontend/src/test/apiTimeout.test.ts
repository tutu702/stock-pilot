/**
 * 请求截止时间（客户端侧）。
 *
 * ★ 「请求永不结束」是最坏的失败形态 —— 按钮一直停在「生成中…」，用户
 *   既看不到错误、也点不动。长任务必须**自己带截止时间**：到点就中止，
 *   并且给出一句能看懂的话。
 */

import { afterEach, describe, expect, it, vi } from 'vitest';

import { api } from '../api/client';

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('api 超时', () => {
  it('中止一个永不返回的请求，并说清是超时', async () => {
    // 一个永远不 resolve 的 fetch —— 后端挂住时的真实形态。
    // ★ 真 fetch 会在 signal abort 时 reject —— 这里照做，否则测的是
    //   一个「连中止都不理」的假 fetch。
    vi.stubGlobal(
      'fetch',
      vi.fn(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            init?.signal?.addEventListener('abort', () =>
              reject(init.signal?.reason ?? new DOMException('aborted', 'AbortError')),
            );
          }),
      ),
    );

    await expect(api.post('/never', {}, { timeoutMs: 50 })).rejects.toThrow(/超时/);
  });

  it('正常的快请求不受影响', async () => {
    vi.stubGlobal(
      'fetch',
      vi.fn(
        async () =>
          new Response(JSON.stringify({ ok: true }), {
            status: 200,
            headers: { 'Content-Type': 'application/json' },
          }),
      ),
    );

    await expect(api.get('/ok')).resolves.toEqual({ ok: true });
  });
});
