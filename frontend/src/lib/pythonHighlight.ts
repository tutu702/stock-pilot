/**
 * A tiny Python highlighter for the strategy editor (方案 §11.1).
 *
 * ★ Why not Monaco / CodeMirror: the plan names them, but the frontend
 *   keeps a deliberately small dependency set (six runtime deps) and the
 *   editor only needs to make the **structure** readable: keywords,
 *   strings, comments, numbers, decorators and the def/class names.
 *   A ~120-line tokenizer does that with **zero** new dependencies.
 *
 * ★ The highlighter is **presentation only** —— the source of truth is
 *   the text in the textarea; the Rust / Python AST gates are what
 *   actually check the code (§7.9.4).
 */

/** The kinds of token the highlighter knows. */
export type TokenKind =
  | 'plain'
  | 'keyword'
  | 'string'
  | 'comment'
  | 'number'
  | 'decorator'
  | 'definition';

/** One token of a line. */
export interface HighlightToken {
  text: string;
  kind: TokenKind;
}

/** The Python keywords (plus the ones the strategy carriers use). */
const KEYWORDS = new Set([
  'and', 'as', 'assert', 'async', 'await', 'break', 'class', 'continue',
  'def', 'del', 'elif', 'else', 'except', 'False', 'finally', 'for', 'from',
  'global', 'if', 'import', 'in', 'is', 'lambda', 'None', 'nonlocal', 'not',
  'or', 'pass', 'raise', 'return', 'True', 'try', 'while', 'with', 'yield',
]);

/** The names that read as keywords in the carrier's vocabulary. */
const NAMES = new Set(['pl', 'df', 'params']);

const IDENT_START = /[A-Za-z_]/;
const IDENT_BODY = /[A-Za-z0-9_]/;
const DIGIT = /[0-9]/;

/**
 * Highlight one line.
 *
 * ★ The docstring state travels across the lines —— a docstring spans
 *   several lines and the rest of it must not be highlighted as code.
 */
export function highlightLine(line: string, inDoc = false): {
  tokens: HighlightToken[];
  inDoc: boolean;
} {
  const tokens: HighlightToken[] = [];
  let i = 0;
  let doc = inDoc;

  const push = (text: string, kind: TokenKind) => {
    if (text) tokens.push({ text, kind });
  };

  if (doc) {
    const end = line.indexOf('"""');
    if (end < 0) {
      push(line, 'string');
      return { tokens, inDoc: true };
    }
    push(line.slice(0, end + 3), 'string');
    i = end + 3;
    doc = false;
  }

  while (i < line.length) {
    const ch = line[i];

    // A comment runs to the end of the line.
    if (ch === '#') {
      push(line.slice(i), 'comment');
      break;
    }

    // A string — including the triple-quoted form.
    if (ch === '"' || ch === "'") {
      const triple = line.startsWith(ch.repeat(3), i);
      const marker = triple ? ch.repeat(3) : ch;
      const end = line.indexOf(marker, i + marker.length);
      if (end < 0) {
        push(line.slice(i), 'string');
        if (triple) doc = true;
        break;
      }
      push(line.slice(i, end + marker.length), 'string');
      i = end + marker.length;
      continue;
    }

    // A decorator.
    if (ch === '@' && IDENT_START.test(line[i + 1] ?? '')) {
      let j = i + 1;
      while (j < line.length && IDENT_BODY.test(line[j])) j += 1;
      push(line.slice(i, j), 'decorator');
      i = j;
      continue;
    }

    // A number.
    if (DIGIT.test(ch) || (ch === '.' && DIGIT.test(line[i + 1] ?? ''))) {
      let j = i;
      while (j < line.length && /[0-9._eE+-]/.test(line[j])) j += 1;
      push(line.slice(i, j), 'number');
      i = j;
      continue;
    }

    // A name — a keyword, a call, or a plain identifier.
    if (IDENT_START.test(ch)) {
      let j = i;
      while (j < line.length && IDENT_BODY.test(line[j])) j += 1;
      const text = line.slice(i, j);
      const after = line.slice(j).trimStart();
      if (KEYWORDS.has(text)) {
        push(text, 'keyword');
      } else if (after.startsWith('(')) {
        push(text, 'definition');
      } else if (NAMES.has(text)) {
        push(text, 'keyword');
      } else {
        push(text, 'plain');
      }
      i = j;
      continue;
    }

    push(ch, 'plain');
    i += 1;
  }

  return { tokens, inDoc: doc };
}

/**
 * Highlight a whole source — one token list per line.
 *
 * ★ The line count **matches** the source's lines (an empty line yields
 *   an empty list) —— the editor's gutter and the code layer must line
 *   up, or the error markers point at the wrong line.
 */
export function highlightPython(source: string): HighlightToken[][] {
  const lines = source.split('\n');
  const out: HighlightToken[][] = [];
  let inDoc = false;
  for (const line of lines) {
    const result = highlightLine(line, inDoc);
    inDoc = result.inDoc;
    out.push(result.tokens);
  }
  return out;
}
