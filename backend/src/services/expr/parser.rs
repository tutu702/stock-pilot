//! 表达式解析器 —— Polars 风味子集：tokenizer + 递归下降 → AST（方案 §6.4.2）。
//!
//! **纯函数、零 IO、零 async** —— 它是本方案唯一需要「新算法」的地方。
//!
//! 语法（EBNF 见 §6.4.2）：
//!
//! ```text
//! expr     := or_expr
//! or_expr  := and_expr (("or" | "|") and_expr)*
//! and_expr := cmp_expr (("and" | "&") cmp_expr)*
//! cmp_expr := add_expr ((">" | ">=" | "<" | "<=" | "==" | "!=") add_expr)*
//! add_expr := mul_expr (("+"|"-") mul_expr)*
//! mul_expr := unary (("*"|"/") unary)*
//! unary    := ("-"|"not"|"~")? primary
//! primary  := number | string | col_ref | call | method | "(" expr ")"
//! ```
//!
//! ★ 布尔用 `&` / `|` / `~`（Polars 风格），`and` / `or` / `not` 是同义词。

use super::errors::{ExprError, ExprErrorCode};

/// token 数上限（E007）。
pub const MAX_TOKENS: usize = 200;
/// 嵌套深度上限（E006）。
pub const MAX_DEPTH: usize = 12;

/// 二元运算符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Gt,
    Gte,
    Lt,
    Lte,
    Eq,
    Ne,
    And,
    Or,
}

/// 一元运算符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

/// 调用参数。
#[derive(Debug, Clone, PartialEq)]
pub enum Arg {
    Positional(Ast),
    Named(String, Ast),
}

/// 表达式 AST。
#[derive(Debug, Clone, PartialEq)]
pub enum Ast {
    Number {
        value: f64,
        pos: usize,
    },
    Str {
        value: String,
        pos: usize,
    },
    Bool {
        value: bool,
        pos: usize,
    },
    /// 列引用 —— `close` 或 `pl.col("close")`。
    Column {
        name: String,
        pos: usize,
    },
    /// 函数调用 —— `rolling_mean(close, 20)` / `pl.col("close")`。
    Call {
        name: String,
        args: Vec<Arg>,
        pos: usize,
    },
    /// 方法调用 —— `close.rolling_mean(20)`。
    Method {
        receiver: Box<Ast>,
        name: String,
        args: Vec<Arg>,
        pos: usize,
    },
    Binary {
        op: BinOp,
        left: Box<Ast>,
        right: Box<Ast>,
        pos: usize,
    },
    Unary {
        op: UnOp,
        operand: Box<Ast>,
        pos: usize,
    },
    /// 条件分支 —— `when(c, a, b)` 或 `when(c).then(a).otherwise(b)`。
    When {
        cond: Box<Ast>,
        then: Box<Ast>,
        otherwise: Box<Ast>,
        pos: usize,
    },
}

impl Ast {
    /// The byte offset of the node in the source text.
    pub fn position(&self) -> usize {
        match self {
            Self::Number { pos, .. }
            | Self::Str { pos, .. }
            | Self::Bool { pos, .. }
            | Self::Column { pos, .. }
            | Self::Call { pos, .. }
            | Self::Method { pos, .. }
            | Self::Binary { pos, .. }
            | Self::Unary { pos, .. }
            | Self::When { pos, .. } => *pos,
        }
    }
}

// ---------------------------------------------------------------------------
// Tokenizer
// ---------------------------------------------------------------------------

/// 一个 token。
#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Number(f64),
    Str(String),
    Ident(String),
    /// 标点与运算符。
    Op(&'static str),
    End,
}

/// token 及其位置。
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: Tok,
    /// 字节偏移。
    pub pos: usize,
    /// 字节长度。
    pub len: usize,
}

/// 全部运算符（长的在前，tokenizer 用最长匹配）。
const OPERATORS: &[&str] = &[
    ">=", "<=", "==", "!=", "&&", "||", "(", ")", ",", ".", "+", "-", "*", "/", ">", "<", "&", "|",
    "~", "=",
];

