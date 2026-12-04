/**
 * 「一键套用」算法 —— 把一个源接管它能提供的全部能力。
 *
 * 规则(技术方案 §9.3):
 *
 * * 源覆盖了该能力绑定的**全部**数据集 → 该能力路由到这个源;
 * * 源没覆盖 → 回落默认源;
 * * 能力矩阵没加载 → **fail-closed 抛错**, 绝不把全部路由重置成默认源。
 *
 * 能力清单**不手写** —— 一律取自后端能力矩阵。手写会漏掉后端新增的
 * 能力(参考实现漏 `depth5` / `full_minute` 的教训同构成立)。
 */

import { DEFAULT_PROVIDER } from '../api/dataSources';
import type { CapabilityInfo } from '../api/dataSources';

export { DEFAULT_PROVIDER };

/**
 * 源是否提供某项能力 —— 覆盖该能力绑定的全部数据集才算数。
 *
 * 只覆盖一半的源不提供这项能力: 切过去会让另一半回退默认源, 与其给用户
 * 一个半生效的选项, 不如不给(与后端矩阵的候选口径一致)。
 */
export function servesCapability(
  providerDatasets: readonly string[],
  capability: CapabilityInfo,
): boolean {
  // `datasets` 缺失 = 后端版本不匹配 —— 宁可判成「不提供」, 也不要让调用方
  // 在 `.length` 上炸掉(渲染期抛错 = 整页白屏)。
  if (!Array.isArray(capability.datasets) || !capability.datasets.length) return false;
  const owned = new Set(providerDatasets);
  return capability.datasets.every((d) => owned.has(d));
}

/**
 * 算出「这个源接管它能提供的全部能力」后的完整路由表。
 *
 * @param provider        要套用的源名
 * @param providerDatasets 该源声明的数据集 id 列表
 * @param capabilities    后端能力矩阵(提供能力全集)
 */
export function buildProviderRouting(
  provider: string,
  providerDatasets: readonly string[],
  capabilities: CapabilityInfo[],
): Record<string, string> {
  if (!capabilities.length) {
    // fail-closed —— 矩阵没加载时宁可不套用, 也不能把路由全清成默认源。
    throw new Error('能力矩阵未加载, 无法套用数据源');
  }
  const routing: Record<string, string> = {};
  for (const cap of capabilities) {
    routing[cap.id] = servesCapability(providerDatasets, cap)
      ? provider
      : DEFAULT_PROVIDER;
  }
  return routing;
}

/**
 * 算出「全部能力回默认源」的路由表(「恢复默认」按钮)。
 */
export function buildDefaultRouting(
  capabilities: CapabilityInfo[],
): Record<string, string> {
  const routing: Record<string, string> = {};
  for (const cap of capabilities) {
    routing[cap.id] = DEFAULT_PROVIDER;
  }
  return routing;
}
