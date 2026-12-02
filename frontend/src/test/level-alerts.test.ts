/**
 * 点位提醒 —— 关注清单的读写与穿越判定。
 *
 * jsdom + Node >= 26 暴露的实验性全局 localStorage 会遮蔽 jsdom 的实现，
 * 这里用内存实现替换它，保证读写路径在当前环境可测。
 */

import { beforeEach, describe, expect, it } from 'vitest';

import {
  crossedLevels,
  isWatched,
  readLevelAlerts,
  removeLevelAlerts,
  toggleLevelAlert,
} from '../lib/levelAlerts';

const store = new Map<string, string>();

const storage = {
  getItem: (k: string) => (store.has(k) ? (store.get(k) as string) : null),
  setItem: (k: string, v: string) => {
    store.set(k, v);
  },
  removeItem: (k: string) => {
    store.delete(k);
  },
  clear: () => {
    store.clear();
  },
  key: (i: number) => Array.from(store.keys())[i] ?? null,
  get length() {
    return store.size;
  },
};

Object.defineProperty(window, 'localStorage', {
  value: storage,
  configurable: true,
  writable: true,
});

const R1 = { value: 39.67, label: '枢轴点 R1', group: 'pivot', side: 'above' as const };
const S1 = { value: 28.4, label: '枢轴点 S1', group: 'pivot', side: 'below' as const };

describe('levelAlerts', () => {
  beforeEach(() => {
    store.clear();
  });

  it('关注后能读回，清单按标的隔离', () => {
    expect(readLevelAlerts('300851')).toEqual([]);

    toggleLevelAlert('300851', R1);
    expect(readLevelAlerts('300851')).toHaveLength(1);
    expect(readLevelAlerts('000636')).toEqual([]);
  });

  it('同一价位再点一次即取消关注', () => {
    toggleLevelAlert('300851', R1);
    const next = toggleLevelAlert('300851', R1);
    expect(next).toEqual([]);
    expect(readLevelAlerts('300851')).toEqual([]);
  });

  it('isWatched 按分组 + 价格判定', () => {
    const list = [R1];
    expect(isWatched(list, 'pivot', 39.67)).toBe(true);
    expect(isWatched(list, 'pivot', 39.68)).toBe(false);
    expect(isWatched(list, 'boll', 39.67)).toBe(false);
  });

  it('上穿下方位、下穿上方位才算穿越', () => {
    expect(crossedLevels([S1], 28.3, 28.5)).toEqual([S1]);
    expect(crossedLevels([S1], 28.5, 28.3)).toEqual([]);
    expect(crossedLevels([R1], 39.8, 39.5)).toEqual([R1]);
    expect(crossedLevels([R1], 39.5, 39.8)).toEqual([]);
  });

  it('价格没动不算穿越', () => {
    expect(crossedLevels([S1], 28.4, 28.4)).toEqual([]);
  });

  it('触发后把价位从清单里移除', () => {
    toggleLevelAlert('300851', R1);
    toggleLevelAlert('300851', S1);
    const current = readLevelAlerts('300851');

    const next = removeLevelAlerts('300851', current, [S1]);

    expect(next.map((a) => a.value)).toEqual([R1.value]);
    expect(readLevelAlerts('300851').map((a) => a.value)).toEqual([R1.value]);
  });
});