/// 把文本切成 token。
pub fn tokenize(text: &str) -> Result<Vec<Token>, ExprError> {
    let bytes = text.as_bytes();
    let mut out: Vec<Token> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // 数字。
        if c.is_ascii_digit()
            || (c == '.' && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit())
        {
            let start = i;
            while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                    i += 1;
                }
            }
            if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                i += 1;
                if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                    i += 1;
                }
                while i < bytes.len() && (bytes[i] as char).is_ascii_digit() {
                    i += 1;
                }
            }
            let raw = &text[start..i];
            let value = raw.parse::<f64>().map_err(|_| {
                ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    format!("数字常量不合法: {raw}"),
                    start,
                    raw.len(),
                )
            })?;
            out.push(Token {
                kind: Tok::Number(value),
                pos: start,
                len: raw.len(),
            });
            continue;
        }
        // 字符串（双引号或单引号）。
        if c == '"' || c == '\'' {
            let quote = c;
            let start = i;
            i += 1;
            let mut value = String::new();
            let mut closed = false;
            while i < bytes.len() {
                let ch = bytes[i] as char;
                if ch == '\\' && i + 1 < bytes.len() {
                    let esc = bytes[i + 1] as char;
                    value.push(match esc {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
                    i += 2;
                    continue;
                }
                if ch == quote {
                    i += 1;
                    closed = true;
                    break;
                }
                value.push(ch);
                i += 1;
            }
            if !closed {
                return Err(ExprError::with_message(
                    ExprErrorCode::SyntaxError,
                    "字符串没有闭合",
                    start,
                    1,
                ));
            }
            out.push(Token {
                kind: Tok::Str(value),
                pos: start,
                len: i - start,
            });
            continue;
        }
        // 标识符（含 `$name` 占位符 —— 留给编译器报 E016）。
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < bytes.len()
                && ((bytes[i] as char).is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || bytes[i] == b'$')
            {
                i += 1;
            }
            let raw = &text[start..i];
            out.push(Token {
                kind: Tok::Ident(raw.to_string()),
                pos: start,
                len: raw.len(),
            });
            continue;
        }
        // 运算符。
        let rest = &text[i..];
        let mut matched = None;
        for op in OPERATORS {
            if rest.starts_with(op) {
                matched = Some(*op);
                break;
            }
        }
        match matched {
            Some(op) => {
                out.push(Token {
                    kind: Tok::Op(op),
                    pos: i,
                    len: op.len(),
                });
                i += op.len();
            }
            None => {
                return Err(ExprError::with_message(
                    ExprErrorCode::SyntaxError,
                    format!("无法识别的字符: {c}"),
                    i,
                    1,
                ));
            }
        }
    }

    if out.len() > MAX_TOKENS {
        return Err(ExprError::with_message(
            ExprErrorCode::TooManyTokens,
            format!("token 数 {} 超过上限 {MAX_TOKENS}", out.len()),
            0,
            0,
        ));
    }

    out.push(Token {
        kind: Tok::End,
        pos: text.len(),
        len: 0,
    });
    Ok(out)
}

// ---------------------------------------------------------------------------
// Recursive descent
// ---------------------------------------------------------------------------

