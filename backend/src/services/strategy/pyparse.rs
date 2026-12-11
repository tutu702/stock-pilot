//! A restricted Python lexer and literal parser — the **first** of the two
//! AST gates (§7.9.4).
//!
//! The full AST analysis (import whitelist, META literal_eval, column
//! dependency extraction) lives in the Python sidecar, which owns a real
//! ast module. What Rust needs is a gate that works **without** the
//! sidecar running:
//!
//! * read the module-level declaration constants (META, EXECUTION_BACKEND, …);
//! * check the backend ↔ entry-point consistency (§7.0);
//! * reject the obvious escapes (eval, open, __import__, os, sys, …).
//!
//! The lexer is deliberately **not** a Python parser: it understands
//! strings, comments, brackets and indentation, which is everything the
//! declaration contract needs. Anything it cannot understand is a load
//! error, not a silent pass — a strategy file that the Rust side cannot
//! read is refused rather than half-loaded.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Number, Value};

/// Keywords the lexer recognises.
const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield", "match", "case",
];

/// Multi-character operators, longest first.
const MULTI_OPS: &[&str] = &[
    "**=", "//=", ">>=", "<<=", "...", "!=", "==", "<=", ">=", "->", ":=", "**", "//", "+=", "-=",
    "*=", "/=", "%=", "&=", "|=", "^=", ">>", "<<",
];

/// Single-character operators.
const SINGLE_OPS: &[char] = &[
    '+', '-', '*', '/', '%', '@', '&', '|', '^', '`', '<', '>', '=', '.', ',', ':', ';', '(', ')',
    '[', ']', '{', '}',
];

/// The kind of a lexical unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokKind {
    Name,
    Keyword,
    Str,
    Int,
    Float,
    Op,
    Newline,
    Indent,
    Dedent,
}

/// One lexical unit.
#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokKind,
    /// The decoded text (strings are unescaped, numbers are normalised).
    pub text: String,
    /// 1-based line number.
    pub line: usize,
}

impl Token {
    fn is_op(&self, op: &str) -> bool {
        self.kind == TokKind::Op && self.text == op
    }
}

/// A logical line — one statement, with its continuation lines joined.
#[derive(Debug, Clone)]
pub struct LogicalLine {
    /// Indentation depth (0 = module level).
    pub indent: usize,
    /// The tokens of the statement (indent/dedent markers excluded).
    pub tokens: Vec<Token>,
    /// 1-based line number of the first token.
    pub line: usize,
}

/// An import statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The imported module.
    pub module: String,
    /// The local alias, when the import used as.
    pub alias: Option<String>,
    /// True for the from X import ... form.
    pub from_form: bool,
    /// The 1-based line of the import statement.
    pub line: usize,
}

/// A parsed module — the tokens plus the derived views.
#[derive(Debug, Clone)]
pub struct PyModule {
    /// Every token in source order.
    pub tokens: Vec<Token>,
    /// The logical lines.
    pub lines: Vec<LogicalLine>,
}

impl PyModule {
    /// Lex and group the source into logical lines.
    pub fn parse(source: &str) -> Result<PyModule, String> {
        let tokens = lex(source)?;
        let lines = logical_lines(&tokens);
        Ok(PyModule { tokens, lines })
    }

