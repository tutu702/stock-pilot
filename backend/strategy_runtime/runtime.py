"""The strategy runtime — the Python side of the ~.py~ strategy carrier.

Two jobs:

1. **The second AST gate** (§7.9.4). The Rust side already read the module
   level declaration with its own restricted lexer; this side re-checks
   everything with a real ~ast~ module — the import whitelist, the
   ~META~ literal, the call whitelist, the dunder guard. Either gate can
   refuse a file; **both** must agree.

2. **The mask evaluator** (§7.9.7). The strategy's ~filter(df, params)~
   returns a ~pl.Expr~; the runtime applies it to the panel the Rust side
   sent and answers with a boolean mask.

The runtime speaks JSON on stdin/stdout (one request, one response) and can
also serve the same protocol over HTTP for the containerised deployment.

Protocol
--------
Request::

    {
      "code": "<the .py source>",
      "params": {"breakout_period": 20},
      "symbols": ["SH600519", "SZ000001"],
      "columns": {"close": [1.0, 2.0], "ma20": [0.9, 1.9]},
      "entry": "filter",
      "exit": "filter_exit"
    }

Response::

    {"ok": true, "entry_mask": [true, false], "exit_mask": [...],
     "warnings": ["..."]}
    {"ok": false, "errors": [{"code": "E_STRATEGY", "message": "..."}]}

The **consistency probe** (§7.2 rule five) is a second, non-strategy
operation. It answers with the same protocol, but asks the Python host to
recompute a fixed set of **probe columns** so the Rust host can compare the
two Polars implementations element-wise::

    {
      "op": "consistency",
      "symbols": ["SH600519", "SH600519", "SZ000001"],
      "dates": [20240102, 20240103, 20240102],
      "columns": {"close": [10.0, 11.0, 20.0]},
      "probes": [{"id": "ma5", "op": "rolling_mean", "column": "close",
                  "window": 2}]
    }

    {"ok": true, "columns": {"ma5": [10.0, 10.5, 20.0]},
     "polars_version": "1.44.1"}
"""
from __future__ import annotations

import ast
import json
import sys
import traceback
from typing import Any

# --------------------------------------------------------------------------
# The whitelist (the second gate)
# --------------------------------------------------------------------------

ALLOWED_IMPORTS = {"polars"}

FORBIDDEN_CALLS = {
    "eval",
    "exec",
    "compile",
    "open",
    "input",
    "__import__",
    "globals",
    "locals",
    "vars",
    "getattr",
    "setattr",
    "delattr",
    "breakpoint",
    "exit",
    "quit",
    "help",
    "memoryview",
    "reload",
}

FORBIDDEN_MODULES = {
    "os",
    "sys",
    "subprocess",
    "socket",
    "shutil",
    "pathlib",
    "pickle",
    "importlib",
    "ctypes",
    "signal",
    "threading",
    "multiprocessing",
    "tempfile",
    "requests",
    "urllib",
    "http",
    "ftplib",
    "smtplib",
    "builtins",
    "marshal",
    "base64",
    "codecs",
    "pty",
    "glob",
    "platform",
    "resource",
    "secrets",
    "uuid",
    "webbrowser",
    "asyncio",
    "inspect",
    "traceback",
}

# The names a strategy may use without importing them.
SAFE_BUILTINS = {
    "abs": abs,
    "all": all,
    "any": any,
    "bool": bool,
    "dict": dict,
    "enumerate": enumerate,
    "float": float,
    "int": int,
    "len": len,
    "list": list,
    "max": max,
    "min": min,
    "range": range,
    "round": round,
    "sorted": sorted,
    "str": str,
    "sum": sum,
    "tuple": tuple,
    "zip": zip,
    # The exception types a strategy may raise to report a problem.
    "ArithmeticError": ArithmeticError,
    "AssertionError": AssertionError,
    "Exception": Exception,
    "IndexError": IndexError,
    "KeyError": KeyError,
    "NotImplementedError": NotImplementedError,
    "RuntimeError": RuntimeError,
    "TypeError": TypeError,
    "ValueError": ValueError,
    "ZeroDivisionError": ZeroDivisionError,
}


