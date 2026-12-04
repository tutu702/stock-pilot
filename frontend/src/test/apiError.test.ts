/**
 * 错误信封解析单测。
 *
 * 关键一条: **非 JSON 的响应体要透出来**。
 * 本项目的后端永远回 JSON 信封; 拿到 `text/plain` 就说明请求根本没到
 * 业务层 —— 反向代理(Vite / nginx)自己回了 500。那段正文写着「代理到
 * 哪个地址失败了」, 是排查「后端挂了」的第一手线索, 丢了就只剩一句
 * 没头没尾的「HTTP 500」。
 */

import { describe, expect, it } from 'vitest';

import { parseApiError } from '../api/error';

describe('parseApiError', () => {
  it('代理层的 text/plain 正文要透出来', () => {
    const err = parseApiError(
      500,
      null,
      'Error occured while trying to proxy /api/v1/stocks/000518 to http://192.168.0.11:3702: socket hang up',
    );
    expect(err.status).toBe(500);
    expect(err.code).toBe('internal');
    expect(err.message).toContain('socket hang up');
    expect(err.message).toContain('000518');
  });

  it('后端的 JSON 信封照旧优先', () => {
    const err = parseApiError(502, {
      code: 'upstream.data_source',
      message: '数据源上游失败：扶摇接口错误 code=1002',
    });
    expect(err.code).toBe('upstream.data_source');
    expect(err.message).toBe('数据源上游失败：扶摇接口错误 code=1002');
  });

  it('既没有信封也没有正文时给一个最朴素的描述', () => {
    const err = parseApiError(500, null);
    expect(err.message).toBe('HTTP 500');
  });
});