    /// The module-level literal constants.
    ///
    /// Only *pure literal* right-hand sides are recognised — an assignment
    /// whose value is an expression (META = build_meta()) is **not** a
    /// declaration and is skipped. The Python side re-checks this with
    /// ast.literal_eval.
    pub fn constants(&self) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        for line in &self.lines {
            if line.indent != 0 {
                continue;
            }
            let Some((name, value_tokens)) = split_assignment(&line.tokens) else {
                continue;
            };
            if let Ok(value) = parse_literal(&value_tokens) {
                out.insert(name, value);
            }
        }
        out
    }

    /// The module-level functions — name → parameter names.
    pub fn functions(&self) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for line in &self.lines {
            if line.indent != 0 {
                continue;
            }
            let Some((name, params)) = split_def(&line.tokens) else {
                continue;
            };
            out.insert(name, params);
        }
        out
    }

    /// The pl.col("x") column references found anywhere in the file.
    pub fn columns(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let tokens = &self.tokens;
        for i in 0..tokens.len() {
            if tokens[i].kind != TokKind::Name || tokens[i].text != "pl" {
                continue;
            }
            if !tokens.get(i + 1).map(|t| t.is_op(".")).unwrap_or(false) {
                continue;
            }
            if !tokens
                .get(i + 2)
                .map(|t| t.kind == TokKind::Name && t.text == "col")
                .unwrap_or(false)
            {
                continue;
            }
            if !tokens.get(i + 3).map(|t| t.is_op("(")).unwrap_or(false) {
                continue;
            }
            if let Some(token) = tokens.get(i + 4) {
                if token.kind == TokKind::Str {
                    out.insert(token.text.clone());
                }
            }
        }
        out
    }

    /// The imports declared at module level.
    pub fn imports(&self) -> Vec<Import> {
        let mut out = Vec::new();
        for line in &self.lines {
            if line.indent != 0 {
                continue;
            }
            let tokens = &line.tokens;
            if tokens.is_empty() {
                continue;
            }
            if tokens[0].kind == TokKind::Keyword && tokens[0].text == "import" {
                for item in split_import_items(&tokens[1..]) {
                    out.push(Import {
                        module: item.0,
                        alias: item.1,
                        from_form: false,
                        line: line.line,
                    });
                }
            } else if tokens[0].kind == TokKind::Keyword && tokens[0].text == "from" {
                let module = tokens.get(1).map(|t| t.text.clone()).unwrap_or_default();
                out.push(Import {
                    module,
                    alias: None,
                    from_form: true,
                    line: line.line,
                });
            }
        }
        out
    }

    /// Every bare name that is called — foo(...).
    pub fn called_names(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let tokens = &self.tokens;
        for i in 0..tokens.len().saturating_sub(1) {
            if tokens[i].kind == TokKind::Name && tokens[i + 1].is_op("(") {
                out.insert(tokens[i].text.clone());
            }
        }
        out
    }

    /// Every attribute that is read — x.foo.
    pub fn attributes(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let tokens = &self.tokens;
        for i in 0..tokens.len().saturating_sub(1) {
            if tokens[i].is_op(".") && tokens[i + 1].kind == TokKind::Name {
                out.insert(tokens[i + 1].text.clone());
            }
        }
        out
    }

    /// The lines that carry an f-string — rejected by the safety gate.
    pub fn f_string_lines(&self) -> Vec<usize> {
        self.tokens
            .iter()
            .filter(|t| t.kind == TokKind::Str && t.text.starts_with('\u{1}'))
            .map(|t| t.line)
            .collect()
    }

    /// The line of a **module-level** declaration (`NAME = ...`).
    ///
    /// ★ The editor needs it: the static check's errors carry the line
    ///   they belong to, so the user can click and jump there (方案 §11.3).
    pub fn declaration_line(&self, name: &str) -> Option<usize> {
        self.lines
            .iter()
            .find(|line| {
                // ★ 声明可以带**类型标注**（~META: dict = {...}~）——
                //   所以「=」不一定是第二个 token。
                line.indent == 0
                    && line
                        .tokens
                        .first()
                        .map(|token| token.kind == TokKind::Name && token.text == name)
                        .unwrap_or(false)
                    && line.tokens.iter().any(|token| token.is_op("="))
            })
            .map(|line| line.line)
    }

    /// The line of the **first use** of a name (anywhere in the file).
    ///
    /// ★ 用它给安全闸门的错误定位（被禁的调用 / 属性出现在哪一行）。
    pub fn usage_line(&self, name: &str) -> Option<usize> {
        self.tokens
            .iter()
            .find(|token| token.kind == TokKind::Name && token.text == name)
            .map(|token| token.line)
    }
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    depth: usize,
    indents: Vec<usize>,
    out: Vec<Token>,
}

