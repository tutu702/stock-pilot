//! 表达式内核 —— Polars 风味子集的**解析**与**编译**（方案 §6.4）。
//!
//! | 文件 | 职责 |
//! | :--- | :--- |
//! | `parser.rs` | tokenizer + 递归下降 → AST（纯函数） |
//! | `compile.rs` | AST → `polars::prelude::Expr` + 语义检查（纯函数） |
//! | `errors.rs` | `ExprError{code,message,position,len}` + 16 个错误码 |
//!
//! ★ 这一层**零 async、零 IO**，只依赖 `polars` —— 它是本方案唯一需要
//!   「新算法」的地方，其余都是编排。
//!
//! ★ **作用域**：这一层只服务**因子公式 / 信号库 / overlay**（都在 Rust 侧求值）。
//!   策略条件写在 `.py` 文件里，由 Python sidecar 求值（§7.0 / §7.9），
//!   **不复用这套 E 码**。

pub mod compile;
pub mod errors;
pub mod parser;

pub use compile::{compile, CompileContext, CompileOutcome, CompiledExpr, Scope};
pub use errors::{ExprError, ExprErrorCode};
pub use parser::{substitute_params, Ast, Substitution};