/// 递归下降解析器。
struct Parser<'a> {
    tokens: &'a [Token],
    idx: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            idx: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.idx]
    }

    fn advance(&mut self) -> Token {
        let t = self.tokens[self.idx].clone();
        if self.idx + 1 < self.tokens.len() {
            self.idx += 1;
        }
        t
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if let Tok::Op(o) = self.peek().kind {
            if o == op {
                self.advance();
                return true;
            }
        }
        false
    }

    fn peek_op(&self, op: &str) -> bool {
        matches!(&self.peek().kind, Tok::Op(o) if *o == op)
    }

    /// 当前的标识符文本（如果是指令牌）。
    fn peek_ident(&self) -> Option<&str> {
        match &self.peek().kind {
            Tok::Ident(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn err(&self, code: ExprErrorCode) -> ExprError {
        let t = self.peek();
        ExprError::new(code, t.pos, t.len.max(1))
    }

    fn enter(&mut self) -> Result<(), ExprError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(ExprError::with_message(
                ExprErrorCode::DepthExceeded,
                format!("嵌套层级超过上限 {MAX_DEPTH}"),
                self.peek().pos,
                self.peek().len.max(1),
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// expr := or_expr
    fn parse_expr(&mut self) -> Result<Ast, ExprError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_and()?;
        loop {
            let is_or = self.peek_op("|") || matches!(self.peek_ident(), Some("or"));
            if !is_or {
                return Ok(left);
            }
            let pos = self.peek().pos;
            self.advance();
            let right = self.parse_and()?;
            left = Ast::Binary {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
    }

    fn parse_and(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_cmp()?;
        loop {
            let is_and = self.peek_op("&") || matches!(self.peek_ident(), Some("and"));
            if !is_and {
                return Ok(left);
            }
            let pos = self.peek().pos;
            self.advance();
            let right = self.parse_cmp()?;
            left = Ast::Binary {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
    }

    fn parse_cmp(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_add()?;
        loop {
            let op = match &self.peek().kind {
                Tok::Op(o) => match *o {
                    ">" => BinOp::Gt,
                    ">=" => BinOp::Gte,
                    "<" => BinOp::Lt,
                    "<=" => BinOp::Lte,
                    "==" => BinOp::Eq,
                    "!=" => BinOp::Ne,
                    _ => return Ok(left),
                },
                _ => return Ok(left),
            };
            let pos = self.peek().pos;
            self.advance();
            let right = self.parse_add()?;
            left = Ast::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
    }

    fn parse_add(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_mul()?;
        loop {
            let op = if self.peek_op("+") {
                BinOp::Add
            } else if self.peek_op("-") {
                BinOp::Sub
            } else {
                return Ok(left);
            };
            let pos = self.peek().pos;
            self.advance();
            let right = self.parse_mul()?;
            left = Ast::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
    }

    fn parse_mul(&mut self) -> Result<Ast, ExprError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = if self.peek_op("*") {
                BinOp::Mul
            } else if self.peek_op("/") {
                BinOp::Div
            } else {
                return Ok(left);
            };
            let pos = self.peek().pos;
            self.advance();
            let right = self.parse_unary()?;
            left = Ast::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                pos,
            };
        }
    }

    fn parse_unary(&mut self) -> Result<Ast, ExprError> {
        self.enter()?;
        let result = self.parse_unary_inner();
        self.leave();
        result
    }

    fn parse_unary_inner(&mut self) -> Result<Ast, ExprError> {
        let op = if self.peek_op("-") {
            Some(UnOp::Neg)
        } else if self.peek_op("~") {
            Some(UnOp::BitNot)
        } else if matches!(self.peek_ident(), Some("not")) {
            Some(UnOp::Not)
        } else {
            None
        };
        if let Some(op) = op {
            let pos = self.peek().pos;
            self.advance();
            let operand = self.parse_unary()?;
            return Ok(Ast::Unary {
                op,
                operand: Box::new(operand),
                pos,
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Ast, ExprError> {
        let token = self.peek().clone();
        match token.kind {
            Tok::Number(value) => {
                self.advance();
                Ok(Ast::Number {
                    value,
                    pos: token.pos,
                })
            }
            Tok::Str(value) => {
                self.advance();
                Ok(Ast::Str {
                    value,
                    pos: token.pos,
                })
            }
            Tok::Ident(name) => {
                // true / false 是布尔字面量。
                if name == "true" || name == "false" {
                    self.advance();
                    return Ok(Ast::Bool {
                        value: name == "true",
                        pos: token.pos,
                    });
                }
                // 函数调用或裸标识符（列引用）。
                if self.tokens[self.idx + 1].kind == Tok::Op("(") {
                    self.advance();
                    return self.parse_call(name, token.pos);
                }
                self.advance();
                let column = Ast::Column {
                    name,
                    pos: token.pos,
                };
                // `pl.col("x")` —— 标识符后面跟 '.' 时走方法链。
                if self.peek_op(".") {
                    return self.parse_methods(column);
                }
                Ok(column)
            }
            Tok::Op("(") => {
                self.advance();
                let inner = self.parse_expr()?;
                if !self.eat_op(")") {
                    return Err(self.err(ExprErrorCode::SyntaxError));
                }
                Ok(inner)
            }
            _ => Err(self.err(ExprErrorCode::SyntaxError)),
        }
    }

    /// 函数调用 —— `name(args)`，也覆盖 `pl.col("x")` 的写法。
    fn parse_call(&mut self, name: String, pos: usize) -> Result<Ast, ExprError> {
        self.advance(); // `(`
        let mut args: Vec<Arg> = Vec::new();
        if !self.peek_op(")") {
            loop {
                // 命名参数：`name = expr`。
                if let (Tok::Ident(key), Tok::Op("=")) =
                    (&self.peek().kind, &self.tokens[self.idx + 1].kind)
                {
                    let key = key.clone();
                    self.advance();
                    self.advance();
                    let value = self.parse_expr()?;
                    args.push(Arg::Named(key, value));
                } else {
                    let value = self.parse_expr()?;
                    args.push(Arg::Positional(value));
                }
                if self.eat_op(",") {
                    continue;
                }
                break;
            }
        }
        if !self.eat_op(")") {
            return Err(self.err(ExprErrorCode::SyntaxError));
        }

        // `pl.col("x")` → 列引用。
        if name == "pl.col" {
            let Some(Arg::Positional(Ast::Str { value, .. })) = args.first() else {
                return Err(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    "pl.col() 需要一个字符串参数",
                    pos,
                    6,
                ));
            };
            return Ok(Ast::Column {
                name: value.clone(),
                pos,
            });
        }

        // `when(cond, a, b)` —— 三参数写法。
        if name == "when" && args.len() == 3 {
            let Some(Arg::Positional(cond)) = args.first() else {
                return Err(self.err(ExprErrorCode::SyntaxError));
            };
            let Some(Arg::Positional(then)) = args.get(1) else {
                return Err(self.err(ExprErrorCode::SyntaxError));
            };
            let Some(Arg::Positional(otherwise)) = args.get(2) else {
                return Err(self.err(ExprErrorCode::SyntaxError));
            };
            return Ok(Ast::When {
                cond: Box::new(cond.clone()),
                then: Box::new(then.clone()),
                otherwise: Box::new(otherwise.clone()),
                pos,
            });
        }

        // `when(cond).then(a).otherwise(b)` —— 链式写法。
        if name == "when" && args.len() == 1 {
            if let Some(when) = self.parse_when_chain(&args, pos)? {
                return Ok(when);
            }
        }

        let call = Ast::Call { name, args, pos };
        self.parse_methods(call)
    }

    /// 解析 `when(cond).then(a).otherwise(b)`。
    ///
    /// 不是这个形状就返回 `None`（调用方按普通调用处理）。
    fn parse_when_chain(&mut self, args: &[Arg], pos: usize) -> Result<Option<Ast>, ExprError> {
        if !self.peek_op(".") {
            return Ok(None);
        }
        let save = self.idx;
        self.advance();
        if self.peek_ident() != Some("then") {
            self.idx = save;
            return Ok(None);
        }
        self.advance();
        if !self.eat_op("(") {
            self.idx = save;
            return Ok(None);
        }
        let then_args = self.parse_call_args()?;
        if !self.eat_op(")") {
            return Err(self.err(ExprErrorCode::SyntaxError));
        }
        if !self.eat_op(".") {
            self.idx = save;
            return Ok(None);
        }
        if self.peek_ident() != Some("otherwise") {
            self.idx = save;
            return Ok(None);
        }
        self.advance();
        if !self.eat_op("(") {
            self.idx = save;
            return Ok(None);
        }
        let else_args = self.parse_call_args()?;
        if !self.eat_op(")") {
            return Err(self.err(ExprErrorCode::SyntaxError));
        }
        let Some(Arg::Positional(cond)) = args.first() else {
            return Err(self.err(ExprErrorCode::SyntaxError));
        };
        let Some(Arg::Positional(then)) = then_args.first() else {
            return Err(self.err(ExprErrorCode::SyntaxError));
        };
        let Some(Arg::Positional(otherwise)) = else_args.first() else {
            return Err(self.err(ExprErrorCode::SyntaxError));
        };
        Ok(Some(Ast::When {
            cond: Box::new(cond.clone()),
            then: Box::new(then.clone()),
            otherwise: Box::new(otherwise.clone()),
            pos,
        }))
    }

    /// 解析调用参数（逗号分隔，末尾可无逗号）。
    fn parse_call_args(&mut self) -> Result<Vec<Arg>, ExprError> {
        let mut args: Vec<Arg> = Vec::new();
        if self.peek_op(")") {
            return Ok(args);
        }
        loop {
            args.push(Arg::Positional(self.parse_expr()?));
            if self.eat_op(",") {
                continue;
            }
            break;
        }
        Ok(args)
    }

    /// 方法链 —— `primary.method(args).method2(args)`。
    fn parse_methods(&mut self, mut node: Ast) -> Result<Ast, ExprError> {
        while self.peek_op(".") {
            let dot = self.peek().pos;
            self.advance();
            let Some(name) = self.peek_ident().map(|s| s.to_string()) else {
                return Err(self.err(ExprErrorCode::SyntaxError));
            };
            let name_pos = self.peek().pos;
            self.advance();
            if !self.eat_op("(") {
                return Err(self.err(ExprErrorCode::SyntaxError));
            }
            let mut args: Vec<Arg> = Vec::new();
            if !self.peek_op(")") {
                loop {
                    args.push(Arg::Positional(self.parse_expr()?));
                    if self.eat_op(",") {
                        continue;
                    }
                    break;
                }
            }
            if !self.eat_op(")") {
                return Err(self.err(ExprErrorCode::SyntaxError));
            }
            // `pl.col("x")` —— 列引用。
            if name == "col" {
                if let Ast::Column { name: recv, .. } = &node {
                    if recv == "pl" {
                        let Some(Arg::Positional(Ast::Str { value, .. })) = args.first() else {
                            return Err(ExprError::with_message(
                                ExprErrorCode::InvalidArgument,
                                "pl.col() 需要一个字符串参数",
                                name_pos,
                                3,
                            ));
                        };
                        node = Ast::Column {
                            name: value.clone(),
                            pos: name_pos,
                        };
                        continue;
                    }
                }
            }
            node = Ast::Method {
                receiver: Box::new(node),
                name,
                args,
                pos: if name_pos > dot { name_pos } else { dot },
            };
        }
        Ok(node)
    }
}

/// 解析一段表达式文本。
///
/// 失败时返回 `Err(ExprError)`（**不 panic**）。
pub fn parse(text: &str) -> Result<Ast, ExprError> {
    let tokens = tokenize(text)?;
    let mut parser = Parser::new(&tokens);
    let ast = parser.parse_expr()?;
    if !matches!(parser.peek().kind, Tok::End) {
        return Err(ExprError::with_message(
            ExprErrorCode::SyntaxError,
            "表达式后面还有多余的 token",
            parser.peek().pos,
            parser.peek().len.max(1),
        ));
    }
    Ok(ast)
}

// ---------------------------------------------------------------------------
// 参数替换（§6.4.4）
// ---------------------------------------------------------------------------

/// 参数替换的结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Substitution {
    /// 替换后的文本。
    pub text: String,
    /// 没解析出来的占位符（名字 + 位置）—— 编译期报 E016。
    pub unresolved: Vec<(String, usize)>,
}

/// 把 `$name` 换成数值。
///
/// ★ **词法感知**：字符串字面量里的 `$name` **不替换** ——
///   `pl.col("$name")` 是一个叫 `$name` 的列，不是参数。
pub fn substitute_params(
    text: &str,
    params: &std::collections::BTreeMap<String, f64>,
) -> Substitution {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut unresolved: Vec<(String, usize)> = Vec::new();
    let mut i = 0usize;
    // 当前是否在字符串里，以及用的哪种引号。
    let mut quote: Option<char> = None;

    while i < bytes.len() {
        let c = bytes[i] as char;

        // 字符串字面量：原样拷贝。
        if let Some(q) = quote {
            out.push(c);
            if c == '\\' && i + 1 < bytes.len() {
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }

        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }

        if c == '$' {
            let start = i;
            let mut j = i + 1;
            while j < bytes.len()
                && ((bytes[j] as char).is_ascii_alphanumeric() || bytes[j] == b'_')
            {
                j += 1;
            }
            let name = &text[start..j];
            if name.len() == 1 {
                // 单独的 `$` —— 不是占位符。
                out.push(c);
                i += 1;
                continue;
            }
            match params.get(&name[1..]) {
                Some(value) => {
                    let rendered = format_number(*value);
                    out.push_str(&rendered);
                }
                None => {
                    unresolved.push((name.to_string(), start));
                    out.push_str(name);
                }
            }
            i = j;
            continue;
        }

        out.push(c);
        i += 1;
    }

    Substitution {
        text: out,
        unresolved,
    }
}

/// 数字的文本形态 —— 整数不带小数点。
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.is_finite() && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::expr::errors::ExprErrorCode;

    fn ok(text: &str) -> Ast {
        parse(text).unwrap_or_else(|e| panic!("{text} 解析失败: {e}"))
    }

    #[test]
    fn every_supported_construct_parses() {
        // 字面量
        assert!(matches!(ok("1"), Ast::Number { .. }));
        assert!(matches!(ok("1.5"), Ast::Number { .. }));
        assert!(matches!(ok("1e3"), Ast::Number { .. }));
        assert!(matches!(ok("true"), Ast::Bool { .. }));
        assert!(matches!(ok("\"abc\""), Ast::Str { .. }));
        // 列引用
        assert!(matches!(ok("close"), Ast::Column { .. }));
        assert!(matches!(ok("pl.col(\"close\")"), Ast::Column { .. }));
        // 函数与方法
        assert!(matches!(ok("rolling_mean(close, 20)"), Ast::Call { .. }));
        assert!(matches!(ok("close.rolling_mean(20)"), Ast::Method { .. }));
        // 括号
        assert!(matches!(ok("(close + 1)"), Ast::Binary { .. }));
        // 二元运算（每个运算符一条）
        for (text, op) in [
            ("a + b", BinOp::Add),
            ("a - b", BinOp::Sub),
            ("a * b", BinOp::Mul),
            ("a / b", BinOp::Div),
            ("a > b", BinOp::Gt),
            ("a >= b", BinOp::Gte),
            ("a < b", BinOp::Lt),
            ("a <= b", BinOp::Lte),
            ("a == b", BinOp::Eq),
            ("a != b", BinOp::Ne),
            ("a & b", BinOp::And),
            ("a | b", BinOp::Or),
            ("a and b", BinOp::And),
            ("a or b", BinOp::Or),
        ] {
            match ok(text) {
                Ast::Binary { op: got, .. } => assert_eq!(got, op, "{text}"),
                other => panic!("{text} 解析成了 {other:?}"),
            }
        }
        // 一元运算
        for (text, op) in [
            ("-a", UnOp::Neg),
            ("not a", UnOp::Not),
            ("~a", UnOp::BitNot),
        ] {
            match ok(text) {
                Ast::Unary { op: got, .. } => assert_eq!(got, op, "{text}"),
                other => panic!("{text} 解析成了 {other:?}"),
            }
        }
        // when 的两种写法
        assert!(matches!(ok("when(a, b, c)"), Ast::When { .. }));
        assert!(matches!(
            ok("when(a).then(b).otherwise(c)"),
            Ast::When { .. }
        ));
    }

    #[test]
    fn operator_precedence_follows_the_grammar() {
        // `a + b * c` → a + (b * c)
        match ok("a + b * c") {
            Ast::Binary { op, right, .. } => {
                assert_eq!(op, BinOp::Add);
                assert!(matches!(*right, Ast::Binary { op: BinOp::Mul, .. }));
            }
            other => panic!("解析成了 {other:?}"),
        }
        // `a & b | c` → (a & b) | c
        match ok("a & b | c") {
            Ast::Binary { op, left, .. } => {
                assert_eq!(op, BinOp::Or);
                assert!(matches!(*left, Ast::Binary { op: BinOp::And, .. }));
            }
            other => panic!("解析成了 {other:?}"),
        }
    }

    #[test]
    fn a_syntax_error_reports_its_position() {
        let err = parse("close +").unwrap_err();
        assert_eq!(err.code, ExprErrorCode::SyntaxError);
        // 位置指向出错的 token（末尾）。
        assert!(err.position >= 6, "position was {}", err.position);
        // 未闭合的括号也是语法错误。
        assert_eq!(
            parse("rolling_mean(close, 20").unwrap_err().code,
            ExprErrorCode::SyntaxError
        );
        // 无法识别的字符。
        assert_eq!(
            parse("close # 20").unwrap_err().code,
            ExprErrorCode::SyntaxError
        );
    }

    #[test]
    fn too_many_tokens_is_rejected() {
        let text = (0..300)
            .map(|i| format!("c{i}"))
            .collect::<Vec<_>>()
            .join(" + ");
        let err = parse(&text).unwrap_err();
        assert_eq!(err.code, ExprErrorCode::TooManyTokens);
    }

    #[test]
    fn too_deep_nesting_is_rejected() {
        let text = "(".repeat(20) + "close" + &")".repeat(20);
        let err = parse(&text).unwrap_err();
        assert_eq!(err.code, ExprErrorCode::DepthExceeded);
    }

    #[test]
    fn the_substitution_is_lexically_aware() {
        let mut params = std::collections::BTreeMap::new();
        params.insert("n".to_string(), 20.0);
        let sub = substitute_params("rolling_mean(close, $n)", &params);
        assert_eq!(sub.text, "rolling_mean(close, 20)");
        assert!(sub.unresolved.is_empty());

        // 字符串里的 $name **不替换**。
        let sub = substitute_params("pl.col(\"$n\")", &params);
        assert_eq!(sub.text, "pl.col(\"$n\")");
        assert!(sub.unresolved.is_empty());

        // 没给值 → 记进 unresolved，位置要准。
        let sub = substitute_params("close + $missing", &params);
        assert_eq!(sub.unresolved.len(), 1);
        assert_eq!(sub.unresolved[0].0, "$missing");
        assert_eq!(sub.unresolved[0].1, 8);
    }
}
