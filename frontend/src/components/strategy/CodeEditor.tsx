/**
 * The Python code editor（方案 §11.1 / §11.3 的「策略编辑器」）。
 *
 * ★ 载体是 **~.py~ 文件**（§7.0）：编辑的就是那段源码，保存走
 *   ~POST /strategies/code/save~ 的**写-验-撤**链路（§7.6）。
 * ★ **行号 + 错误定位**：静态校验的错误带**行号**（Rust 侧的第一道
 *   AST 闸门给的），点一下就跳到出错的那一行（§11.3）。
 * ★ **高亮是自研的**（~lib/pythonHighlight.ts~）：仓库的前端依赖表很小
 *   （6 个运行时依赖），Monaco / CodeMirror 要新增依赖 —— 高亮只是
 *   **呈现**，真正的检查是 Rust / Python 两道 AST 闸门。
 * ★ **插入位置由光标决定**：编辑器**不自动改写**用户的代码（§11.3）。
 */

import { useEffect, useMemo, useRef, useState } from 'react';

import { highlightPython } from '../../lib/pythonHighlight';
import styles from './CodeEditor.module.css';

/** One snippet the ⚡ button can drop into the buffer. */
export interface CodeSnippet {
  label: string;
  code: string;
}

/** One template the dropdown offers. */
export interface CodeTemplate {
  id: string;
  label: string;
}

export interface CodeEditorProps {
  /** The source. */
  value: string;
  onChange: (next: string) => void;
  /** The lines the static check complained about（1-based）。 */
  errorLines?: number[];
  /** Jump to a line —— the validate panel clicks an error. */
  focusLine?: number | null;
  /** The templates the dropdown offers. */
  templates?: CodeTemplate[];
  onPickTemplate?: (id: string) => void;
  /** The snippets the ⚡ button offers. */
  snippets?: CodeSnippet[];
  /**
   * An insertion request from the outside（字段 chip / 表达式片段）。
   *
   * ★ `seq` 是必需的：同一个文本插两次，值没变，effect 不会重跑 ——
   *   序号让「再插一次同样的东西」也能生效。
   */
  insert?: { text: string; seq: number } | null;
  /** The carrier's file name —— shown in the header. */
  filename?: string;
}

