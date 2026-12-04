/**
 * 「一键套用」算法单测。
 *
 * 覆盖三条契约:
 *   1. 源覆盖该能力绑定的全部数据集 → 接管; 没覆盖 → 回落默认源;
 *   2. 能力矩阵为空时 **fail-closed** 抛错(绝不把路由全清成默认源);
 *   3. 能力清单不手写 —— 后端新增的能力也会被算进去。
 */

import { describe, expect, it } from 'vitest';

import type { CapabilityInfo } from '../api/dataSources';
import {
  DEFAULT_PROVIDER,
  buildDefaultRouting,
  buildProviderRouting,
  servesCapability,
} from '../lib/providerRouting';

function cap(over: Partial<CapabilityInfo> = {}): CapabilityInfo {
  return {
    id: 'realtime',
    label: '实时',
    full_label: '实时行情',
    desc: '',
    datasets: ['realtime'],
    default: DEFAULT_PROVIDER,
    usable: true,
    current: DEFAULT_PROVIDER,
    current_display: 'TickFlow',
    effective: DEFAULT_PROVIDER,
    effective_display: 'TickFlow',
    candidates: [],
    pending: [],
    ...over,
  };
}

describe('servesCapability', () => {
  it('覆盖全部数据集才算提供该能力', () => {
    const c = cap({ id: 'realtime', datasets: ['realtime', 'indices'] });
    expect(servesCapability(['realtime', 'indices'], c)).toBe(true);
    // 只覆盖一半 —— 不算提供。
    expect(servesCapability(['realtime'], c)).toBe(false);
  });

  it('没有数据集的能力(本项目未接入)恒为不提供', () => {
    const c = cap({ id: 'depth5', datasets: [] });
    expect(servesCapability(['realtime'], c)).toBe(false);
  });
});

describe('buildProviderRouting', () => {
  it('接管源覆盖的能力, 未覆盖的回落默认源', () => {
    const caps = [
      cap({ id: 'daily', datasets: ['daily_bars'] }),
      cap({ id: 'realtime', datasets: ['realtime', 'indices'] }),
      cap({ id: 'minute', datasets: ['intraday'] }),
    ];
    const routing = buildProviderRouting(
      'fuyao',
      ['daily_bars', 'realtime', 'indices'],
      caps,
    );
    expect(routing).toEqual({
      daily: 'fuyao',
      realtime: 'fuyao',
      minute: DEFAULT_PROVIDER,
    });
  });

  it('能力矩阵为空时 fail-closed 抛错', () => {
    expect(() => buildProviderRouting('fuyao', ['realtime'], [])).toThrow(
      /能力矩阵未加载/
    );
  });

  it('能力清单不手写 —— 后端新增的能力也会被算进去', () => {
    // 一个本地还不认识的新能力: 算法不能因为没写进常量表就漏掉它。
    const caps = [
      cap({ id: 'realtime' }),
      cap({
        id: 'brand_new' as CapabilityInfo['id'],
        datasets: ['brand_new_dataset' as CapabilityInfo['datasets'][number]],
      }),
    ];
    const routing = buildProviderRouting('fuyao', ['realtime'], caps);
    expect(routing).toEqual({
      realtime: 'fuyao',
      brand_new: DEFAULT_PROVIDER,
    });
  });
});

describe('buildDefaultRouting', () => {
  it('每个能力都回默认源', () => {
    const caps = [cap({ id: 'realtime' }), cap({ id: 'financial' })];
    expect(buildDefaultRouting(caps)).toEqual({
      realtime: DEFAULT_PROVIDER,
      financial: DEFAULT_PROVIDER,
    });
  });
});
