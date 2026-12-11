//! 表达式编译 —— AST → `polars::prelude::Expr` + 语义检查（方案 §6.4.3 / §6.4.5）。
//!
//! **纯函数、零 async、零 IO**（只依赖 `polars`）。
//!
//! ★ **scope 是编译结果的一部分**：polars 0.49.1 里 `over("date")` **不切窗口**
//!   （见 `docs/technical-plan/factor-strategy-backtest.md` §18.2），所以截面算子
//!   **不能**靠 `over` 实现 —— 编译器把截面算子标成 `ByDate`，由物化层用
//!   `group_by(date).agg(...)` 求值（`services/factor/materialize.rs`）。
//!
//! ★ **永不 panic**：编译失败返回 `CompileOutcome { compiled: None, errors }`。

use std::collections::BTreeSet;

use polars::prelude::*;
use polars_arrow::legacy::kernels::ewm::EWMOptions;

use super::errors::{ExprError, ExprErrorCode};
use super::parser::{self, Arg, Ast, BinOp, UnOp};

/// 窗口长度下限。
pub const MIN_WINDOW: usize = 2;
/// 窗口长度上限。
pub const MAX_WINDOW: usize = 512;

/// 表达式的求值分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 中性 —— 叶子（常量、裸列）没有分组要求。
    Neutral,
    /// 时序：按标的分组（`group_by(symbol).agg(...)`）。
    BySymbol,
    /// 截面：按交易日分组（`group_by(date).agg(...)`）。
    ByDate,
}

/// 编译上下文 —— 「哪些列/因子可以用」的外部事实。
#[derive(Debug, Clone, Default)]
pub struct CompileContext {
    /// 当前上下文**可用**的底层列。
    pub columns: BTreeSet<String>,
    /// 面板里存在的全部底层列（用来区分 E001 与 E012）。
    pub all_columns: BTreeSet<String>,
    /// 可用的因子 id（已 Active）。
    pub factors: BTreeSet<String>,
    /// 公告日口径的列（禁止出现在多日表达式里）。
    pub pit_columns: BTreeSet<String>,
    /// 当前因子的 id（自环检测）。
    pub self_id: Option<String>,
    /// 表达式是否要跑在**多日历史帧**上（true 时 PIT 列被拒）。
    pub multi_day: bool,
}

/// 编译结果。
#[derive(Debug, Clone)]
pub struct CompiledExpr {
    /// 求值表达式。
    pub expr: Expr,
    /// 求值分组。
    pub scope: Scope,
    /// 依赖的底层列。
    pub columns: BTreeSet<String>,
    /// 依赖的因子 id。
    pub factors: BTreeSet<String>,
    /// 表达式里最大的窗口（预热根数的下界）。
    pub max_window: usize,
}

/// 编译结果 —— 成功或失败，**不抛异常**。
#[derive(Debug, Clone, Default)]
pub struct CompileOutcome {
    /// 编译成功时的产物。
    pub compiled: Option<CompiledExpr>,
    /// 全部错误（语义阶段会一次收集多条）。
    pub errors: Vec<ExprError>,
}

impl CompileOutcome {
    /// Whether the compile succeeded.
    pub fn ok(&self) -> bool {
        self.compiled.is_some() && self.errors.is_empty()
    }
}

/// 编译器内部状态。
struct Compiler<'a> {
    ctx: &'a CompileContext,
    errors: Vec<ExprError>,
    columns: BTreeSet<String>,
    factors: BTreeSet<String>,
    max_window: usize,
}

/// 编译一段表达式文本。
pub fn compile(text: &str, ctx: &CompileContext) -> CompileOutcome {
    let ast = match parser::parse(text) {
        Ok(ast) => ast,
        Err(e) => {
            return CompileOutcome {
                compiled: None,
                errors: vec![e],
            }
        }
    };

    let mut c = Compiler {
        ctx,
        errors: Vec::new(),
        columns: BTreeSet::new(),
        factors: BTreeSet::new(),
        max_window: 0,
    };

    let node = c.walk(&ast);

    // 没有引用任何列 → 常量表达式（E015）。
    if c.errors.is_empty() && c.columns.is_empty() && c.factors.is_empty() {
        c.errors
            .push(ExprError::new(ExprErrorCode::ConstantExpression, 0, 0));
    }

    if !c.errors.is_empty() {
        return CompileOutcome {
            compiled: None,
            errors: c.errors,
        };
    }

    let (expr, scope) = node;
    let compiled = CompiledExpr {
        expr,
        // 中性表达式（裸列）按标的分组求值。
        scope: if scope == Scope::Neutral {
            Scope::BySymbol
        } else {
            scope
        },
        columns: c.columns,
        factors: c.factors,
        max_window: c.max_window,
    };

    // 试编译：Polars 自己的类型错误在这里被捕获，转成同一套结构（E009 / E012）。
    if let Err(e) = trial_compile(&compiled) {
        return CompileOutcome {
            compiled: None,
            errors: vec![ExprError::with_message(
                ExprErrorCode::InvalidType,
                format!("Polars 求值失败: {e}"),
                0,
                0,
            )],
        };
    }

    CompileOutcome {
        compiled: Some(compiled),
        errors: Vec::new(),
    }
}

