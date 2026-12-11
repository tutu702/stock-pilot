"""海龟通道突破。

收盘价创 55 日新高（海龟经典），用于捕捉趋势启动。
"""
import polars as pl

META: dict = {
    "id": "turtle_breakout",
    "name": "海龟通道突破",
    "description": "收盘价创 55 日新高（海龟经典），用于捕捉趋势启动。",
    "tags": ["突破", "趋势"],
    "category": "pattern",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "period",
            "label": "突破周期",
            "type": "int",
            "default": 55,
            "min": 20,
            "max": 250,
        }
    ],
    "basic_filter": {
        "price_min": 3,
        "price_max": 300,
        "market_cap_min": 1000000000,
        "amount_min": 20000000,
        "exclude_st": True,
        "boards": ["main", "gem", "star", "bse"],
    },
    "scoring": {"momentum20": 0.5, "atr14": 0.3, "vol_ratio_5_20": 0.2},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.1
MAX_HOLD_DAYS = 30
LOOKBACK_DAYS = 90

REQUIRED_FEATURES = {"close", "ma20", "momentum20", "atr14", "vol_ratio_5_20", "high_break", "low_break_20"}

RULES = """
1. 收盘价创 N 日新高（默认 55 日，high_break > 0）。
2. 跌破 20 日低点或跌破 20 日均线出场；亏损 10% 止损；最长持有 30 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：通道突破。"""
    return pl.col("high_break") > 0


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：跌破通道下轨或 20 日均线。"""
    return (pl.col("low_break_20") > 0) | (pl.col("close") < pl.col("ma20"))
