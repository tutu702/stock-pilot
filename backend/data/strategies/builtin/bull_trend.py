"""均线多头排列。

短期均线在长期均线之上、股价站上短期均线且中期动量为正。
"""
import polars as pl

META: dict = {
    "id": "bull_trend",
    "name": "均线多头排列",
    "description": "短期均线在长期均线之上、股价站上短期均线且中期动量为正。",
    "tags": ["趋势", "均线"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [],
    "basic_filter": {
        "price_min": 3,
        "price_max": 300,
        "market_cap_min": 1000000000,
        "amount_min": 20000000,
        "exclude_st": True,
        "boards": ["main", "gem", "star", "bse"],
    },
    "scoring": {"momentum20": 0.4, "ma_bias20": 0.35, "rsi14": 0.25},
    "scoring_directions": {"rsi14": "low"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.08
MAX_HOLD_DAYS = 20
LOOKBACK_DAYS = 90

REQUIRED_FEATURES = {"close", "ma20", "ma60", "rsi14", "momentum20"}

RULES = """
1. 20 日均线在 60 日均线之上。
2. 收盘价站上 20 日均线。
3. 20 日动量为正。
4. 跌破 60 日均线或 RSI > 78 出场；亏损 8% 止损；最长持有 20 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：均线多头排列。"""
    return (
        (pl.col("ma20") > pl.col("ma60"))
        & (pl.col("close") > pl.col("ma20"))
        & (pl.col("momentum20") > 0)
    )


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：跌破 60 日均线或 RSI 超买。"""
    return (pl.col("close") < pl.col("ma60")) | (pl.col("rsi14") > 78)