/// 在一张**空的小表**上试编译 —— 只为抓 Polars 自己的类型错误。
fn trial_compile(compiled: &CompiledExpr) -> Result<(), PolarsError> {
    let mut series: Vec<Column> = Vec::new();
    for name in compiled.columns.iter().chain(compiled.factors.iter()) {
        series.push(Column::from(Series::new(
            name.as_str().into(),
            [0.0_f64; 4],
        )));
    }
    if series.is_empty() {
        series.push(Column::from(Series::new("__probe".into(), [0.0_f64; 4])));
    }
    let df = DataFrame::new(series)?;
    df.lazy()
        .with_columns([compiled.expr.clone()])
        .collect()
        .map(|_| ())
}

impl<'a> Compiler<'a> {
    /// 走一遍 AST —— 返回 (polars 表达式, 分组要求)。
    ///
    /// 出错时**记录错误并继续**（返回一个占位表达式），这样一次编译能收集
    /// 多条错误，前端可以一次标出所有问题。
    fn walk(&mut self, ast: &Ast) -> (Expr, Scope) {
        match ast {
            Ast::Number { value, .. } => (lit(*value), Scope::Neutral),
            Ast::Str { value, pos } => {
                // 字符串常量在数值表达式里没有位置 —— 但 `over("date")` 需要它。
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidType,
                    format!("字符串常量不能参与数值运算: {value}"),
                    *pos,
                    1,
                ));
                (lit(0.0), Scope::Neutral)
            }
            Ast::Bool { value, .. } => (lit(*value), Scope::Neutral),
            Ast::Column { name, pos } => self.walk_column(name, *pos),
            Ast::Unary { op, operand, pos } => {
                let (inner, scope) = self.walk(operand);
                let expr = match op {
                    UnOp::Neg => -inner,
                    UnOp::Not => inner.not(),
                    UnOp::BitNot => inner.not(),
                };
                let _ = pos;
                (expr, scope)
            }
            Ast::Binary {
                op,
                left,
                right,
                pos,
            } => self.walk_binary(*op, left, right, *pos),
            Ast::Call { name, args, pos } => self.walk_call(name, args, *pos),
            Ast::Method {
                receiver,
                name,
                args,
                pos,
            } => self.walk_method(receiver, name, args, *pos),
            Ast::When {
                cond,
                then,
                otherwise,
                pos,
            } => self.walk_when(cond, then, otherwise, *pos),
        }
    }

    /// 列引用 —— 底层列或已 Active 的因子。
    fn walk_column(&mut self, name: &str, pos: usize) -> (Expr, Scope) {
        if name.starts_with('$') {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::UnresolvedParameter,
                format!("参数占位符未解析: {name}"),
                pos,
                name.len(),
            ));
            return (lit(0.0), Scope::Neutral);
        }
        if self.ctx.factors.contains(name) {
            if self.ctx.self_id.as_deref() == Some(name) {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidDependency,
                    format!("因子 {name} 依赖自环"),
                    pos,
                    name.len(),
                ));
                return (lit(0.0), Scope::Neutral);
            }
            self.factors.insert(name.to_string());
            return (col(name), Scope::Neutral);
        }
        // PIT 口径的列在多日表达式里一律拒绝（§6.3 / §6.4.5 E013）。
        // 这条检查**先于**可用性检查 —— 否则报成 E012，掩盖了真正的原因。
        if self.ctx.multi_day && self.ctx.pit_columns.contains(name) {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::PitViolation,
                format!("{name} 是公告日口径的列,不能出现在多日表达式里"),
                pos,
                name.len(),
            ));
            return (lit(0.0), Scope::Neutral);
        }
        if self.ctx.columns.contains(name) {
            self.columns.insert(name.to_string());
            return (col(name), Scope::Neutral);
        }
        // 列存在于面板、但当前上下文拿不到 → E012（缺依赖列）。
        if self.ctx.all_columns.contains(name) {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::MissingColumn,
                format!("缺少依赖的底层列: {name}"),
                pos,
                name.len(),
            ));
            return (lit(0.0), Scope::Neutral);
        }
        // 既不是列也不是已知因子 → E001（未知标识符）。
        self.errors.push(ExprError::with_message(
            ExprErrorCode::UnknownIdentifier,
            format!("未知的列或标识符: {name}"),
            pos,
            name.len(),
        ));
        (lit(0.0), Scope::Neutral)
    }

    /// 二元运算。
    fn walk_binary(&mut self, op: BinOp, left: &Ast, right: &Ast, pos: usize) -> (Expr, Scope) {
        let (l, ls) = self.walk(left);
        let (r, rs) = self.walk(right);

        // 时序与截面混用 → E010（Polars 不支持，得两阶段物化）。
        if ls != Scope::Neutral && rs != Scope::Neutral && ls != rs {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::NestedWindow,
                "时序算子与截面算子不能混在一个表达式里",
                pos,
                1,
            ));
            return (lit(0.0), Scope::Neutral);
        }
        let scope = if ls != Scope::Neutral { ls } else { rs };

        // 静态除零 → E008。
        if op == BinOp::Div {
            if let Ast::Number { value, .. } = right {
                if value.abs() < f64::EPSILON {
                    self.errors.push(ExprError::with_message(
                        ExprErrorCode::DivisionByZero,
                        "除数是常量 0",
                        pos,
                        1,
                    ));
                    return (lit(0.0), Scope::Neutral);
                }
            }
        }

        let expr = match op {
            BinOp::Add => l + r,
            BinOp::Sub => l - r,
            BinOp::Mul => l * r,
            BinOp::Div => l / r,
            BinOp::Gt => l.gt(r),
            BinOp::Gte => l.gt_eq(r),
            BinOp::Lt => l.lt(r),
            BinOp::Lte => l.lt_eq(r),
            BinOp::Eq => l.eq(r),
            BinOp::Ne => l.neq(r),
            BinOp::And => l.and(r),
            BinOp::Or => l.or(r),
        };
        (expr, scope)
    }

    /// 函数调用 —— 名字决定语义与分组。
    fn walk_call(&mut self, name: &str, args: &[Arg], pos: usize) -> (Expr, Scope) {
        match name {
            "when" => {
                if args.len() != 3 {
                    self.errors.push(ExprError::with_message(
                        ExprErrorCode::InvalidArgument,
                        "when() 需要三个参数: 条件, 真值, 假值",
                        pos,
                        4,
                    ));
                    return (lit(0.0), Scope::Neutral);
                }
                let Some(cond) = self.arg_ast(args, 0) else {
                    return (lit(0.0), Scope::Neutral);
                };
                let Some(then) = self.arg_ast(args, 1) else {
                    return (lit(0.0), Scope::Neutral);
                };
                let Some(otherwise) = self.arg_ast(args, 2) else {
                    return (lit(0.0), Scope::Neutral);
                };
                self.walk_when(cond, then, otherwise, pos)
            }
            "rolling_mean" | "rolling_std" | "rolling_sum" | "rolling_max" | "rolling_min"
            | "rolling_median" => {
                let x = self.arg_expr_scoped(args, 0, name, Scope::BySymbol);
                let n = self.arg_window(args, 1, name, MIN_WINDOW, MAX_WINDOW);
                let Some(n) = n else {
                    return (lit(0.0), Scope::Neutral);
                };
                self.max_window = self.max_window.max(n);
                let opts = rolling_options(n);
                let expr = match name {
                    "rolling_mean" => x.rolling_mean(opts),
                    "rolling_std" => x.rolling_std(opts),
                    "rolling_sum" => x.rolling_sum(opts),
                    "rolling_max" => x.rolling_max(opts),
                    "rolling_min" => x.rolling_min(opts),
                    _ => x.rolling_median(opts),
                };
                (expr, Scope::BySymbol)
            }
            "rolling_quantile" => {
                let x = self.arg_expr_scoped(args, 0, name, Scope::BySymbol);
                let n = self.arg_window(args, 1, name, MIN_WINDOW, MAX_WINDOW);
                let Some(n) = n else {
                    return (lit(0.0), Scope::Neutral);
                };
                let q = self.arg_number(args, 2, name);
                self.max_window = self.max_window.max(n);
                let opts = rolling_options(n);
                let expr = x.rolling_quantile(QuantileMethod::Linear, q, opts);
                (expr, Scope::BySymbol)
            }
            "shift" | "diff" => {
                let x = self.arg_expr_scoped(args, 0, name, Scope::BySymbol);
                let n = self.arg_window(args, 1, name, 0, MAX_WINDOW);
                let Some(n) = n else {
                    return (lit(0.0), Scope::Neutral);
                };
                self.max_window = self.max_window.max(n);
                let expr = if name == "shift" {
                    x.shift(lit(n as i64))
                } else {
                    // diff(x, n) = x - x.shift(n)：null 传播与 polars 的 diff 一致，
                    // 但不需要 `NullBehavior`（它在 0.49 的 prelude 里没有导出）。
                    let shifted = x.clone().shift(lit(n as i64));
                    x - shifted
                };
                (expr, Scope::BySymbol)
            }
            "cum_sum" | "cum_max" | "cum_min" => {
                let x = self.arg_expr_scoped(args, 0, name, Scope::BySymbol);
                let expr = match name {
                    "cum_sum" => x.cum_sum(false),
                    "cum_max" => x.cum_max(false),
                    _ => x.cum_min(false),
                };
                (expr, Scope::BySymbol)
            }
            "ewm_mean" | "ewm_std" => {
                let x = self.arg_expr_scoped(args, 0, name, Scope::BySymbol);
                let n = self.arg_window(args, 1, name, MIN_WINDOW, MAX_WINDOW);
                let Some(n) = n else {
                    return (lit(0.0), Scope::Neutral);
                };
                self.max_window = self.max_window.max(n);
                let opts = ewm_options(n);
                let expr = if name == "ewm_mean" {
                    x.ewm_mean(opts)
                } else {
                    x.ewm_std(opts)
                };
                (expr, Scope::BySymbol)
            }
            "abs" | "log" | "sqrt" | "sign" | "is_null" | "null_count" => {
                let x = self.arg_expr(args, 0, name);
                let expr = match name {
                    "abs" => x.abs(),
                    "log" => x.log(std::f64::consts::E),
                    "sqrt" => x.sqrt(),
                    "sign" => when(x.clone().gt(lit(0.0))).then(lit(1.0)).otherwise(
                        when(x.clone().lt(lit(0.0)))
                            .then(lit(-1.0))
                            .otherwise(lit(0.0)),
                    ),
                    "is_null" => x.is_null(),
                    _ => x.null_count(),
                };
                (expr, Scope::Neutral)
            }
            "pow" => {
                let x = self.arg_expr(args, 0, name);
                let p = self.arg_number(args, 1, name);
                (x.pow(lit(p)), Scope::Neutral)
            }
            "clip" => {
                let x = self.arg_expr(args, 0, name);
                let lo = self.arg_number(args, 1, name);
                let hi = self.arg_number(args, 2, name);
                (x.clip(lit(lo), lit(hi)), Scope::Neutral)
            }
            "fill_null" => {
                let x = self.arg_expr(args, 0, name);
                let v = self.arg_number(args, 1, name);
                (x.fill_null(lit(v)), Scope::Neutral)
            }
            "cs_rank" => {
                // 截面名次 —— 在 `group_by(date).agg(...)` 里是**逐行**的
                // （实测：见 backend/tests/polars_agg_probe.rs）。
                //
                // ★ **并列的处理写死成 `Average`**（并列取名次的平均）。
                //   Rust crate 的 `RankOptions::default()` 是 `Dense`，
                //   Python 包的 `rank()` 默认是 `average` —— 两边对
                //   「并列值」给出**不同的数**（实测：三个并列值，
                //   Rust 给 1/1/1，Python 给 2/2/2）。
                //   跨宿主一致性探针（§7.2 第五条）把它抓了出来。
                //   这里**显式**写 `Average`，不依赖 crate 的默认值 ——
                //   默认值随版本漂移，而口径是契约。
                //   选 `Average` 的理由：它与 pandas / SQL 的常规名次
                //   口径一致，也是 Python 侧策略手写 `pl.col(x).rank()`
                //   得到的数 —— 引擎与策略必须看到同一个值。
                let x = self.arg_expr_scoped(args, 0, name, Scope::ByDate);
                let expr = x
                    .rank(
                        RankOptions {
                            method: RankMethod::Average,
                            descending: false,
                        },
                        None,
                    )
                    .cast(DataType::Float64);
                (expr, Scope::ByDate)
            }
            "cs_zscore" => {
                // 截面 z 分 —— 分组统计在 agg 上下文里会**广播**到组内每行
                // （实测：`(x - x.mean()) / x.std(1)`）。
                let x = self.arg_expr_scoped(args, 0, name, Scope::ByDate);
                let expr = (x.clone() - x.clone().mean()) / x.std(1);
                (expr, Scope::ByDate)
            }
            "over" => {
                // 显式的截面标记 —— 只允许 "date"（§6.4.6）。
                let x = self.arg_expr(args, 0, name);
                let Some(key) = self.arg_string(args, 1, name) else {
                    return (lit(0.0), Scope::Neutral);
                };
                if key != "date" {
                    self.errors.push(ExprError::with_message(
                        ExprErrorCode::InvalidType,
                        format!("截面分组键只允许 \"date\",收到 {key}"),
                        pos,
                        3,
                    ));
                    return (lit(0.0), Scope::Neutral);
                }
                (x, Scope::ByDate)
            }
            _ => {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::UnknownFunction,
                    format!("未知的函数: {name}"),
                    pos,
                    name.len(),
                ));
                (lit(0.0), Scope::Neutral)
            }
        }
    }

    /// 方法调用 —— 等价于「把接收者当成第一个参数」的函数调用。
    fn walk_method(
        &mut self,
        receiver: &Ast,
        name: &str,
        args: &[Arg],
        pos: usize,
    ) -> (Expr, Scope) {
        let call_name = match name {
            "rolling_mean" | "rolling_std" | "rolling_sum" | "rolling_max" | "rolling_min"
            | "rolling_median" | "rolling_quantile" | "shift" | "diff" | "cum_sum" | "cum_max"
            | "cum_min" | "ewm_mean" | "ewm_std" | "abs" | "log" | "sqrt" | "sign" | "is_null"
            | "null_count" | "pow" | "clip" | "fill_null" | "rank" | "over" => name,
            _ => {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::UnknownFunction,
                    format!("未知的方法: {name}"),
                    pos,
                    name.len(),
                ));
                return (lit(0.0), Scope::Neutral);
            }
        };

        // `x.rank()` 是截面名次 → `cs_rank(x)`。
        let call_name = if call_name == "rank" {
            "cs_rank"
        } else {
            call_name
        };

        let mut all: Vec<Arg> = Vec::with_capacity(args.len() + 1);
        all.push(Arg::Positional(receiver.clone()));
        all.extend(args.iter().cloned());
        self.walk_call(call_name, &all, pos)
    }

    /// `when` —— 条件分支。
    fn walk_when(&mut self, cond: &Ast, then: &Ast, otherwise: &Ast, pos: usize) -> (Expr, Scope) {
        let c = self.walk(cond);
        let t = self.walk(then);
        let o = self.walk(otherwise);
        let scope = if c.1 != Scope::Neutral {
            c.1
        } else if t.1 != Scope::Neutral {
            t.1
        } else {
            o.1
        };
        let expr = when(c.0).then(t.0).otherwise(o.0);
        let _ = pos;
        (expr, scope)
    }

    /// 取出第 `idx` 个位置参数的 **AST**（不求值）。
    fn arg_ast<'b>(&self, args: &'b [Arg], idx: usize) -> Option<&'b Ast> {
        match args.get(idx) {
            Some(Arg::Positional(ast)) => Some(ast),
            _ => None,
        }
    }

    /// 取出第 `idx` 个位置参数并求值，**同时检查分组要求**。
    ///
    /// `expect` 是这个参数**必须**落在的分组：
    /// - 时序算子的参数不能是截面（截面算子嵌在窗口里 → E010）；
    /// - 截面算子的参数不能是时序（时序与截面混用 → E010）。
    fn arg_expr_scoped(&mut self, args: &[Arg], idx: usize, fname: &str, expect: Scope) -> Expr {
        let (expr, scope) = self.arg_expr_with_scope(args, idx, fname);
        if scope != Scope::Neutral && scope != expect {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::NestedWindow,
                format!(
                    "{fname} 的参数用了另一种分组({:?}),时序与截面算子不能混用",
                    scope
                ),
                0,
                fname.len(),
            ));
            return lit(0.0);
        }
        expr
    }

    /// 取出第 `idx` 个位置参数并求值（返回分组要求）。
    fn arg_expr_with_scope(&mut self, args: &[Arg], idx: usize, fname: &str) -> (Expr, Scope) {
        match args.get(idx) {
            Some(Arg::Positional(ast)) => self.walk(ast),
            other => {
                let msg = match other {
                    Some(Arg::Named(_, _)) => {
                        format!("{fname} 的第 {} 个参数不能用命名参数", idx + 1)
                    }
                    _ => format!("{fname} 缺少第 {} 个参数", idx + 1),
                };
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    msg,
                    0,
                    fname.len(),
                ));
                (lit(0.0), Scope::Neutral)
            }
        }
    }

    /// 取出第 `idx` 个位置参数并求值。
    fn arg_expr(&mut self, args: &[Arg], idx: usize, fname: &str) -> Expr {
        match args.get(idx) {
            Some(Arg::Positional(ast)) => self.walk(ast).0,
            other => {
                let msg = match other {
                    Some(Arg::Named(_, _)) => {
                        format!("{fname} 的第 {} 个参数不能用命名参数", idx + 1)
                    }
                    _ => format!("{fname} 缺少第 {} 个参数", idx + 1),
                };
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    msg,
                    0,
                    fname.len(),
                ));
                lit(0.0)
            }
        }
    }

    /// 取出第 `idx` 个整数参数并校验窗口范围。
    fn arg_window(
        &mut self,
        args: &[Arg],
        idx: usize,
        fname: &str,
        min: usize,
        max: usize,
    ) -> Option<usize> {
        // `-5` 在语法里是「一元负号 + 数字」，这里要还原成负数。
        let (value, pos) = match args.get(idx) {
            Some(Arg::Positional(Ast::Number { value, pos })) => (*value, *pos),
            Some(Arg::Positional(Ast::Unary {
                op: UnOp::Neg,
                operand,
                pos,
            })) => match operand.as_ref() {
                Ast::Number { value, .. } => (-*value, *pos),
                _ => {
                    self.errors.push(ExprError::with_message(
                        ExprErrorCode::InvalidArgument,
                        format!("{fname} 的第 {} 个参数必须是整数常量", idx + 1),
                        *pos,
                        1,
                    ));
                    return None;
                }
            },
            _ => {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    format!("{fname} 的第 {} 个参数必须是整数常量", idx + 1),
                    0,
                    fname.len(),
                ));
                return None;
            }
        };
        // 负滞后 = 未来函数 → E005（§6.4.6 第一条）。
        if value < 0.0 {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::NegativeLag,
                format!("{fname} 的位移不能为负(那是未来函数)"),
                pos,
                1,
            ));
            return None;
        }
        let Some(n) = as_integer(value) else {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::InvalidArgument,
                format!("{fname} 的窗口长度必须是整数"),
                pos,
                1,
            ));
            return None;
        };
        if n < min {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::WindowOutOfRange,
                format!("{fname} 的窗口长度 {n} 超出允许范围 {min}..={max}"),
                pos,
                1,
            ));
            return None;
        }
        if n > max {
            self.errors.push(ExprError::with_message(
                ExprErrorCode::WindowOutOfRange,
                format!("{fname} 的窗口长度 {n} 超出允许范围 {min}..={max}"),
                pos,
                1,
            ));
            return None;
        }
        self.max_window = self.max_window.max(n);
        Some(n)
    }

    /// 取出第 `idx` 个数值参数。
    fn arg_number(&mut self, args: &[Arg], idx: usize, fname: &str) -> f64 {
        match args.get(idx) {
            Some(Arg::Positional(Ast::Number { value, .. })) => *value,
            _ => {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    format!("{fname} 的第 {} 个参数必须是数值常量", idx + 1),
                    0,
                    fname.len(),
                ));
                0.0
            }
        }
    }

    /// 取出第 `idx` 个字符串参数。
    fn arg_string(&mut self, args: &[Arg], idx: usize, fname: &str) -> Option<String> {
        match args.get(idx) {
            Some(Arg::Positional(Ast::Str { value, .. })) => Some(value.clone()),
            _ => {
                self.errors.push(ExprError::with_message(
                    ExprErrorCode::InvalidArgument,
                    format!("{fname} 的第 {} 个参数必须是字符串常量", idx + 1),
                    0,
                    fname.len(),
                ));
                None
            }
        }
    }
}