class StrategyError(Exception):
    """A refusal — the file or the request is not acceptable."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


def _json_safe(value: Any) -> Any:
    """Replace the values JSON cannot carry with null.

    ★ JSON has no NaN and no Infinity. Python's ``json.dumps`` writes them
      anyway (as the non-standard literals ``NaN`` / ``Infinity``), and the
      Rust side's parser rejects that payload. A cross-sectional z score
      over a degenerate group is undefined on both hosts — one says
      "NaN", the other says "null" — so the wire form has to collapse both
      to **null** before the comparison.

      The comparison treats "null" as "undefined" on both sides, so a
      genuine numeric difference still shows up as a mismatch.
    """
    if isinstance(value, float):
        return value if value == value and value not in (float("inf"), float("-inf")) else None
    if isinstance(value, dict):
        return {key: _json_safe(item) for key, item in value.items()}
    if isinstance(value, list):
        return [_json_safe(item) for item in value]
    return value


# --------------------------------------------------------------------------
# The AST gate
# --------------------------------------------------------------------------


def check_ast(tree: ast.AST) -> None:
    """Refuse anything outside the strategy subset."""
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                root = alias.name.split(".")[0]
                if alias.name not in ALLOWED_IMPORTS and root not in ALLOWED_IMPORTS:
                    raise StrategyError(
                        "E_STRATEGY_IMPORT",
                        f"不允许导入 {alias.name}",
                    )
        elif isinstance(node, ast.ImportFrom):
            raise StrategyError("E_STRATEGY_IMPORT", "不允许 from 形式导入")
        elif isinstance(node, ast.Attribute):
            if node.attr.startswith("__"):
                raise StrategyError(
                    "E_STRATEGY_ATTRIBUTE", f"不允许访问属性 {node.attr}"
                )
        elif isinstance(node, ast.Call):
            func = node.func
            if isinstance(func, ast.Name) and func.id in FORBIDDEN_CALLS:
                raise StrategyError("E_STRATEGY_CALL", f"不允许调用 {func.id}()")
            if isinstance(func, ast.Attribute) and func.attr in FORBIDDEN_MODULES:
                raise StrategyError(
                    "E_STRATEGY_CALL", f"不允许调用 {func.attr}()"
                )
        elif isinstance(node, ast.JoinedStr):
            raise StrategyError("E_STRATEGY_FSTRING", "不允许使用 f-string")
        elif isinstance(node, ast.While):
            test = node.test
            if isinstance(test, ast.Constant) and test.value is True:
                raise StrategyError("E_STRATEGY_LOOP", "不允许 while True")
        elif isinstance(node, ast.Name) and node.id in FORBIDDEN_MODULES:
            raise StrategyError("E_STRATEGY_NAME", f"不允许引用 {node.id}")


def module_declarations(tree: ast.Module) -> dict[str, Any]:
    """The module level assignments — the values must be pure literals."""
    out: dict[str, Any] = {}
    for statement in tree.body:
        if isinstance(statement, ast.Assign):
            targets = statement.targets
            value = statement.value
        elif isinstance(statement, ast.AnnAssign):
            targets = [statement.target]
            value = statement.value
        else:
            continue
        if value is None:
            continue
        for target in targets:
            if not isinstance(target, ast.Name):
                continue
            try:
                out[target.id] = ast.literal_eval(value)
            except (ValueError, SyntaxError, TypeError):
                # Not a literal — the Rust side skips it too.
                continue
    return out


def module_functions(tree: ast.Module) -> set[str]:
    return {
        node.name
        for node in tree.body
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef))
    }


# --------------------------------------------------------------------------
# Evaluation
# --------------------------------------------------------------------------


def guarded_import(name, globals=None, locals=None, fromlist=(), level=0):
    """The only import the sandbox allows — polars, and nothing else."""
    import importlib

    root = name.split(".")[0]
    if level != 0 or root not in ALLOWED_IMPORTS:
        raise ImportError(f"不允许导入 {name}")
    return importlib.import_module(name)


def build_namespace(tree: ast.Module) -> dict[str, Any]:
    """The globals the strategy code runs in — no builtins beyond the list."""
    import polars as pl

    builtins = dict(SAFE_BUILTINS)
    builtins["__import__"] = guarded_import
    namespace: dict[str, Any] = {
        "__builtins__": builtins,
        "__name__": "stock_pilot_strategy",
        "pl": pl,
    }
    code = compile(tree, "<strategy>", "exec")
    exec(code, namespace)  # noqa: S102 - the AST gate ran first
    return namespace


def evaluate(request: dict[str, Any]) -> dict[str, Any]:
    """Run one request."""
    import polars as pl

    code = request.get("code")
    if not isinstance(code, str) or not code.strip():
        raise StrategyError("E_STRATEGY_EMPTY", "策略源码为空")

    try:
        tree = ast.parse(code)
    except SyntaxError as exc:
        raise StrategyError(
            "E_STRATEGY_SYNTAX", f"语法错误：第 {exc.lineno} 行 {exc.msg}"
        ) from exc

    check_ast(tree)

    declarations = module_declarations(tree)
    functions = module_functions(tree)

    entry = request.get("entry") or "filter"
    if entry not in functions:
        raise StrategyError("E_STRATEGY_ENTRY", f"策略没有声明 {entry}()")

    exit_entry = request.get("exit")
    if exit_entry and exit_entry not in functions:
        raise StrategyError("E_STRATEGY_ENTRY", f"策略没有声明 {exit_entry}()")

    namespace = build_namespace(tree)

    columns = request.get("columns") or {}
    if not isinstance(columns, dict) or not columns:
        raise StrategyError("E_STRATEGY_PANEL", "面板为空")
    frame = pl.DataFrame(columns)
    # The **date** column — the panel is date/symbol/<column> (§7.2).
    # It is an engine-provided column: a strategy that does cross-sectional
    # work (rank over the date) needs it. A strategy that only reads
    # per-row columns never touches it.
    dates = request.get("dates") or []
    if dates:
        if len(dates) != frame.height:
            raise StrategyError(
                "E_STRATEGY_PANEL",
                f"面板的日期列长度({len(dates)})与行数({frame.height})不一致",
            )
        frame = frame.with_columns(pl.Series("date", dates))
    # A row index — the mask is answered positionally, so the runtime needs
    # to know which rows survived the filter.
    frame = frame.with_row_index("__row__")

    params = request.get("params") or {}
    if not isinstance(params, dict):
        raise StrategyError("E_STRATEGY_PARAMS", "params 必须是字典")

    warnings: list[str] = []

    def mask_of(func_name):
        """The boolean mask of one entry point — one flag per panel row."""
        if not func_name:
            return None
        func = namespace.get(func_name)
        if func is None:
            raise StrategyError("E_STRATEGY_ENTRY", f"策略没有声明 {func_name}()")
        try:
            expr = func(frame, params)
        except Exception as exc:  # noqa: BLE001 - the failure must surface
            raise StrategyError(
                "E_STRATEGY_RUNTIME",
                f"{func_name}() 执行失败：{exc}",
            ) from exc
        if expr is None:
            warnings.append(f"{func_name}() 返回 None，按不命中处理")
            return [False] * frame.height
        try:
            kept = frame.filter(expr)
        except Exception as exc:  # noqa: BLE001
            raise StrategyError(
                "E_STRATEGY_RUNTIME",
                f"{func_name}() 返回的表达式不可用：{exc}",
            ) from exc
        survived = set(kept.get_column("__row__").to_list())
        return [index in survived for index in range(frame.height)]

    entry_mask = mask_of(entry)
    exit_mask = mask_of(exit_entry) if exit_entry else None

    return {
        "ok": True,
        "entry_mask": entry_mask or [],
        "exit_mask": exit_mask,
        "warnings": warnings,
    }


# --------------------------------------------------------------------------
# The consistency probe (方案 §7.2 第五条)
# --------------------------------------------------------------------------

# The probe vocabulary — a **closed** set of operators.
#
# ★ Why a closed vocabulary and not a formula: the Python side must be able
#   to recompute exactly the thing the Rust side computed. Handing the Rust
#   host an arbitrary expression would mean shipping a *parser* across the
#   boundary — and then the two hosts would agree by construction rather
#   than by measurement. The five operators below are the ones the plan
#   names as the most likely to drift (rolling boundary, ddof, rank ties,
#   quantile interpolation, shift edges).
PROBE_OPS = {
    "rolling_mean",
    "rolling_std",
    "rolling_sum",
    "cs_rank",
    "cs_zscore",
    "rolling_quantile",
    "shift",
}

# The time-series operators group by instrument; the cross-sectional one
# groups by date. The Rust host computes the same split (§6.4.4 scope).
PROBE_GROUP = {
    "rolling_mean": "symbol",
    "rolling_std": "symbol",
    "rolling_sum": "symbol",
    "cs_rank": "date",
    "cs_zscore": "date",
    "rolling_quantile": "symbol",
    "shift": "symbol",
}


def _probe_expr(spec: dict[str, Any]):
    """The polars expression of one probe — the Python twin of the Rust one."""
    import polars as pl

    op = spec.get("op")
    column = spec.get("column")
    if op not in PROBE_OPS:
        raise StrategyError("E_PROBE_OP", f"未知的探针算子: {op}")
    if not isinstance(column, str) or not column:
        raise StrategyError("E_PROBE_COLUMN", "探针缺少列名")

    col = pl.col(column)
    group = PROBE_GROUP[op]

    if op in ("rolling_mean", "rolling_std", "rolling_sum"):
        window = spec.get("window")
        if not isinstance(window, int) or window < 1:
            raise StrategyError("E_PROBE_WINDOW", f"{op} 的窗口长度必须是正整数")
        # `min_samples=1` — the Rust side's fixed window uses min_periods=1,
        # so the warm-up bars carry a value instead of null.
        fn = {
            "rolling_mean": col.rolling_mean,
            "rolling_std": col.rolling_std,
            "rolling_sum": col.rolling_sum,
        }[op]
        try:
            return fn(window_size=window, min_samples=1).over(group)
        except TypeError:  # pragma: no cover - polars < 1.21
            return fn(window_size=window, min_periods=1).over(group)

    if op == "rolling_quantile":
        window = spec.get("window")
        quantile = spec.get("quantile")
        if not isinstance(window, int) or window < 1:
            raise StrategyError("E_PROBE_WINDOW", "rolling_quantile 的窗口长度必须是正整数")
        if not isinstance(quantile, (int, float)) or not 0.0 <= float(quantile) <= 1.0:
            raise StrategyError("E_PROBE_QUANTILE", "rolling_quantile 的分位点必须在 [0,1]")
        try:
            return col.rolling_quantile(
                float(quantile),
                window_size=window,
                min_samples=1,
                interpolation="linear",
            ).over(group)
        except TypeError:  # pragma: no cover - polars < 1.21
            return col.rolling_quantile(
                float(quantile),
                window_size=window,
                min_periods=1,
                interpolation="linear",
            ).over(group)

    if op == "cs_rank":
        # The cross-sectional rank — ties get the average rank, matching the
        # Rust side's `RankMethod::Average`.
        #
        # ★ `method="average"` is written **explicitly**: the Python
        #   package's default happens to be `average`, but the Rust crate's
        #   `RankOptions::default()` is `dense` — the two disagree on tied
        #   values (three tied rows: Rust says 1/1/1, Python says 2/2/2).
        #   The cross-host probe caught it. Both sides now pin the same
        #   tie-handling so neither drifts with a library default.
        return col.rank(method="average").over(group)

    if op == "cs_zscore":
        # The cross-sectional z score — the Rust side computes it in the
        # `group_by(date).agg(...)` context, where the group statistics
        # broadcast over the group's rows. `std(1)` is ddof=1 on both sides.
        return (col - col.mean().over(group)) / col.std(1).over(group)

    # shift
    period = spec.get("period")
    if not isinstance(period, int) or period < 0:
        raise StrategyError("E_PROBE_PERIOD", "shift 的位移必须是非负整数")
    return col.shift(period).over(group)


def evaluate_consistency(request: dict[str, Any]) -> dict[str, Any]:
    """Recompute the probe columns on this host.

    The Rust host sends the **same input columns** it used, plus the probe
    specifications; this side answers with the recomputed columns so the
    Rust side can compare them element-wise (§7.2 第五条).

    ★ This never runs user code — the probes are a closed vocabulary, so
      the AST gate does not apply here. It also never feeds a strategy:
      the answers only ever reach the comparison.
    """
    import polars as pl

    columns = request.get("columns") or {}
    if not isinstance(columns, dict) or not columns:
        raise StrategyError("E_PROBE_PANEL", "探针面板为空")
    symbols = request.get("symbols") or []
    dates = request.get("dates") or []
    probes = request.get("probes") or []
    if not isinstance(probes, list) or not probes:
        raise StrategyError("E_PROBE_EMPTY", "探针列表为空")
    if len(symbols) != len(dates):
        raise StrategyError("E_PROBE_PANEL", "symbols 与 dates 的长度不一致")

    frame_data = dict(columns)
    frame_data["symbol"] = list(symbols)
    frame_data["date"] = list(dates)
    frame = pl.DataFrame(frame_data)

    exprs = []
    for spec in probes:
        if not isinstance(spec, dict):
            raise StrategyError("E_PROBE_SPEC", "探针规格必须是对象")
        probe_id = spec.get("id")
        if not isinstance(probe_id, str) or not probe_id:
            raise StrategyError("E_PROBE_SPEC", "探针缺少 id")
        exprs.append(_probe_expr(spec).alias(probe_id))

    try:
        out = frame.with_columns(exprs)
    except Exception as exc:  # noqa: BLE001
        raise StrategyError("E_PROBE_EVAL", f"探针求值失败: {exc}") from exc

    answers = {}
    for spec in probes:
        probe_id = spec["id"]
        answers[probe_id] = [
            None if value is None or value != value else float(value)
            for value in out.get_column(probe_id).to_list()
        ]

    return {
        "ok": True,
        "columns": answers,
        "polars_version": pl.__version__,
    }


def handle(request: dict[str, Any]) -> dict[str, Any]:
    """The request handler — never raises, always answers."""
    try:
        if request.get("op") == "consistency":
            return evaluate_consistency(request)
        return evaluate(request)
    except StrategyError as exc:
        return {
            "ok": False,
            "errors": [{"code": exc.code, "message": exc.message}],
        }
    except ModuleNotFoundError as exc:
        # ★ The interpreter is missing a dependency (usually `polars`).
        #   That is an **environment** problem, not a strategy problem —
        #   a traceback wall tells the user nothing they can act on, so
        #   say what is missing and how to get it.
        missing = exc.name or "(unknown)"
        return {
            "ok": False,
            "errors": [
                {
                    "code": "E_STRATEGY_DEPS",
                    "message": (
                        f"策略运行时缺少 Python 依赖 {missing} —— "
                        "在 backend/ 目录执行 make backend-venv"
                        "（或 pip install -r strategy_runtime/requirements.txt）"
                    ),
                }
            ],
        }
    except Exception as exc:  # noqa: BLE001
        return {
            "ok": False,
            "errors": [
                {
                    "code": "E_STRATEGY_INTERNAL",
                    "message": f"{exc}\n{traceback.format_exc(limit=4)}",
                }
            ],
        }


def main() -> int:
    """Read one request from stdin, write one response to stdout."""
    raw = sys.stdin.read()
    try:
        request = json.loads(raw) if raw.strip() else {}
    except json.JSONDecodeError as exc:
        response = {
            "ok": False,
            "errors": [{"code": "E_REQUEST", "message": str(exc)}],
        }
    else:
        response = handle(request)
    # ★ `allow_nan=False` — JSON cannot carry NaN/Infinity, and a payload
    #   carrying them is rejected by the Rust parser. `_json_safe` has
    #   already collapsed them to null.
    sys.stdout.write(json.dumps(_json_safe(response), ensure_ascii=False, allow_nan=False))
    sys.stdout.flush()
    return 0 if response.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
