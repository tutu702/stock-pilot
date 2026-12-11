"""The strategy runtime's own tests.

Run them with an interpreter that has polars::

    cd backend
    python3 -m unittest discover -s strategy_runtime -p 'test_*.py'

The runtime is the **second** AST gate (§7.9.4) — these tests pin the
refusals as well as the mask evaluation.
"""
import json
import os
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
RUNTIME = os.path.join(HERE, "runtime.py")
BUILTIN = os.path.join(os.path.dirname(HERE), "data", "strategies", "builtin")


def run(request):
    """One request through the runtime's stdin/stdout protocol."""
    proc = subprocess.run(
        [sys.executable, RUNTIME],
        input=json.dumps(request),
        capture_output=True,
        text=True,
    )
    return json.loads(proc.stdout)


def strategy_source(name):
    with open(os.path.join(BUILTIN, name), encoding="utf-8") as handle:
        return handle.read()


class MaskEvaluation(unittest.TestCase):
    def test_the_builtin_breakout_strategy_marks_the_right_rows(self):
        response = run(
            {
                "code": strategy_source("breakout_ma20.py"),
                "params": {"vol_multiple": 1.5},
                "symbols": ["SH600519", "SZ000001", "SH601318"],
                "columns": {
                    "close": [10.0, 20.0, 30.0],
                    "ma20": [9.0, 19.0, 31.0],
                    "rsi14": [55.0, 60.0, 85.0],
                    "high_break": [1.0, 0.0, 1.0],
                    "vol_ratio": [2.0, 1.0, 3.0],
                },
                "entry": "filter",
                "exit": "filter_exit",
            }
        )
        self.assertTrue(response["ok"], response)
        self.assertEqual(response["entry_mask"], [True, False, True])
        self.assertEqual(response["exit_mask"], [False, False, True])

    def test_the_date_column_groups_by_trade_date(self):
        """The panel is date/symbol/<column> (§7.2).

        The date is an **engine-provided column** — a strategy that does
        cross-sectional work (rank over the date) needs it. Without it the
        strategy can only do per-row work.
        """
        code = '''
import polars as pl


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    return pl.col("rsi14").rank(descending=True).over("date") <= 1
'''
        response = run(
            {
                "code": code,
                "params": {},
                "symbols": ["SH600519", "SZ000001", "SH601318"],
                "columns": {"rsi14": [30.0, 10.0, 20.0]},
                # Two symbols on day one, one on day two.
                "dates": ["2024-01-02", "2024-01-02", "2024-01-03"],
                "entry": "filter",
                "exit": None,
            }
        )
        self.assertTrue(response["ok"], response)
        # Day one: the ranks are 1 (30) and 2 (10) → only the first hits.
        # Day two: one row → rank 1 → it hits.
        self.assertEqual(response["entry_mask"], [True, False, True])

    def test_a_date_column_of_the_wrong_length_is_refused(self):
        response = run(
            {
                'code': '''def filter(df, params):
    return df
''',
                "params": {},
                "symbols": ["SH600519", "SZ000001"],
                "columns": {"close": [10.0, 20.0]},
                "dates": ["2024-01-02"],
                "entry": "filter",
                "exit": None,
            }
        )
        self.assertFalse(response["ok"], response)
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_PANEL")

    def test_every_builtin_strategy_evaluates(self):
        names = sorted(n for n in os.listdir(BUILTIN) if n.endswith(".py"))
        self.assertEqual(len(names), 8)
        for name in names:
            with self.subTest(strategy=name):
                response = run(
                    {
                        "code": strategy_source(name),
                        "params": {},
                        "symbols": ["SH600519", "SZ000001"],
                        "columns": {
                            "close": [10.0, 20.0],
                            "ma20": [9.0, 19.0],
                            "ma60": [8.0, 18.0],
                            "rsi14": [55.0, 60.0],
                            "momentum20": [0.1, 0.2],
                            "change_pct": [1.0, 2.0],
                            "turnover_pct": [3.0, 4.0],
                            "high_break": [1.0, 0.0],
                            "low_break_20": [0.0, 1.0],
                            "vol_ratio": [2.0, 1.0],
                            "boll_pos": [1.2, 0.4],
                            "boll_width": [0.08, 0.05],
                            "macd_diff": [0.5, -0.2],
                            "macd_dea": [0.3, 0.1],
                            "lag1_macd_diff": [0.1, 0.4],
                            "lag1_macd_dea": [0.3, 0.0],
                            "pe_ttm": [10.0, 50.0],
                            "pb": [1.0, 7.0],
                            "market_cap": [1e10, 1e10],
                            "atr14": [1.0, 2.0],
                            "vol_ratio_5_20": [2.0, 1.0],
                        },
                        "entry": "filter",
                        "exit": "filter_exit",
                    }
                )
                self.assertTrue(response["ok"], (name, response))
                self.assertEqual(len(response["entry_mask"]), 2)


