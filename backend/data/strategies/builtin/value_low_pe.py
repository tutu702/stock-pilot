"""低估值。

市盈率与市净率都低于阈值的价值股。
"""
import polars as pl

META: dict = {
    "id": "value_low_pe",
    "name": "低估值",
    "description": "市盈率与市净率都低于阈值的价值股。",
    "tags": ["价值", "基本面"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "pe_max",
            "label": "市盈率上限",
            "type": "float",
            "default": 15,
            "min": 3,
            "max": 60,
        },
        {
            "id": "pb_max",
            "label": "市净率上限",
            "type": "float",
            "default": 2,
            "min": 0.2,
            "max": 10,
        },
    ],
    "basic_filter": {
        "price_min": 3,
        "price_max": 300,
        "market_cap_min": 1000000000,
        "amount_min": 20000000,
        "exclude_st": True,
        "boards": ["main", "gem", "star", "bse"],
    },
    "scoring": {"pe_ttm": 0.5, "pb": 0.3, "market_cap": 0.2},
    "scoring_directions": {"pe_ttm": "low", "pb": "low"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.1
MAX_HOLD_DAYS = 60
LOOKBACK_DAYS = 60

REQUIRED_FEATURES = {"close", "pe_ttm", "pb", "market_cap"}

RULES = """
1. 市盈率为正且低于上限（默认 15）。
2. 市净率为正且低于上限（默认 2）。
3. 市盈率高于 40 或市净率高于 6 出场；亏损 10% 止损；最长持有 60 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：低估值。"""
    pe_max = float(params.get("pe_max", 15))
    pb_max = float(params.get("pb_max", 2))
    return (
        (pl.col("pe_ttm") > 0)
        & (pl.col("pe_ttm") < pe_max)
        & (pl.col("pb") > 0)
        & (pl.col("pb") < pb_max)
    )


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：估值抬升。"""
    return (pl.col("pe_ttm") > 40) | (pl.col("pb") > 6)
