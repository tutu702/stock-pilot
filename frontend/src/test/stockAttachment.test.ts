/**
 * 「问 AI」的跨页附件 —— 符号归一 + 附件解析。
 */

import { describe, expect, it } from 'vitest';

import { toBareCode } from '../lib/board';
import { parseStockAttachment, stockAttachmentParam } from '../lib/stockAttachment';

describe('toBareCode', () => {
  it('三种写法都归到裸码', () => {
    expect(toBareCode('300433')).toBe('300433');
    expect(toBareCode('SZ300433')).toBe('300433');
    expect(toBareCode('300433.SZ')).toBe('300433');
    expect(toBareCode('sh600519')).toBe('600519');
  });

  it('认不出来的原样返回 —— 不猜', () => {
    expect(toBareCode('abc')).toBe('ABC');
    expect(toBareCode('')).toBe('');
  });
});

describe('个股附件', () => {
  it('解析得出代码与名称', () => {
    const raw = JSON.stringify({ type: 'stock', code: '300851', name: '琏升科技' });
    expect(parseStockAttachment(raw)).toEqual({
      type: 'stock',
      code: '300851',
      name: '琏升科技',
    });
  });

  it('坏数据一律当「没有附件」', () => {
    expect(parseStockAttachment(null)).toBeNull();
    expect(parseStockAttachment('')).toBeNull();
    expect(parseStockAttachment('not-json')).toBeNull();
    expect(parseStockAttachment(JSON.stringify({ type: 'chat' }))).toBeNull();
    expect(parseStockAttachment(JSON.stringify({ type: 'stock' }))).toBeNull();
  });

  it('编码后能原样解回来', () => {
    const attachment = { type: 'stock' as const, code: '300851', name: '琏升科技' };
    const param = stockAttachmentParam(attachment);
    expect(parseStockAttachment(decodeURIComponent(param))).toEqual(attachment);
  });
});
