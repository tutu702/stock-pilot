"""布林带突破。

收盘价站上布林上轨且带宽扩张，捕捉波动放大后的趋势行情。
"""
import polars as pl

META: dict = {
    "id": "boll_breakout",
    "name": "布林带突破",
    "description": "收盘价站上布林上轨且带宽扩张，捕捉波动放大后的趋势行情。",
    "tags": ["突破", "布林"],
    "category": "pattern",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "period",
            "label": "布林周期",
            "type": "int",
            "default": 20,
            "min": 10,
            "max": 120,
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
    "scoring": {"boll_width": 0.4, "momentum20": 0.4, "rsi14": 0.2},
    "scoring_directions": {"rsi14": "low"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.07
MAX_HOLD_DAYS = 12
LOOKBACK_DAYS = 60

# boll_pos / boll_width 由 Rust 侧按生效周期物化。
REQUIRED_FEATURES = {"close", "rsi14", "boll_pos", "boll_width"}

RULES = """
1. 收盘价站上布林上轨（boll_pos > 1）。
2. 布林带宽超过 6%（boll_width > 0.06）。
3. 跌破布林中轨或 RSI > 80 出场；亏损 7% 止损；最长持有 12 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：布林带突破。"""
    return (pl.col("boll_pos") > 1) & (pl.col("boll_width") > 0.06)


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：跌回中轨或 RSI 超买。"""
    return (pl.col("boll_pos") < 0.5) | (pl.col("rsi14") > 80)