class TheDailyMaskContract(unittest.TestCase):
    """The 逐日掩码契约 (方案 §7.9.7) — the M4 acceptance gate.

    A hello-world strategy on the polars_expr backend must return a mask
    that is true on **more than one day**. A mask that is only ever true
    once degenerates the backtest into a straight line (one entry, one
    exit) — that is the failure this gate exists to catch.
    """

    STRATEGY = """
import polars as pl

META = {
    "id": "hello",
    "name": "hello",
    "asset_types": ["stock"],
    "timeframes": ["1d"],
    "params": [],
    "scoring": {"rsi14": 1.0},
}

EXECUTION_BACKEND = "polars_expr"
REQUIRED_FEATURES = {"rsi14"}


def filter(df: pl.DataFrame, params: dict) -> pl.Expr:
    return pl.col("rsi14") > 50
"""

    def test_the_mask_is_true_on_more_than_one_day(self):
        # Two instruments over four days; 600519 clears the threshold on
        # days 2 and 3, 000001 never clears it.
        dates = ["2024-01-02", "2024-01-03", "2024-01-04", "2024-01-05"]
        rsi = {
            "600519": [40.0, 60.0, 70.0, 30.0],
            "000001": [40.0, 45.0, 42.0, 41.0],
        }
        rows = []
        for symbol, values in rsi.items():
            for date, value in zip(dates, values):
                rows.append({"symbol": symbol, "date": date, "rsi14": value})

        response = run(
            {
                "code": self.STRATEGY,
                "params": {},
                "symbols": [f"{symbol}|{date}" for symbol in rsi for date in dates],
                "columns": {"rsi14": [value for values in rsi.values() for value in values]},
                "entry": "filter",
            }
        )
        self.assertTrue(response["ok"], response)
        mask = response["entry_mask"]
        self.assertEqual(len(mask), len(rows))
        true_days = sum(1 for hit in mask if hit)
        self.assertGreater(
            true_days,
            1,
            "the daily mask must be true on more than one day "
            "(otherwise the backtest degenerates into a straight line)",
        )
        # Exactly the two days of 600519.
        self.assertEqual(mask, [False, True, True, False, False, False, False, False])


class TheSecondGate(unittest.TestCase):
    def test_a_forbidden_import_is_refused(self):
        response = run(
            {
                "code": "import os\ndef filter(df, params):\n    return df\n",
                "columns": {"close": [1.0]},
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_IMPORT")

    def test_a_from_import_is_refused(self):
        response = run(
            {
                "code": "from os import path\ndef filter(df, params):\n    return df\n",
                "columns": {"close": [1.0]},
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_IMPORT")

    def test_a_forbidden_call_is_refused(self):
        response = run(
            {
                "code": "def filter(df, params):\n    return eval('1')\n",
                "columns": {"close": [1.0]},
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_CALL")

    def test_a_dunder_attribute_is_refused(self):
        response = run(
            {
                "code": "def filter(df, params):\n    return df.__class__\n",
                "columns": {"close": [1.0]},
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_ATTRIBUTE")

    def test_a_syntax_error_is_refused(self):
        response = run({"code": "def filter(df, params)\n    return df\n"})
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_SYNTAX")

    def test_a_missing_entry_point_is_refused(self):
        response = run(
            {
                "code": "META = {'id': 'x'}\ndef other(df, params):\n    return df\n",
                "columns": {"close": [1.0]},
                "entry": "filter",
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_ENTRY")

    def test_a_raising_entry_point_surfaces_the_reason(self):
        response = run(
            {
                "code": "def filter(df, params):\n    raise ValueError('boom')\n",
                "columns": {"close": [1.0]},
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_STRATEGY_RUNTIME")
        self.assertIn("boom", response["errors"][0]["message"])


class TheConsistencyProbe(unittest.TestCase):
    """The cross-host consistency probe (方案 §7.2 第五条).

    The Python side recomputes a fixed set of operator columns so the Rust
    side can compare the two Polars implementations element-wise.
    """

    def probe(self, **overrides):
        request = {
            "op": "consistency",
            "symbols": ["AAA", "AAA", "BBB"],
            "dates": [1, 2, 1],
            "columns": {"close": [10.0, 11.0, 100.0]},
            "probes": [],
        }
        request.update(overrides)
        return run(request)

    def test_the_probe_recomputes_the_requested_columns(self):
        response = self.probe(
            probes=[
                {"id": "rm", "op": "rolling_mean", "column": "close", "window": 2},
                {"id": "sh", "op": "shift", "column": "close", "period": 1},
            ]
        )
        self.assertTrue(response["ok"], response)
        # The rolling window must not cross the instrument boundary.
        self.assertEqual(response["columns"]["rm"], [10.0, 10.5, 100.0])
        self.assertEqual(response["columns"]["sh"], [None, 10.0, None])
        self.assertTrue(response["polars_version"])

    def test_the_cross_sectional_rank_groups_by_date(self):
        response = self.probe(
            probes=[{"id": "rk", "op": "cs_rank", "column": "close"}]
        )
        self.assertTrue(response["ok"], response)
        # Date 1 has two rows (10 and 100) -> ranks 1 and 2; date 2 has one.
        self.assertEqual(response["columns"]["rk"], [1.0, 1.0, 2.0])

    def test_a_tied_rank_takes_the_average(self):
        # The pinned tie convention — the Rust side must agree with it.
        response = self.probe(
            symbols=["AAA", "AAA", "AAA"],
            dates=[1, 1, 1],
            columns={"close": [5.0, 5.0, 5.0]},
            probes=[{"id": "rk", "op": "cs_rank", "column": "close"}],
        )
        self.assertTrue(response["ok"], response)
        self.assertEqual(response["columns"]["rk"], [2.0, 2.0, 2.0])

    def test_an_unknown_operator_is_refused(self):
        response = self.probe(
            probes=[{"id": "x", "op": "no_such_op", "column": "close"}]
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_PROBE_OP")

    def test_an_empty_probe_list_is_refused(self):
        response = self.probe()
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_PROBE_EMPTY")

    def test_the_answer_is_valid_json_even_with_an_undefined_value(self):
        # A zero-variance cross-section makes the z score undefined — the
        # answer must still be JSON the Rust parser accepts (no `NaN`).
        response = self.probe(
            symbols=["AAA"],
            dates=[1],
            columns={"close": [5.0]},
            probes=[{"id": "z", "op": "cs_zscore", "column": "close"}],
        )
        self.assertTrue(response["ok"], response)
        self.assertEqual(response["columns"]["z"], [None])


if __name__ == "__main__":
    unittest.main()
