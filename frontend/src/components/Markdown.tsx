/**
 * A deliberately small Markdown renderer.
 *
 * The AI reports are Markdown, and the app has no Markdown dependency —
 * this renderer covers exactly the subset the report prompts ask for:
 * headings, paragraphs, bold, inline code, ordered / unordered lists,
 * tables, block quotes and horizontal rules.
 *
 * Anything it does not understand is rendered as plain text — a report is
 * never allowed to break the page.
 *
 * While a report is still streaming (`streaming`), the document is split
 * into a settled prefix (everything up to the last blank line) and the
 * growing tail. The prefix is parsed once per completed block instead of
 * once per rendered frame, and the tail is rendered live — so a half
 * written heading never flickers between two interpretations and the
 * whole report is not re-parsed on every keystroke.
 */

import { ReactNode, useMemo } from 'react';

import styles from './Markdown.module.css';

/** One parsed block of the document. */
type Block =
  | { kind: 'heading'; level: number; text: string }
  | { kind: 'paragraph'; text: string }
  | { kind: 'list'; ordered: boolean; items: string[] }
  | { kind: 'table'; header: string[]; rows: string[][] }
  | { kind: 'quote'; text: string }
  | { kind: 'rule' };

const HEADING = /^(#{1,6})\s+(.*)$/;
const UNORDERED = /^[-*]\s+(.*)$/;
const ORDERED = /^\d+[.)]\s+(.*)$/;
const QUOTE = /^>\s?(.*)$/;
const RULE = /^\s*(-{3,}|\*{3,}|_{3,})\s*$/;
const TABLE_ROW = /^\|(.+)\|\s*$/;
const TABLE_SEP = /^\|[\s:\-|]+\|\s*$/;

function splitRow(line: string): string[] {
  return line
    .replace(/^\|/, '')
    .replace(/\|$/, '')
    .split('|')
    .map((cell) => cell.trim());
}

/** Parse the document into blocks. */
function parse(markdown: string): Block[] {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const blocks: Block[] = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];

    if (!line.trim()) {
      i += 1;
      continue;
    }

    if (RULE.test(line)) {
      blocks.push({ kind: 'rule' });
      i += 1;
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading) {
      blocks.push({
        kind: 'heading',
        level: Math.min(heading[1].length, 4),
        text: heading[2].trim(),
      });
      i += 1;
      continue;
    }

    if (TABLE_ROW.test(line) && i + 1 < lines.length && TABLE_SEP.test(lines[i + 1])) {
      const header = splitRow(line);
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length && TABLE_ROW.test(lines[i])) {
        rows.push(splitRow(lines[i]));
        i += 1;
      }
      blocks.push({ kind: 'table', header, rows });
      continue;
    }

    if (UNORDERED.test(line) || ORDERED.test(line)) {
      const ordered = ORDERED.test(line);
      const items: string[] = [];
      while (i < lines.length) {
        const m = ordered ? ORDERED.exec(lines[i]) : UNORDERED.exec(lines[i]);
        if (!m) break;
        items.push(m[1].trim());
        i += 1;
      }
      blocks.push({ kind: 'list', ordered, items });
      continue;
    }

    if (QUOTE.test(line)) {
      const parts: string[] = [];
      while (i < lines.length) {
        const m = QUOTE.exec(lines[i]);
        if (!m) break;
        parts.push(m[1].trim());
        i += 1;
      }
      blocks.push({ kind: 'quote', text: parts.join(' ') });
      continue;
    }

    // A paragraph — consecutive non-empty lines are merged with a space.
    const parts: string[] = [];
    while (i < lines.length && lines[i].trim() && !isBlockStart(lines[i])) {
      parts.push(lines[i].trim());
      i += 1;
    }
    if (parts.length > 0) {
      blocks.push({ kind: 'paragraph', text: parts.join(' ') });
    } else {
      i += 1;
    }
  }

  return blocks;
}