export default function CodeEditor({
  value,
  onChange,
  errorLines,
  focusLine,
  templates,
  onPickTemplate,
  snippets,
  insert,
  filename,
}: CodeEditorProps) {
  const areaRef = useRef<HTMLTextAreaElement | null>(null);
  const highlightRef = useRef<HTMLPreElement | null>(null);
  const gutterRef = useRef<HTMLDivElement | null>(null);
  const [snippetOpen, setSnippetOpen] = useState(false);

  const lines = useMemo(() => value.split(/\r?\n/), [value]);
  const highlighted = useMemo(() => highlightPython(value), [value]);
  const errorSet = useMemo(() => new Set(errorLines ?? []), [errorLines]);

  // ★ The three layers (the gutter, the highlighted code, the textarea)
  //   must scroll **together** —— otherwise the line numbers drift away
  //   from the code and the error markers point at the wrong place.
  const syncScroll = () => {
    const area = areaRef.current;
    if (!area) return;
    if (highlightRef.current) {
      highlightRef.current.scrollTop = area.scrollTop;
      highlightRef.current.scrollLeft = area.scrollLeft;
    }
    if (gutterRef.current) {
      gutterRef.current.scrollTop = area.scrollTop;
    }
  };

  // ★ Jump to the line the validate panel pointed at.
  useEffect(() => {
    if (!focusLine) return;
    const area = areaRef.current;
    if (!area) return;
    const lineHeight = area.scrollHeight / Math.max(1, lines.length);
    area.focus();
    area.scrollTop = Math.max(0, (focusLine - 3) * lineHeight);
    const start = value.split(/\r?\n/).slice(0, focusLine - 1).join('\n').length + 1;
    const end = value.split(/\r?\n/)[focusLine - 1]?.length ?? 0;
    area.setSelectionRange(start, start + end);
  }, [focusLine, lines.length, value]);

  // ★ 外部的插入请求（字段 chip）—— 落在**光标**处。
  useEffect(() => {
    if (!insert) return;
    const area = areaRef.current;
    if (!area) return;
    const start = area.selectionStart ?? value.length;
    const end = area.selectionEnd ?? value.length;
    const next = value.slice(0, start) + insert.text + value.slice(end);
    onChange(next);
    requestAnimationFrame(() => {
      area.focus();
      const caret = start + insert.text.length;
      area.setSelectionRange(caret, caret);
    });
    // ★ 只认序号 —— 文本没变也要能再插一次。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [insert?.seq]);

  const insertSnippet = (snippet: CodeSnippet) => {
    const area = areaRef.current;
    setSnippetOpen(false);
    if (!area) {
      onChange(value + snippet.code);
      return;
    }
    const start = area.selectionStart ?? value.length;
    const end = area.selectionEnd ?? value.length;
    const next = value.slice(0, start) + snippet.code + value.slice(end);
    onChange(next);
    // Put the caret after the snippet — the user continues writing there.
    requestAnimationFrame(() => {
      area.focus();
      area.setSelectionRange(start + snippet.code.length, start + snippet.code.length);
    });
  };

  return (
    <div className={styles.editor} data-testid="code-editor">
      <div className={styles.toolbar}>
        {templates && templates.length > 0 && (
          <select
            className={styles.select}
            value=""
            onChange={(e) => {
              if (e.target.value) onPickTemplate?.(e.target.value);
            }}
            data-testid="code-template"
          >
            <option value="">从模板开始…</option>
            {templates.map((template) => (
              <option key={template.id} value={template.id}>
                {template.label}
              </option>
            ))}
          </select>
        )}

        {snippets && snippets.length > 0 && (
          <div className={styles.snippetWrap}>
            <button
              type="button"
              className={styles.snippetBtn}
              onClick={() => setSnippetOpen((open) => !open)}
              data-testid="code-snippet-toggle"
              title="插入一个表达式片段（不自动改写你的代码）"
            >
              ⚡ 片段
            </button>
            {snippetOpen && (
              <div className={styles.snippetMenu} data-testid="code-snippet-menu">
                {snippets.map((snippet) => (
                  <button
                    key={snippet.label}
                    type="button"
                    className={styles.snippetItem}
                    onClick={() => insertSnippet(snippet)}
                  >
                    {snippet.label}
                  </button>
                ))}
              </div>
            )}
          </div>
        )}

        {filename && <span className={styles.filename}>{filename}</span>}
      </div>

      <div className={styles.body}>
        <div className={styles.gutter} ref={gutterRef} data-testid="code-gutter">
          {lines.map((_, index) => {
            const lineNo = index + 1;
            const bad = errorSet.has(lineNo);
            return (
              <div
                key={lineNo}
                className={bad ? styles.gutterLineBad : styles.gutterLine}
                onClick={bad ? () => jumpTo(areaRef, lineNo) : undefined}
                data-testid={bad ? `code-gutter-error-${lineNo}` : undefined}
              >
                {lineNo}
              </div>
            );
          })}
        </div>

        <div className={styles.codeArea}>
          <pre className={styles.highlight} ref={highlightRef} aria-hidden="true">
            {highlighted.map((tokens, index) => (
              <div key={index} className={styles.codeLine}>
                {tokens.map((token, tokenIndex) => (
                  <span key={tokenIndex} className={styles[token.kind] ?? styles.plain}>
                    {token.text}
                  </span>
                ))}
                {tokens.length === 0 ? ' ' : ''}
              </div>
            ))}
          </pre>
          <textarea
            ref={areaRef}
            className={styles.input}
            value={value}
            onChange={(e) => onChange(e.target.value)}
            onScroll={syncScroll}
            spellCheck={false}
            wrap="off"
            data-testid="code-input"
          />
        </div>
      </div>
    </div>
  );
}

/** Scroll the textarea to a line and select it. */
function jumpTo(area: React.RefObject<HTMLTextAreaElement | null>, line: number) {
  const el = area.current;
  if (!el) return;
  const lines = el.value.split(/\r?\n/);
  const lineHeight = el.scrollHeight / Math.max(1, lines.length);
  el.focus();
  el.scrollTop = Math.max(0, (line - 3) * lineHeight);
  const start = lines.slice(0, line - 1).join('\n').length + 1;
  const end = start + (lines[line - 1]?.length ?? 0);
  el.setSelectionRange(start, end);
}