fn lex(source: &str) -> Result<Vec<Token>, String> {
    let mut lexer = Lexer {
        src: source.as_bytes(),
        pos: 0,
        line: 1,
        depth: 0,
        indents: vec![0],
        out: Vec::new(),
    };
    lexer.run()?;
    Ok(lexer.out)
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.src.get(self.pos + offset).copied()
    }

    fn push(&mut self, kind: TokKind, text: String) {
        self.out.push(Token {
            kind,
            text,
            line: self.line,
        });
    }

    fn run(&mut self) -> Result<(), String> {
        let mut at_line_start = true;
        loop {
            if at_line_start && self.depth == 0 {
                self.handle_indent();
                at_line_start = false;
                if self.skip_blank_and_comment() {
                    at_line_start = true;
                    continue;
                }
            }
            let Some(byte) = self.peek() else { break };
            match byte {
                b'\n' => {
                    self.line += 1;
                    self.pos += 1;
                    if self.depth == 0 {
                        self.push(TokKind::Newline, String::new());
                        at_line_start = true;
                    }
                }
                b'\r' => {
                    self.pos += 1;
                }
                b' ' | b'\t' => {
                    self.pos += 1;
                }
                b'#' => {
                    while let Some(c) = self.peek() {
                        if c == b'\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                b'"' | b'\'' => {
                    let (value, _line) = self.read_string()?;
                    self.push(TokKind::Str, value);
                }
                b'0'..=b'9' => {
                    let (text, is_float) = self.read_number()?;
                    self.push(
                        if is_float {
                            TokKind::Float
                        } else {
                            TokKind::Int
                        },
                        text,
                    );
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    if self.string_prefix_ahead() {
                        let (value, _line) = self.read_string()?;
                        self.push(TokKind::Str, value);
                    } else {
                        let start = self.pos;
                        while let Some(c) = self.peek() {
                            if c.is_ascii_alphanumeric() || c == b'_' {
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        let word = String::from_utf8_lossy(&self.src[start..self.pos]).to_string();
                        if KEYWORDS.contains(&word.as_str()) {
                            self.push(TokKind::Keyword, word);
                        } else {
                            self.push(TokKind::Name, word);
                        }
                    }
                }
                _ => {
                    let rest = &self.src[self.pos..];
                    let mut matched = None;
                    for op in MULTI_OPS {
                        if rest.starts_with(op.as_bytes()) {
                            matched = Some(op.to_string());
                            break;
                        }
                    }
                    if let Some(op) = matched {
                        self.pos += op.len();
                        self.track_depth(&op);
                        self.push(TokKind::Op, op);
                        continue;
                    }
                    let ch = rest[0] as char;
                    if SINGLE_OPS.contains(&ch) {
                        self.pos += 1;
                        let op = ch.to_string();
                        self.track_depth(&op);
                        self.push(TokKind::Op, op);
                    } else {
                        return Err(format!("第 {} 行出现无法识别的字符", self.line));
                    }
                }
            }
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.push(TokKind::Dedent, String::new());
        }
        if !self.out.is_empty() && self.out.last().map(|t| t.kind) != Some(TokKind::Newline) {
            self.push(TokKind::Newline, String::new());
        }
        Ok(())
    }

    fn track_depth(&mut self, op: &str) {
        match op {
            "(" | "[" | "{" => self.depth += 1,
            ")" | "]" | "}" => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }
    }

    /// Skip whitespace, then emit indent/dedent markers.
    fn handle_indent(&mut self) {
        let mut width = 0usize;
        loop {
            match self.peek() {
                Some(b' ') => {
                    width += 1;
                    self.pos += 1;
                }
                Some(b'\t') => {
                    width = (width / 8 + 1) * 8;
                    self.pos += 1;
                }
                Some(0x0c) => {
                    width = 0;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        let current = *self.indents.last().unwrap_or(&0);
        if width > current {
            self.indents.push(width);
            self.push(TokKind::Indent, String::new());
        } else if width < current {
            while self.indents.len() > 1 && *self.indents.last().unwrap_or(&0) > width {
                self.indents.pop();
                self.push(TokKind::Dedent, String::new());
            }
        }
    }

    /// Skip a blank line or a comment-only line. Returns true when the line
    /// produced nothing.
    fn skip_blank_and_comment(&mut self) -> bool {
        let save = self.pos;
        while matches!(self.peek(), Some(b' ') | Some(b'\t')) {
            self.pos += 1;
        }
        match self.peek() {
            None => false,
            Some(b'\n') | Some(b'\r') => false,
            Some(b'#') => {
                while let Some(c) = self.peek() {
                    if c == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
                true
            }
            Some(_) => {
                self.pos = save;
                false
            }
        }
    }

    /// Is the current identifier immediately followed by a quote?
    fn string_prefix_ahead(&self) -> bool {
        let mut i = self.pos;
        while let Some(c) = self.src.get(i).copied() {
            if c.is_ascii_alphanumeric() || c == b'_' {
                i += 1;
            } else {
                break;
            }
        }
        matches!(self.src.get(i), Some(b'"') | Some(b'\''))
    }

    fn read_number(&mut self) -> Result<(String, bool), String> {
        let start = self.pos;
        let mut is_float = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() || c == b'_' {
                self.pos += 1;
            } else if c == b'.' && !is_float {
                match self.peek_at(1) {
                    Some(d) if d.is_ascii_digit() => {
                        is_float = true;
                        self.pos += 1;
                    }
                    _ => break,
                }
            } else if (c == b'e' || c == b'E')
                && matches!(self.peek_at(1), Some(d) if d.is_ascii_digit() || d == b'+' || d == b'-')
            {
                is_float = true;
                self.pos += 2;
            } else {
                break;
            }
        }
        let raw = String::from_utf8_lossy(&self.src[start..self.pos]).to_string();
        let cleaned = raw.replace('_', "");
        if is_float {
            cleaned
                .parse::<f64>()
                .map_err(|e| format!("数字字面量不合法: {raw} ({e})"))?;
        } else {
            cleaned
                .parse::<i64>()
                .map_err(|e| format!("数字字面量不合法: {raw} ({e})"))?;
        }
        Ok((cleaned, is_float))
    }

    /// Read a string literal — the value is unescaped.
    ///
    /// f-strings are prefixed with a control character so the safety gate can
    /// spot them.
    fn read_string(&mut self) -> Result<(String, usize), String> {
        let start_line = self.line;
        let prefix_start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let prefix = String::from_utf8_lossy(&self.src[prefix_start..self.pos]).to_lowercase();
        let raw = prefix.contains('r');
        let is_fstring = prefix.contains('f');
        let quote = self.peek().ok_or_else(|| "字符串未闭合".to_string())?;
        let triple = self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote);
        self.pos += if triple { 3 } else { 1 };
        let mut value = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(format!("第 {start_line} 行的字符串未闭合"));
            };
            if c == b'\\' {
                self.pos += 1;
                let Some(esc) = self.peek() else {
                    return Err("字符串未闭合".to_string());
                };
                self.pos += 1;
                if raw {
                    value.push('\\');
                    value.push(esc as char);
                    continue;
                }
                match esc {
                    b'n' => value.push('\n'),
                    b't' => value.push('\t'),
                    b'r' => value.push('\r'),
                    b'0' => value.push('\0'),
                    b'\\' => value.push('\\'),
                    b'\'' => value.push('\''),
                    b'"' => value.push('"'),
                    b'x' => {
                        let hex = self.take_hex(2)?;
                        if let Some(ch) = char::from_u32(u32::from_str_radix(&hex, 16).unwrap_or(0))
                        {
                            value.push(ch);
                        }
                    }
                    b'u' => {
                        let hex = self.take_hex(4)?;
                        if let Some(ch) = char::from_u32(u32::from_str_radix(&hex, 16).unwrap_or(0))
                        {
                            value.push(ch);
                        }
                    }
                    other => {
                        value.push('\\');
                        value.push(other as char);
                    }
                }
                continue;
            }
            if c == quote {
                if triple {
                    if self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote) {
                        self.pos += 3;
                        break;
                    }
                    value.push('\'');
                    self.pos += 1;
                    continue;
                }
                self.pos += 1;
                break;
            }
            if c == b'\n' {
                self.line += 1;
                if !triple {
                    return Err(format!("第 {start_line} 行的字符串未闭合"));
                }
                value.push('\n');
                self.pos += 1;
                continue;
            }
            let start = self.pos;
            while let Some(b) = self.peek() {
                if b == b'\\' || b == quote || b == b'\n' {
                    break;
                }
                self.pos += 1;
            }
            value.push_str(&String::from_utf8_lossy(&self.src[start..self.pos]));
        }
        if is_fstring {
            value.insert(0, '\u{1}');
        }
        Ok((value, start_line))
    }

    fn take_hex(&mut self, count: usize) -> Result<String, String> {
        let mut out = String::new();
        for _ in 0..count {
            let Some(c) = self.peek() else {
                return Err("字符串转义不完整".to_string());
            };
            out.push(c as char);
            self.pos += 1;
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Logical lines
// ---------------------------------------------------------------------------

fn logical_lines(tokens: &[Token]) -> Vec<LogicalLine> {
    let mut lines = Vec::new();
    let mut current: Vec<Token> = Vec::new();
    let mut level = 0usize;
    let mut start_line = 0usize;
    for token in tokens {
        match token.kind {
            TokKind::Newline => {
                if !current.is_empty() {
                    lines.push(LogicalLine {
                        indent: level,
                        tokens: std::mem::take(&mut current),
                        line: start_line,
                    });
                }
            }
            TokKind::Indent => level += 1,
            TokKind::Dedent => level = level.saturating_sub(1),
            _ => {
                if current.is_empty() {
                    start_line = token.line;
                }
                current.push(token.clone());
            }
        }
    }
    if !current.is_empty() {
        lines.push(LogicalLine {
            indent: level,
            tokens: current,
            line: start_line,
        });
    }
    lines
}

// ---------------------------------------------------------------------------
// Statement splitting
// ---------------------------------------------------------------------------

/// NAME = value or NAME: type = value — returns the name and the value
/// tokens.
fn split_assignment(tokens: &[Token]) -> Option<(String, Vec<Token>)> {
    let first = tokens.first()?;
    if first.kind != TokKind::Name {
        return None;
    }
    let mut idx = 1usize;
    if tokens.get(idx).map(|t| t.is_op(":")).unwrap_or(false) {
        idx += 1;
        while idx < tokens.len() && !tokens[idx].is_op("=") {
            idx += 1;
        }
        if idx >= tokens.len() {
            return None;
        }
    }
    if !tokens.get(idx).map(|t| t.is_op("=")).unwrap_or(false) {
        return None;
    }
    idx += 1;
    if idx >= tokens.len() {
        return None;
    }
    Some((first.text.clone(), tokens[idx..].to_vec()))
}

/// def name(a, b) — returns the name and the parameter names.
fn split_def(tokens: &[Token]) -> Option<(String, Vec<String>)> {
    if tokens.first()?.kind != TokKind::Keyword || tokens[0].text != "def" {
        return None;
    }
    let name = tokens.get(1)?;
    if name.kind != TokKind::Name {
        return None;
    }
    if !tokens.get(2).map(|t| t.is_op("(")).unwrap_or(false) {
        return None;
    }
    let mut depth = 0usize;
    let mut params: Vec<String> = Vec::new();
    let mut current: Vec<Token> = Vec::new();
    for token in tokens.iter().skip(2) {
        if token.is_op("(") || token.is_op("[") || token.is_op("{") {
            depth += 1;
            if depth == 1 {
                continue;
            }
        } else if token.is_op(")") || token.is_op("]") || token.is_op("}") {
            depth -= 1;
            if depth == 0 {
                push_param(&mut params, &current);
                break;
            }
        }
        if depth == 1 && token.is_op(",") {
            push_param(&mut params, &current);
            current.clear();
            continue;
        }
        if depth == 1 {
            current.push(token.clone());
        }
    }
    Some((name.text.clone(), params))
}

/// One parameter group — the name is the first identifier; the rest is the
/// annotation or the default value, which the loader does not need.
fn push_param(params: &mut Vec<String>, group: &[Token]) {
    let Some(name) = group.iter().find(|t| t.kind == TokKind::Name) else {
        return;
    };
    let name = name.text.clone();
    if name.is_empty() || name == "self" {
        return;
    }
    params.push(name);
}

/// import a, b as c — the items after the keyword.
fn split_import_items(tokens: &[Token]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut module = String::new();
    let mut alias = None;
    let mut expect_alias = false;
    for token in tokens {
        if token.kind == TokKind::Keyword && token.text == "as" {
            expect_alias = true;
            continue;
        }
        if token.is_op(",") {
            if !module.is_empty() {
                out.push((std::mem::take(&mut module), alias.take()));
            }
            expect_alias = false;
            continue;
        }
        if expect_alias {
            alias = Some(token.text.clone());
            expect_alias = false;
            continue;
        }
        if token.kind == TokKind::Name || token.kind == TokKind::Keyword {
            module.push_str(&token.text);
        }
    }
    if !module.is_empty() {
        out.push((module, alias));
    }
    out
}

// ---------------------------------------------------------------------------
// Literal parser
// ---------------------------------------------------------------------------

/// Parse a Python literal from a token slice.
pub fn parse_literal(tokens: &[Token]) -> Result<Value, String> {
    let mut cursor = 0usize;
    let value = parse_value(tokens, &mut cursor)?;
    if cursor != tokens.len() {
        return Err("字面量之后还有多余的内容".to_string());
    }
    Ok(value)
}

fn parse_value(tokens: &[Token], cursor: &mut usize) -> Result<Value, String> {
    let Some(token) = tokens.get(*cursor) else {
        return Err("字面量缺失".to_string());
    };
    match token.kind {
        TokKind::Str => {
            *cursor += 1;
            Ok(Value::String(token.text.clone()))
        }
        TokKind::Int => {
            *cursor += 1;
            let n: i64 = token
                .text
                .parse()
                .map_err(|_| format!("整数不合法: {}", token.text))?;
            Ok(Value::Number(n.into()))
        }
        TokKind::Float => {
            *cursor += 1;
            let n: f64 = token
                .text
                .parse()
                .map_err(|_| format!("浮点数不合法: {}", token.text))?;
            Ok(Number::from_f64(n)
                .map(Value::Number)
                .unwrap_or(Value::Null))
        }
        TokKind::Keyword => match token.text.as_str() {
            "True" => {
                *cursor += 1;
                Ok(Value::Bool(true))
            }
            "False" => {
                *cursor += 1;
                Ok(Value::Bool(false))
            }
            "None" => {
                *cursor += 1;
                Ok(Value::Null)
            }
            _ => Err(format!("不是字面量: {}", token.text)),
        },
        TokKind::Op if token.text == "-" || token.text == "+" => {
            let sign = if token.text == "-" { -1.0 } else { 1.0 };
            *cursor += 1;
            let inner = parse_value(tokens, cursor)?;
            match inner {
                Value::Number(n) => {
                    let f = n.as_f64().unwrap_or(0.0) * sign;
                    Ok(Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null))
                }
                other => Err(format!("不能对这个值取反号: {other}")),
            }
        }
        TokKind::Op if token.text == "{" => parse_dict_or_set(tokens, cursor),
        TokKind::Op if token.text == "[" => {
            *cursor += 1;
            let mut items = Vec::new();
            loop {
                if tokens.get(*cursor).map(|t| t.is_op("]")).unwrap_or(false) {
                    *cursor += 1;
                    break;
                }
                items.push(parse_value(tokens, cursor)?);
                if tokens.get(*cursor).map(|t| t.is_op(",")).unwrap_or(false) {
                    *cursor += 1;
                    continue;
                }
                if tokens.get(*cursor).map(|t| t.is_op("]")).unwrap_or(false) {
                    *cursor += 1;
                    break;
                }
                return Err("列表字面量结构不合法".to_string());
            }
            Ok(Value::Array(items))
        }
        TokKind::Op if token.text == "(" => {
            *cursor += 1;
            let mut items = Vec::new();
            let mut is_tuple = false;
            loop {
                if tokens.get(*cursor).map(|t| t.is_op(")")).unwrap_or(false) {
                    *cursor += 1;
                    break;
                }
                items.push(parse_value(tokens, cursor)?);
                if tokens.get(*cursor).map(|t| t.is_op(",")).unwrap_or(false) {
                    is_tuple = true;
                    *cursor += 1;
                    continue;
                }
                if tokens.get(*cursor).map(|t| t.is_op(")")).unwrap_or(false) {
                    *cursor += 1;
                    break;
                }
                return Err("元组字面量结构不合法".to_string());
            }
            if is_tuple || items.len() != 1 {
                Ok(Value::Array(items))
            } else {
                Ok(items.into_iter().next().unwrap_or(Value::Null))
            }
        }
        _ => Err(format!("不是字面量: {}", token.text)),
    }
}

fn parse_dict_or_set(tokens: &[Token], cursor: &mut usize) -> Result<Value, String> {
    *cursor += 1;
    let mut map = Map::new();
    let mut items: Vec<Value> = Vec::new();
    let mut is_set = false;
    loop {
        if tokens.get(*cursor).map(|t| t.is_op("}")).unwrap_or(false) {
            *cursor += 1;
            break;
        }
        let key = parse_value(tokens, cursor)?;
        if tokens.get(*cursor).map(|t| t.is_op(":")).unwrap_or(false) {
            *cursor += 1;
            let value = parse_value(tokens, cursor)?;
            let key_text = match &key {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            map.insert(key_text, value);
        } else {
            is_set = true;
            items.push(key);
        }
        if tokens.get(*cursor).map(|t| t.is_op(",")).unwrap_or(false) {
            *cursor += 1;
            continue;
        }
        if tokens.get(*cursor).map(|t| t.is_op("}")).unwrap_or(false) {
            *cursor += 1;
            break;
        }
        return Err("字典 / 集合字面量结构不合法".to_string());
    }
    if is_set {
        Ok(Value::Array(items))
    } else {
        Ok(Value::Object(map))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lexer_reads_strings_comments_and_indentation() {
        let source = r#""""Doc."""
import polars as pl

META = {
    'id': 'demo',   # trailing comment
    "name": "演示",
}
"#;
        let module = PyModule::parse(source).expect("parse");
        let constants = module.constants();
        let meta = constants.get("META").expect("META");
        assert_eq!(meta["id"], "demo");
        assert_eq!(meta["name"], "演示");
        assert!(!meta.as_object().unwrap().contains_key("tags"));
    }

    #[test]
    fn an_annotated_assignment_is_a_declaration() {
        let module = PyModule::parse("META: dict = {\"id\": \"x\"}\n").expect("parse");
        assert_eq!(module.constants().get("META").unwrap()["id"], "x");
    }

    #[test]
    fn a_non_literal_assignment_is_not_a_declaration() {
        let module = PyModule::parse("META = build_meta()\n").expect("parse");
        assert!(module.constants().is_empty());
    }

    #[test]
    fn functions_and_their_parameters_are_found() {
        let module = PyModule::parse(
            "def filter(df: pl.DataFrame, params: dict) -> pl.Expr:\n    return df\n\n\
             def filter_exit(df, params):\n    return None\n",
        )
        .expect("parse");
        let functions = module.functions();
        assert_eq!(functions.get("filter").unwrap(), &["df", "params"]);
        assert_eq!(functions.get("filter_exit").unwrap(), &["df", "params"]);
    }

    #[test]
    fn column_references_are_collected() {
        let module = PyModule::parse(
            "def filter(df, params):\n    return (pl.col(\"close\") > pl.col('ma20')) & (pl.col(\"vol\") > 1)\n",
        )
        .expect("parse");
        let columns = module.columns();
        assert!(columns.contains("close"));
        assert!(columns.contains("ma20"));
        assert!(columns.contains("vol"));
        assert_eq!(columns.len(), 3);
    }

    #[test]
    fn imports_are_listed() {
        let module = PyModule::parse("import polars as pl\nimport os\n").expect("parse");
        let imports = module.imports();
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].module, "polars");
        assert_eq!(imports[0].alias.as_deref(), Some("pl"));
        assert_eq!(imports[1].module, "os");
        assert!(imports[1].alias.is_none());
    }

    #[test]
    fn a_triple_quoted_string_may_span_lines() {
        let module =
            PyModule::parse("RULES = \"\"\"\n1. first\n2. second\n\"\"\"\n").expect("parse");
        let constants = module.constants();
        let rules = constants.get("RULES").unwrap();
        assert!(rules.as_str().unwrap().contains("first"));
    }

    #[test]
    fn sets_and_tuples_parse() {
        let module =
            PyModule::parse("REQUIRED_FEATURES = {\"close\", \"volume\"}\nPAIR = (\"a\", \"b\")\n")
                .expect("parse");
        let constants = module.constants();
        assert_eq!(
            constants.get("REQUIRED_FEATURES").unwrap(),
            &serde_json::json!(["close", "volume"])
        );
        assert_eq!(
            constants.get("PAIR").unwrap(),
            &serde_json::json!(["a", "b"])
        );
    }

    #[test]
    fn negative_numbers_parse() {
        let module = PyModule::parse("STOP_LOSS = -0.05\n").expect("parse");
        assert_eq!(
            module.constants().get("STOP_LOSS").unwrap(),
            &serde_json::json!(-0.05)
        );
    }

    #[test]
    fn an_unterminated_string_is_an_error() {
        assert!(PyModule::parse("META = {\"id\": \"oops\n").is_err());
    }

    #[test]
    fn called_names_and_attributes_are_collected() {
        let module =
            PyModule::parse("def filter(df, params):\n    return df.sort(\"date\").to_frame()\n")
                .expect("parse");
        assert!(module.called_names().contains("sort"));
        assert!(module.attributes().contains("to_frame"));
    }

    #[test]
    fn a_comment_only_line_produces_no_tokens() {
        let module = PyModule::parse("# just a comment\nA = 1\n").expect("parse");
        assert_eq!(module.constants().get("A").unwrap(), &serde_json::json!(1));
        assert_eq!(module.lines.len(), 1);
    }
}
