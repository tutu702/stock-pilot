"""MACD 金叉。

DIF 上穿 DEA，且股价站上 20 日均线。

★ 金叉用 lag1_ 列判定：DIF 在**最新一根**上穿 DEA，必须比较上一根的值
   （§7.2 的引擎具名列：lag{n}_{col}）。
"""
import polars as pl

META: dict = {
    "id": "macd_golden_cross",
    "name": "MACD 金叉",
    "description": "DIF 上穿 DEA，且股价站上 20 日均线。",
    "tags": ["MACD", "趋势"],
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
    "scoring": {"macd_hist": 0.4, "momentum20": 0.35, "rsi14": 0.25},
    "scoring_directions": {"rsi14": "low"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.07
MAX_HOLD_DAYS = 15
LOOKBACK_DAYS = 60

REQUIRED_FEATURES = {
    "close",
    "ma20",
    "rsi14",
    "macd_diff",
    "macd_dea",
    "lag1_macd_diff",
    "lag1_macd_dea",
}

RULES = """
1. DIF 在最新一根上穿 DEA（当前 DIF > DEA 且上一根 DIF <= DEA）。
2. 收盘价站上 20 日均线。
3. DIF 下穿 DEA 或 RSI > 75 出场；亏损 7% 止损；最长持有 15 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：MACD 金叉且站上 20 日均线。"""
    golden_cross = (pl.col("macd_diff") > pl.col("macd_dea")) & (
        pl.col("lag1_macd_diff") <= pl.col("lag1_macd_dea")
    )
    return golden_cross & (pl.col("close") > pl.col("ma20"))


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：死叉或 RSI 超买。"""
    dead_cross = (pl.col("macd_diff") < pl.col("macd_dea")) & (
        pl.col("lag1_macd_diff") >= pl.col("lag1_macd_dea")
    )
    return dead_cross | (pl.col("rsi14") > 75)
