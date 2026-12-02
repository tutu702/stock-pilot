/**
 * The Markdown renderer — the AI reports are Markdown and this is the only
 * thing standing between the model and the page.
 */

import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import Markdown from '../components/Markdown';

describe('Markdown', () => {
  it('renders headings with the right level', () => {
    render(<Markdown content={'# 大盘复盘\n\n## 盘面总览'} />);
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('大盘复盘');
    expect(screen.getByRole('heading', { level: 2 })).toHaveTextContent('盘面总览');
  });

  it('renders bold and inline code', () => {
    const { container } = render(
      <Markdown content={'情绪 **偏暖**，指标 `MA20` 站稳'} />,
    );
    expect(container.querySelector('strong')?.textContent).toBe('偏暖');
    expect(container.querySelector('code')?.textContent).toBe('MA20');
  });

  it('renders unordered and ordered lists', () => {
    const { container } = render(
      <Markdown content={'- 上涨家数 3000\n- 涨停 68\n\n1. 第一步\n2. 第二步'} />,
    );
    expect(container.querySelectorAll('ul li')).toHaveLength(2);
    expect(container.querySelectorAll('ol li')).toHaveLength(2);
  });

  it('renders a table with its header row', () => {
    const { container } = render(
      <Markdown
        content={'| 维度 | 数值 |\n| --- | --- |\n| 涨停 | 68 |\n| 跌停 | 5 |'}
      />,
    );
    const headers = container.querySelectorAll('thead th');
    expect(headers).toHaveLength(2);
    expect(headers[0].textContent).toBe('维度');
    expect(container.querySelectorAll('tbody tr')).toHaveLength(2);
  });

  it('renders a block quote — the disclaimer line', () => {
    const { container } = render(
      <Markdown content={'> 本内容由 AI 生成，不构成投资建议。'} />,
    );
    expect(container.querySelector('blockquote')?.textContent).toContain(
      '不构成投资建议',
    );
  });

  it('never throws on empty or odd input', () => {
    expect(() => render(<Markdown content='' />)).not.toThrow();
    expect(() => render(<Markdown content={'|||\n---\n###'} />)).not.toThrow();
  });

  it('merges consecutive lines into one paragraph', () => {
    const { container } = render(
      <Markdown content={'第一行\n第二行\n\n另一段'} />,
    );
    const paragraphs = container.querySelectorAll('p');
    expect(paragraphs).toHaveLength(2);
    expect(paragraphs[0].textContent).toBe('第一行 第二行');
  });
});

describe('Markdown — streaming', () => {
  const DOC = [
    '# 今日复盘',
    '',
    '> 今日定调：指数被权重托着，个股宽度没跟上。',
    '',
    '## 指数背离',
    '',
    '正文一段。',
    '',
    '- 观察点一',
    '- 观察点二',
  ].join('\n');

  it('renders the same content while streaming as when settled', () => {
    const settled = render(<Markdown content={DOC} />);
    const streaming = render(<Markdown content={DOC} streaming />);
    expect(streaming.container.textContent).toBe(settled.container.textContent);
  });

  it('renders the growing tail while streaming', () => {
    const { container } = render(
      <Markdown content={'# 标题\n\n正在写入的段落'} streaming />,
    );
    expect(container.textContent).toContain('正在写入的段落');
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('标题');
  });

  it('keeps a half-written block out of the settled prefix', () => {
    // The heading is complete; the paragraph after it is still growing.
    const { container } = render(
      <Markdown content={'# 今日复盘\n\n指数被权重托着，个股没跟上'} streaming />,
    );
    expect(container.querySelectorAll('h1')).toHaveLength(1);
    expect(container.querySelectorAll('p')).toHaveLength(1);
  });
});
