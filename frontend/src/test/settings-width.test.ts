/**
 * 设置页宽度契约。
 *
 * 「模型配置」与「数据源」两个 tab 的框跟着屏幕拉满 —— 在宽屏上
 * 「能力状态」的「服务中」会飘到几百像素外, 表单控件也被拉到不像输入框。
 *
 * jsdom 量不出布局(CSS Modules 被 stub, 样式不生效), 所以照
 * `action-button-height.test.ts` 的做法直接读样式表断言契约:
 *   ① 内容列宽有上限 token;
 *   ② 双栏面板的右栏(能力状态)有独立上限 token;
 *   ③ 两个 token 都在 tokens.css 里有定义;
 *   ④ 这两个框的 padding 走 token, 没有写死 px。
 */

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

/** vitest 的 cwd 是 frontend 根目录, 样式表按相对路径读。 */
const read = (rel: string) => readFileSync(resolve(process.cwd(), rel), 'utf8');

const settingsCss = read('src/pages/Settings.module.css');
const dataSourceCss = read('src/components/settings/DataSourcePanel.module.css');
const tokensCss = read('src/styles/tokens.css');

/** Pull one rule block out of a flat stylesheet. */
function ruleBlock(css: string, selector: string): string {
  const start = css.indexOf(selector + ' {');
  if (start < 0) return '';
  return css.slice(start, css.indexOf('}', start));
}

describe('设置页宽度', () => {
  it('内容列有宽度上限 —— 框不跟着屏幕拉满', () => {
    expect(ruleBlock(settingsCss, '.content')).toContain(
      'max-width: var(--content-width-form)',
    );
  });

  it('数据源详情的右栏(能力状态)单独限宽', () => {
    const block = ruleBlock(dataSourceCss, '.detailCols');
    expect(block).toContain('var(--content-width-side-panel)');
    // 右栏不许再用 1.1fr 那种跟着剩余空间无限涨的比例。
    expect(block).not.toMatch(/1\.\d+fr/);
  });

  it('两个宽度 token 都有定义', () => {
    expect(tokensCss).toMatch(/--content-width-form:\s*\d+px;/);
    expect(tokensCss).toMatch(/--content-width-side-panel:\s*\d+px;/);
  });

  it('框的内边距走 token, 没写死像素', () => {
    for (const [css, selector] of [
      [settingsCss, '.section'],
      [dataSourceCss, '.section'],
      [dataSourceCss, '.detail'],
    ] as const) {
      const block = ruleBlock(css, selector);
      expect(block, selector + ' 规则缺失').toMatch(/padding:\s*var\(--space-\d+\)/);
      // 只查 padding 这一条声明 —— 边框的 `1px` 是描边, 不是尺寸 token。
      const padding = block.match(/padding:[^;]+;/)?.[0] ?? '';
      expect(padding, selector + ' 的 padding 写死了像素').not.toMatch(/\d+px/);
    }
  });
});
