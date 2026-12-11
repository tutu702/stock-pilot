"""量价齐升。

近 5 日均量高于 20 日均量的指定倍数，且当日收阳。
"""
import polars as pl

META: dict = {
    "id": "volume_price_rise",
    "name": "量价齐升",
    "description": "近 5 日均量高于 20 日均量的指定倍数，且当日收阳。",
    "tags": ["量价"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "vol_multiple",
            "label": "放量倍数",
            "type": "float",
            "default": 1.8,
            "min": 1.0,
            "max": 5.0,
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
    "scoring": {"change_pct": 0.4, "vol_ratio_5_20": 0.4, "turnover_pct": 0.2},
}

EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.06
MAX_HOLD_DAYS = 8
LOOKBACK_DAYS = 60

REQUIRED_FEATURES = {"close", "change_pct", "turnover_pct", "vol_ratio"}

RULES = """
1. 5 日均量高于 20 日均量的指定倍数（默认 1.8 倍）。
2. 当日收阳（change_pct > 0）。
3. 单日跌超 3% 或量能萎缩到 0.7 倍以下出场；亏损 6% 止损；最长持有 8 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：量价齐升。"""
    vol_multiple = float(params.get("vol_multiple", 1.8))
    return (pl.col("vol_ratio") > vol_multiple) & (pl.col("change_pct") > 0)


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：放量不足或杀跌。"""
    return (pl.col("change_pct") < -3) | (pl.col("vol_ratio") < 0.7)
