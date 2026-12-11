"""放量突破 20 日均线。

收盘价创 N 日新高，且当日量能高于前 20 日均量的指定倍数。

★ 载体是 ~.py~ 文件（方案 §7.0）：元数据在 META，入场/出场掩码在
   filter / filter_exit 两个入口函数里。因子由 Rust 侧物化成列下发，
   策略只读列，不重算因子（§7.2 的跨宿主一致性纪律）。
"""
import polars as pl

META: dict = {
    "id": "breakout_ma20",
    "name": "放量突破 20 日均线",
    "description": "收盘价创 N 日新高，且当日量能高于前 20 日均量的指定倍数。",
    "tags": ["突破", "量价"],
    "category": "technical",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [
        {
            "id": "period",
            "label": "突破周期",
            "type": "int",
            "default": 20,
            "min": 5,
            "max": 250,
        },
        {
            "id": "vol_multiple",
            "label": "放量倍数",
            "type": "float",
            "default": 1.5,
            "min": 1.0,
            "max": 5.0,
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
    "scoring": {"momentum20": 0.4, "rsi14": 0.3, "vol_ratio_5_20": 0.3},
    "scoring_directions": {"rsi14": "low"},
}

# 表达式后端：入口是 filter(df, params) -> pl.Expr。
EXECUTION_BACKEND = "polars_expr"

STOP_LOSS = 0.08
MAX_HOLD_DAYS = 10
LOOKBACK_DAYS = 60

# high_break / vol_ratio 由 Rust 侧按生效参数物化；ma20 / rsi14 是固定口径。
REQUIRED_FEATURES = {"close", "ma20", "rsi14", "high_break", "vol_ratio"}

RULES = """
1. 收盘价创 N 日新高（high_break > 0）。
2. 5 日均量高于 20 日均量的指定倍数（vol_ratio > vol_multiple）。
3. 通过价格、市值、成交额过滤并排除 ST。
4. 跌破 20 日均线或 RSI > 80 出场；亏损 8% 止损；最长持有 10 个交易日。
"""


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    """入场掩码：放量突破。"""
    vol_multiple = float(params.get("vol_multiple", 1.5))
    return (pl.col("high_break") > 0) & (pl.col("vol_ratio") > vol_multiple)


def filter_exit(df: pl.DataFrame, params: dict) -> pl.Expr:
    """出场掩码：跌破 20 日均线或 RSI 超买。"""
    return (pl.col("close") < pl.col("ma20")) | (pl.col("rsi14") > 80)