/// 整数常量（带小数点的数不算）。
fn as_integer(value: f64) -> Option<usize> {
    if !value.is_finite() || value < 0.0 || value.fract() != 0.0 {
        return None;
    }
    Some(value as usize)
}

/// 定长滚动窗口 —— `min_periods = 1`（前 n-1 根也要有值）。
fn rolling_options(window_size: usize) -> RollingOptionsFixedWindow {
    RollingOptionsFixedWindow {
        window_size,
        min_periods: 1,
        weights: None,
        center: false,
        fn_params: None,
    }
}

/// 指数加权窗口。
fn ewm_options(period: usize) -> EWMOptions {
    EWMOptions {
        alpha: 2.0 / (period as f64 + 1.0),
        adjust: false,
        bias: false,
        min_periods: 1,
        ignore_nulls: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::expr::errors::ExprErrorCode;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn ctx() -> CompileContext {
        CompileContext {
            columns: set(&["close", "open", "volume", "change_pct"]),
            all_columns: set(&["close", "open", "volume", "change_pct", "pe_ttm"]),
            factors: set(&["momentum20"]),
            pit_columns: set(&["pe_ttm"]),
            self_id: None,
            multi_day: false,
        }
    }

    /// 编译并返回第一个错误码。
    fn code_of(text: &str, ctx: &CompileContext) -> ExprErrorCode {
        let outcome = compile(text, ctx);
        assert!(!outcome.ok(), "{text} 竟然编译成功了");
        outcome.errors[0].code
    }

    #[test]
    fn every_error_code_can_be_triggered() {
        let c = ctx();
        // E001 未知标识符
        assert_eq!(
            code_of("no_such_column", &c),
            ExprErrorCode::UnknownIdentifier
        );
        // E002 未知函数
        assert_eq!(
            code_of("no_such_fn(close)", &c),
            ExprErrorCode::UnknownFunction
        );
        // E003 参数必须是常量
        assert_eq!(
            code_of("rolling_mean(close, close)", &c),
            ExprErrorCode::InvalidArgument
        );
        // E004 窗口越界
        assert_eq!(
            code_of("rolling_mean(close, 1000)", &c),
            ExprErrorCode::WindowOutOfRange
        );
        // E005 负滞后 = 未来函数
        assert_eq!(code_of("shift(close, -5)", &c), ExprErrorCode::NegativeLag);
        // E006 嵌套过深
        let deep = format!("{}close{}", "(".repeat(20), ")".repeat(20));
        assert_eq!(code_of(&deep, &c), ExprErrorCode::DepthExceeded);
        // E007 token 过多
        let many = (0..300)
            .map(|i| format!("c{i}"))
            .collect::<Vec<_>>()
            .join(" + ");
        assert_eq!(code_of(&many, &c), ExprErrorCode::TooManyTokens);
        // E008 静态除零
        assert_eq!(code_of("close / 0", &c), ExprErrorCode::DivisionByZero);
        // E009 分组键只允许 date / when 条件非布尔
        assert_eq!(
            code_of("over(close, \"symbol\")", &c),
            ExprErrorCode::InvalidType
        );
        assert_eq!(code_of("when(close, 1, 2)", &c), ExprErrorCode::InvalidType);
        // E010 截面算子嵌在时序算子里
        assert_eq!(
            code_of("cs_rank(rolling_mean(close, 5))", &c),
            ExprErrorCode::NestedWindow
        );
        // E011 依赖自环
        let mut self_ctx = ctx();
        self_ctx.self_id = Some("momentum20".to_string());
        assert_eq!(
            code_of("momentum20 + 1", &self_ctx),
            ExprErrorCode::InvalidDependency
        );
        // E012 缺依赖列
        let mut narrow = ctx();
        narrow.columns = set(&["close"]);
        assert_eq!(code_of("open + 1", &narrow), ExprErrorCode::MissingColumn);
        // E013 PIT 列不能进多日表达式
        let mut multi = ctx();
        multi.multi_day = true;
        assert_eq!(code_of("pe_ttm + 1", &multi), ExprErrorCode::PitViolation);
        // E014 语法错误
        assert_eq!(code_of("close +", &c), ExprErrorCode::SyntaxError);
        // E015 常量表达式
        assert_eq!(code_of("1 + 2", &c), ExprErrorCode::ConstantExpression);
        // E016 参数未解析
        assert_eq!(
            code_of("close + $missing", &c),
            ExprErrorCode::UnresolvedParameter
        );
    }

    #[test]
    fn a_valid_expression_compiles_and_reports_its_scope() {
        let c = ctx();
        let outcome = compile("rolling_mean(close, 20)", &c);
        assert!(outcome.ok(), "errors: {:?}", outcome.errors);
        let compiled = outcome.compiled.unwrap();
        assert_eq!(compiled.scope, Scope::BySymbol);
        assert!(compiled.columns.contains("close"));
        assert_eq!(compiled.max_window, 20);

        let cs = compile("cs_rank(close)", &c);
        assert!(cs.ok());
        assert_eq!(cs.compiled.unwrap().scope, Scope::ByDate);
    }

    #[test]
    fn a_factor_reference_is_recorded_as_a_dependency() {
        let c = ctx();
        let outcome = compile("momentum20 + close", &c);
        assert!(outcome.ok(), "errors: {:?}", outcome.errors);
        let compiled = outcome.compiled.unwrap();
        assert!(compiled.factors.contains("momentum20"));
        assert!(compiled.columns.contains("close"));
    }

    /// 黄金向量 —— 表达式在一张小面板上求值，结果与手算期望逐元素相等。
    fn panel() -> DataFrame {
        DataFrame::new(vec![Column::from(Series::new(
            "close".into(),
            [1.0f64, 2.0, 3.0],
        ))])
        .unwrap()
    }

    fn evaluate(text: &str) -> Vec<Option<f64>> {
        let outcome = compile(text, &ctx());
        assert!(outcome.ok(), "{text} 编译失败: {:?}", outcome.errors);
        let compiled = outcome.compiled.unwrap();
        let out = panel()
            .lazy()
            .with_columns([compiled.expr.alias("__result")])
            .collect()
            .unwrap();
        out.column("__result")
            .unwrap()
            .f64()
            .unwrap()
            .into_iter()
            .collect()
    }

    #[test]
    fn the_golden_vectors_match_the_hand_computed_values() {
        // close = [1, 2, 3]
        let got = evaluate("close * 2");
        assert_eq!(got[0], Some(2.0));
        assert_eq!(got[2], Some(6.0));

        let got = evaluate("rolling_mean(close, 2)");
        assert!((got[0].unwrap() - 1.0).abs() < 1e-9);
        assert!((got[1].unwrap() - 1.5).abs() < 1e-9);
        assert!((got[2].unwrap() - 2.5).abs() < 1e-9);

        let got = evaluate("shift(close, 1)");
        assert!(got[0].is_none());
        assert_eq!(got[1], Some(1.0));
        assert_eq!(got[2], Some(2.0));

        let got = evaluate("diff(close, 1)");
        assert!(got[0].is_none());
        assert_eq!(got[1], Some(1.0));
        assert_eq!(got[2], Some(1.0));

        let got = evaluate("cum_sum(close)");
        assert_eq!(got[0], Some(1.0));
        assert_eq!(got[1], Some(3.0));
        assert_eq!(got[2], Some(6.0));

        let got = evaluate("cs_rank(close)");
        assert_eq!(got[0], Some(1.0));
        assert_eq!(got[2], Some(3.0));

        let got = evaluate("cs_zscore(close)");
        assert!((got[0].unwrap() + 1.0).abs() < 1e-9);
        assert!((got[1].unwrap() - 0.0).abs() < 1e-9);
        assert!((got[2].unwrap() - 1.0).abs() < 1e-9);

        let got = evaluate("when(close > 1, 1, 0)");
        assert_eq!(got[0], Some(0.0));
        assert_eq!(got[1], Some(1.0));
        assert_eq!(got[2], Some(1.0));

        let got = evaluate("sign(close - 2)");
        assert_eq!(got[0], Some(-1.0));
        assert_eq!(got[1], Some(0.0));
        assert_eq!(got[2], Some(1.0));
    }

    /// The tie handling of `cs_rank` is a **contract** — the cross-host
    /// consistency probe (§7.2 第五条) compares it against the Python
    /// side, and the two implementations disagree on it unless the method
    /// is pinned. `Average` (not the crate's `Dense` default) is the
    /// pinned convention: it matches pandas / SQL and the Python side.
    #[test]
    fn a_tied_cs_rank_takes_the_average_of_the_ranks() {
        // Three tied values and one smaller distinct one: the tied rows
        // occupy ranks 2, 3 and 4, so `Average` gives them 3.0.
        let frame = DataFrame::new(vec![Column::from(Series::new(
            "close".into(),
            [5.0f64, 5.0, 5.0, 1.0],
        ))])
        .unwrap();
        let outcome = compile("cs_rank(close)", &ctx());
        assert!(outcome.ok());
        let compiled = outcome.compiled.unwrap();
        let out = frame
            .lazy()
            .with_columns([compiled.expr.alias("__result")])
            .collect()
            .unwrap();
        let got: Vec<Option<f64>> = out
            .column("__result")
            .unwrap()
            .f64()
            .unwrap()
            .into_iter()
            .collect();
        // Dense would give 1.0/1.0/1.0/2.0 — the probe catches exactly
        // this difference against the Python side.
        assert_eq!(got[0], Some(3.0));
        assert_eq!(got[1], Some(3.0));
        assert_eq!(got[2], Some(3.0));
        assert_eq!(got[3], Some(1.0));
    }
}