function isBlockStart(line: string): boolean {
  return (
    HEADING.test(line) ||
    UNORDERED.test(line) ||
    ORDERED.test(line) ||
    QUOTE.test(line) ||
    RULE.test(line) ||
    TABLE_ROW.test(line)
  );
}

/** Split at the last blank line — the prefix is a complete document. */
function splitStablePrefix(content: string): { settled: string; tail: string } {
  const idx = content.lastIndexOf('\n\n');
  if (idx === -1) return { settled: '', tail: content };
  return { settled: content.slice(0, idx + 2), tail: content.slice(idx + 2) };
}

/** Render the inline spans of one line. */
function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  // `**bold**` and `` `code` `` — the two inline spans the prompts use.
  const pattern = /(\*\*[^*]+\*\*|`[^`]+`)/g;

  let last = 0;
  let match: RegExpExecArray | null;
  let n = 0;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > last) {
      nodes.push(text.slice(last, match.index));
    }
    const token = match[0];
    if (token.startsWith('**')) {
      nodes.push(
        <strong key={`${keyPrefix}-b${n}`} className={styles.bold}>
          {token.slice(2, -2)}
        </strong>,
      );
    } else {
      nodes.push(
        <code key={`${keyPrefix}-c${n}`} className={styles.code}>
          {token.slice(1, -1)}
        </code>,
      );
    }
    last = match.index + token.length;
    n += 1;
  }
  if (last < text.length) nodes.push(text.slice(last));
  return nodes;
}

/** Render a list of parsed blocks. */
function renderBlocks(blocks: Block[], keyPrefix: string): ReactNode[] {
  return blocks.map((block, index) => {
    const key = `${keyPrefix}-b${index}`;
    switch (block.kind) {
      case 'heading': {
        const Tag = `h${block.level}` as 'h1' | 'h2' | 'h3' | 'h4';
        return (
          <Tag key={key} className={styles.heading}>
            {renderInline(block.text, key)}
          </Tag>
        );
      }
      case 'paragraph':
        return (
          <p key={key} className={styles.paragraph}>
            {renderInline(block.text, key)}
          </p>
        );
      case 'list': {
        const Tag = block.ordered ? 'ol' : 'ul';
        return (
          <Tag key={key} className={styles.list}>
            {block.items.map((item, n) => (
              <li key={`${key}-${n}`}>{renderInline(item, `${key}-${n}`)}</li>
            ))}
          </Tag>
        );
      }
      case 'table':
        return (
          <div key={key} className={styles.tableWrap}>
            <table className={styles.table}>
              <thead>
                <tr>
                  {block.header.map((cell, n) => (
                    <th key={`${key}-h${n}`}>{renderInline(cell, `${key}-h${n}`)}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {block.rows.map((row, r) => (
                  <tr key={`${key}-r${r}`}>
                    {row.map((cell, c) => (
                      <td key={`${key}-r${r}c${c}`}>
                        {renderInline(cell, `${key}-r${r}c${c}`)}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
      case 'quote':
        return (
          <blockquote key={key} className={styles.quote}>
            {renderInline(block.text, key)}
          </blockquote>
        );
      case 'rule':
        return <hr key={key} className={styles.rule} />;
      default:
        return null;
    }
  });
}

export interface MarkdownProps {
  content: string;
  className?: string;
  /** True while the text is still being written. */
  streaming?: boolean;
}

export default function Markdown({
  content,
  className,
  streaming = false,
}: MarkdownProps) {
  const text = content ?? '';
  const { settled, tail } = useMemo(
    () => (streaming ? splitStablePrefix(text) : { settled: text, tail: '' }),
    [text, streaming],
  );
  const settledBlocks = useMemo(() => parse(settled), [settled]);
  const tailBlocks = useMemo(() => (tail ? parse(tail) : []), [tail]);

  return (
    <div className={className ? `${styles.root} ${className}` : styles.root}>
      {renderBlocks(settledBlocks, 's')}
      {renderBlocks(tailBlocks, 't')}
    </div>
  );
}
