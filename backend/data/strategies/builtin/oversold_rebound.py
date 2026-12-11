"""超跌反弹。

RSI 低于指定阈值且当日收阳，寻找短线反弹。
"""
import polars as pl

META: dict = {
    "id": "oversold_rebound",
    "name": "超跌反弹",
    "description": "RSI 低于指定阈值且当日收阳，寻找短线反弹。",
    "tags": ["超跌", "反弹"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "rsi_threshold",
            "label": "RSI 阈值",
            "type": "int",
            "default": 30,
            "min": 10,
            "max": 50,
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
    "scoring": {"rsi14": 0.5, "momentum20": 0.3, "turnover_pct": 0.2},
    "scoring_directions": {"rsi14": "low"},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.05
MAX_HOLD_DAYS = 5
LOOKBACK_DAYS = 60

REQUIRED_FEATURES = {"close", "change_pct", "rsi14", "momentum20", "turnover_pct"}

RULES = """
1. RSI 低于指定阈值（默认 30）。
2. 当日收阳（change_pct > 0）。
3. RSI 回升到 60 以上出场；亏损 5% 止损；最长持有 5 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：超跌且收阳。"""
    threshold = float(params.get("rsi_threshold", 30))
    return (pl.col("rsi14") < threshold) & (pl.col("change_pct") > 0)


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：RSI 修复到位。"""
    return pl.col("rsi14") > 60
