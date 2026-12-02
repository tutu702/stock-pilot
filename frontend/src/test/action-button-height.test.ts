/**
 * 页头动作按钮的高度契约。
 *
 * 「刷新」是 ghost 按钮、「生成复盘」是主按钮，两者必须一样高 —— 这在
 * jsdom 里量不出来（CSS Modules 被 stub，样式不生效），所以直接读样式表：
 * 两个类都写同一个 `--size-action-button`，且该 token 在 tokens.css 里有定义。
 * 谁改了其中一个、或者把 token 删了，这里会先响。
 */

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

/** vitest 的 cwd 是 frontend 根目录，样式表按相对路径读。 */
const read = (rel: string) => readFileSync(resolve(process.cwd(), rel), 'utf8');

const toolsCss = read('src/components/home/HomeTools.module.css');
const tokensCss = read('src/styles/tokens.css');

/** Pull one rule block out of a flat stylesheet. */
function ruleBlock(css: string, selector: string): string {
  const start = css.indexOf(selector + ' {');
  if (start < 0) return '';
  return css.slice(start, css.indexOf('}', start));
}

describe('页头动作按钮高度', () => {
  it('ghost 与主按钮共用同一个高度 token', () => {
    for (const selector of ['.ghostButton', '.primaryButton']) {
      const block = ruleBlock(toolsCss, selector);
      expect(block, selector + ' 规则缺失').toContain(
        'height: var(--size-action-button)',
      );
      // 垂直 padding 会把高度撑回不一致，只能用水平内边距。
      expect(block).not.toMatch(/padding:\s*var\(--space-\d+\)\s+var/);
    }
  });

  it('高度 token 有定义', () => {
    expect(tokensCss).toMatch(/--size-action-button:\s*\d+px;/);
  });
});
