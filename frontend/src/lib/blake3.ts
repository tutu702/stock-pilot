/**
 * Tiny djb2-xor hash for cache key differentiation.
 *
 * 设计初衷:为 ~10 字节的 ext_columns key 引入 blake3 依赖过于重量。
 * 选 djb2-xor 是因为:
 *   - 确定性(同样输入 → 同样输出)
 *   - 快(O(n),无额外分配)
 *   - 输出短(8 字符 base36 ≈ 36^8 ≈ 2.8 trillion,足以覆盖几千种 ext 列组合)
 *
 * 如项目后续需要加密学 hash,可直接换 blake3,调用方不需改动。
 */

export function shortHash(input: string): string {
  let h = 5381;
  for (let i = 0; i < input.length; i++) {
    h = (h << 5) + h ^ input.charCodeAt(i);
  }
  // Unsigned right-shift to keep positive; base36 → 8-char short hash.
  return (h >>> 0).toString(36);
}
