/**
 * The Python highlighter (方案 §11.1 的编辑器).
 *
 * ★ 高亮只是**呈现** —— 但它必须**不出错**：一行代码被切成几段，
 *   拼回去要**一字不差**（少一个字符，编辑器里就多一个洞）。
 */

import { describe, expect, it } from 'vitest';

import { highlightLine, highlightPython } from '../lib/pythonHighlight';

describe('the python highlighter', () => {
  it('keeps the source intact — the tokens spell it back', () => {
    const source = [
      '"""A strategy."""',
      'import polars as pl',
      '',
      'META: dict = {"id": "demo"}',
      '',
      'def filter(df: pl.DataFrame, params: dict) -> pl.Expr:',
      '    # a comment',
      '    return pl.col("close") > 100',
    ].join('\n');
    const lines = highlightPython(source);
    expect(lines.length).toBe(source.split(/\r?\n/).length);
    lines.forEach((tokens, index) => {
      const original = source.split(/\r?\n/)[index];
      const rebuilt = tokens.map((token) => token.text).join('');
      expect(rebuilt).toBe(original);
    });
  });

  it('marks the keywords, the calls and the comments', () => {
    const { tokens } = highlightLine('def filter(df):  # go');
    const kinds = new Map(tokens.map((token) => [token.text, token.kind]));
    expect(kinds.get('def')).toBe('keyword');
    expect(kinds.get('filter')).toBe('definition');
    expect(kinds.get('# go')).toBe('comment');
  });

  it('keeps a docstring as a string across the lines', () => {
    const first = highlightLine('"""多行');
    expect(first.inDoc).toBe(true);
    expect(first.tokens[0].kind).toBe('string');
    const second = highlightLine('文档"""', true);
    expect(second.inDoc).toBe(false);
    expect(second.tokens[0].kind).toBe('string');
    // 文档之后的内容照常高亮。
    const third = highlightLine('x = 1');
    expect(third.tokens.map((t) => t.kind)).toContain('number');
  });

  it('marks the numbers and the decorators', () => {
    const { tokens } = highlightLine('@cache\nperiod = 20');
    const kinds = tokens.map((token) => token.kind);
    expect(kinds).toContain('decorator');
    expect(kinds).toContain('number');
  });
});
