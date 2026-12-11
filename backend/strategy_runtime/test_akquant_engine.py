"""The AKQuant engine driver's tests.

Run them with an interpreter that has polars **and akquant**::

    cd backend
    python3 -m unittest discover -s strategy_runtime -p 'test_*.py'

★ The engine is the **matching kernel**（方案 §8.3 / §8.4）—— these tests
  pin the behaviour the Rust side depends on: the price-limit columns are
  prices（not flags）、the gap fill uses the next bar's open、and a missing
  engine fails loudly instead of returning an empty report。
"""

import json
import os
import subprocess
import sys
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ENGINE = os.path.join(HERE, "akquant_engine.py")


def _has_akquant() -> bool:
    try:
        import akquant  # noqa: F401
    except ImportError:
        return False
    return True


def run(request):
    """One request through the engine's stdin/stdout protocol."""
    proc = subprocess.run(
        [sys.executable, ENGINE],
        input=json.dumps(request),
        capture_output=True,
        text=True,
    )
    return json.loads(proc.stdout)


def bars():
    """Three instruments over four days.

    Day 2 gaps up hard (10.0 -> 13.0) so the fill price is observable.
    """
    rows = []
    days = ("2024-01-02", "2024-01-03", "2024-01-04", "2024-01-05")
    for i, day in enumerate(days):
        for symbol, base in (("600519", 10.0), ("000001", 20.0), ("000002", 30.0)):
            close = base + i
            rows.append(
                {
                    "date": day,
                    "symbol": symbol,
                    "open": close,
                    "high": close + 0.3,
                    "low": close - 0.2,
                    "close": close,
                    "volume": 1_000_000.0,
                    # Headroom above the limit: the day-2 open (base + 1)
                    # would otherwise sit *at* the limit-up price and the
                    # engine would (correctly) refuse the buy.
                    "limit_up_price": base * 1.1 + 1.0,
                    "limit_down_price": base * 0.9 - 1.0,
                }
            )
    return rows


def config(**overrides):
    spec = {
        "initial_cash": 1_000_000.0,
        "commission_rate": 0.00025,
        "stamp_tax_rate": 0.0005,
        "transfer_fee_rate": 0.00001,
        "min_commission": 5.0,
        "top_n": 1,
        "weight_mode": "equal",
        "enforce_price_limit": True,
        "price_limit_mode": "strict",
        "t_plus_one": True,
        "lot_size": 100,
        "exit_on_last_bar": True,
        "days_per_year": 252,
        "risk_free_rate": 0.0,
        "timezone": "Asia/Shanghai",
    }
    spec.update(overrides)
    return spec


@unittest.skipUnless(_has_akquant(), "akquant is not installed")
class TheEngine(unittest.TestCase):
    def test_the_engine_answers_with_orders_and_an_equity_curve(self):
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0, "000001": 50.0}}
                ],
                "config": config(),
            }
        )
        self.assertTrue(response["ok"], response)
        self.assertTrue(response["orders"], "必须有成交单")
        self.assertTrue(response["equity_curve"], "必须有净值曲线")
        self.assertEqual(response["engine_version"], "akquant/0.4.13")

    def test_the_candidate_set_decides_what_is_bought(self):
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0, "000001": 50.0}}
                ],
                "config": config(top_n=1),
            }
        )
        self.assertTrue(response["ok"], response)
        bought = {o["symbol"] for o in response["orders"] if o["side"] == "buy"}
        self.assertEqual(bought, {"600519"}, "top_n=1 时只应买分数最高的那只")

    def test_a_limit_up_price_blocks_the_buy(self):
        # The limit-up price sits *at* the close, and `strict` mode refuses
        # a buy at the limit (方案 §8.3.1).
        rows = bars()
        for row in rows:
            if row["symbol"] == "600519":
                row["limit_up_price"] = row["close"]
        response = run(
            {
                "bars": rows,
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0}}
                ],
                "config": config(),
            }
        )
        self.assertTrue(response["ok"], response)
        filled = [o for o in response["orders"] if o["side"] == "buy" and o["filled_quantity"]]
        self.assertEqual(filled, [], "触及涨停价时不该成交")

    def test_the_exit_list_sells_the_holding(self):
        # ★ 出场是**独立**的一条通道（§8.4.1）：`liquidate_unmentioned=False`
        #   意味着「没入选的持仓不动」，所以「要卖出」不能靠「不进候选」
        #   来表达（那样卖单根本不会发出去）。胶水策略按表**显式下单**。
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0}},
                    {"date": "2024-01-03", "scores": {}, "exits": ["600519"]},
                ],
                "config": config(top_n=1),
            }
        )
        self.assertTrue(response["ok"], response)
        sold = [o for o in response["orders"] if o["side"] == "sell"]
        self.assertTrue(sold, "出场信号必须真的发出卖单")
        self.assertEqual({o["symbol"] for o in sold}, {"600519"})

    def test_a_sold_name_is_not_bought_back_the_same_day(self):
        # ★ 卖出当日不再买回该票（§12.2 场景 10）：A 股允许卖出后当日买入，
        #   但「持有到出场信号」的策略纪律是不再买回。引擎不会替我们做这件事，
        #   所以胶水自己拦。
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0}},
                    {
                        "date": "2024-01-03",
                        "scores": {"600519": 90.0},
                        "exits": ["600519"],
                    },
                ],
                "config": config(top_n=1),
            }
        )
        self.assertTrue(response["ok"], response)
        buys = [o for o in response["orders"] if o["side"] == "buy"]
        self.assertEqual(
            len(buys),
            1,
            "卖出当日不得再买回同一只票",
        )

    def test_the_equity_curve_is_daily(self):
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0}}
                ],
                "config": config(),
            }
        )
        self.assertTrue(response["ok"], response)
        self.assertEqual(len(response["equity_curve"]), 4, "四个交易日应有四个净值点")

    def test_the_akquant_metrics_are_returned_for_the_cross_check(self):
        response = run(
            {
                "bars": bars(),
                "signals": [
                    {"date": "2024-01-02", "scores": {"600519": 90.0}}
                ],
                "config": config(),
            }
        )
        self.assertTrue(response["ok"], response)
        metrics = response["akquant_metrics"]
        # The units are AKQuant's: total_return_pct is a percentage,
        # max_drawdown a fraction (measured, not guessed).
        self.assertIn("total_return_pct", metrics)
        self.assertIn("max_drawdown", metrics)
        self.assertGreaterEqual(metrics["total_return_pct"], 0.0)
        self.assertLessEqual(abs(metrics["max_drawdown"]), 1.0)


class TheEngineRefusals(unittest.TestCase):
    """The refusals — a broken request must not produce a report."""

    def test_an_empty_panel_is_refused(self):
        response = run({"bars": [], "signals": [], "config": config()})
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_ENGINE_NO_BARS")

    def test_a_boolean_limit_column_is_refused(self):
        # ★ 布尔列误入面板 → **装载期报错**（§8.3.2）:引擎对「涨跌停价
        #   非法」是**放行**而不是报错,所以布尔列一旦以原名进了面板,
        #   涨跌停拦截就**静默失效** —— 回测照跑,净值照出,只是约束全丢了。
        rows = bars()
        for row in rows:
            row["limit_up"] = True
            row.pop("limit_up_price", None)
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                "config": config(),
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_ENGINE_BAD_COLUMN")

    def test_a_boolean_limit_down_column_is_refused(self):
        rows = bars()
        for row in rows:
            row["limit_down"] = False
            row.pop("limit_down_price", None)
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                "config": config(),
            }
        )
        self.assertFalse(response["ok"])
        self.assertEqual(response["errors"][0]["code"], "E_ENGINE_BAD_COLUMN")

    @unittest.skipUnless(_has_akquant(), "akquant is not installed")
    def test_a_panel_without_the_limit_prices_still_runs(self):
        # The limit prices are optional — a panel without them simply has
        # no price limit to enforce.
        rows = bars()
        for row in rows:
            row.pop("limit_up_price", None)
            row.pop("limit_down_price", None)
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                "config": config(),
            }
        )
        self.assertTrue(response["ok"], response)


if __name__ == "__main__":
    unittest.main()


def risk_bars(path, symbol="600519"):
    """One instrument over the given (open, high, low, close) path."""
    rows = []
    days = [
        "2024-01-02",
        "2024-01-03",
        "2024-01-04",
        "2024-01-05",
        "2024-01-08",
        "2024-01-09",
    ]
    for i, (o, h, l, c) in enumerate(path):
        rows.append(
            {
                "date": days[i],
                "symbol": symbol,
                "open": o,
                "high": h,
                "low": l,
                "close": c,
                "volume": 1_000_000.0,
                # The limit prices are wide enough never to interfere.
                "limit_up_price": 100.0,
                "limit_down_price": 1.0,
            }
        )
    return rows


def flat(n=6, price=10.0):
    """n bars that never move."""
    return [(price, price, price, price) for _ in range(n)]


def orders_of(response):
    return (response.get("orders") or [])


def filled_sells(response, tag=None):
    out = []
    for order in orders_of(response):
        if order.get("side") != "sell":
            continue
        if not order.get("filled_quantity"):
            continue
        if tag is not None and order.get("tag") != tag:
            continue
        out.append(order)
    return out


class TheRiskConversion(unittest.TestCase):
    """The percentage -> price conversion (比例 → 价格，**唯一的一处**).

    ★ 换算只有这一处：触发价依赖**成交价**，而成交价只有引擎知道 ——
      所以 Rust 侧只传比例并校验它，不留第二份实现（§8.3.1）。
    """

    def test_the_stop_trigger_is_the_entry_minus_the_percentage(self):
        from akquant_engine import _stop_trigger

        self.assertEqual(_stop_trigger(10.0, 0.08), 9.2)
        self.assertEqual(_stop_trigger(100.0, 0.08), 92.0)

    def test_the_take_profit_price_is_the_entry_plus_the_percentage(self):
        from akquant_engine import _take_profit_price

        self.assertEqual(_take_profit_price(10.0, 0.30), 13.0)
        self.assertEqual(_take_profit_price(33.33, 0.10), 36.66)

    def test_the_triggers_land_on_the_tick_grid(self):
        from akquant_engine import _stop_trigger

        self.assertEqual(_stop_trigger(10.005, 0.08), 9.2)
        self.assertEqual(_stop_trigger(9.999, 0.08), 9.2)

    def test_a_disabled_risk_has_no_price(self):
        from akquant_engine import (
            _stop_trigger,
            _take_profit_price,
            _trail_offset,
        )

        self.assertIsNone(_stop_trigger(10.0, 0.0))
        self.assertIsNone(_take_profit_price(10.0, 0.0))
        self.assertIsNone(_trail_offset(10.0, 0.0))

    def test_an_unusable_entry_price_has_no_price(self):
        from akquant_engine import _stop_trigger, _trail_offset

        self.assertIsNone(_stop_trigger(0.0, 0.08))
        self.assertIsNone(_stop_trigger(-1.0, 0.08))
        self.assertIsNone(_trail_offset(0.0, 0.08))

    def test_a_stop_at_or_below_zero_is_refused(self):
        from akquant_engine import _stop_trigger

        # 止损 200% → 触发价为负 —— 那不是止损，那是「任何一根 bar 都触发」。
        self.assertIsNone(_stop_trigger(10.0, 2.0))

    def test_the_trail_offset_is_a_price_difference_not_a_percentage(self):
        from akquant_engine import _trail_offset

        # ★ 「trail_offset 是绝对价差不是比例」的那条红线：同样 8%，
        #   10 元的票是 0.8 元，100 元的票是 8 元。
        self.assertAlmostEqual(_trail_offset(10.0, 0.08), 0.8)
        self.assertAlmostEqual(_trail_offset(100.0, 0.08), 8.0)

    def test_the_trail_offset_is_recomputed_as_the_reference_rises(self):
        from akquant_engine import _trail_offset

        before = _trail_offset(10.0, 0.08)
        after = _trail_offset(12.0, 0.08)
        self.assertAlmostEqual(after - before, 0.16)


@unittest.skipUnless(_has_akquant(), "akquant is not installed")
class TheMeasuredFillSemantics(unittest.TestCase):
    """The fill prices — **measured** on akquant 0.4.13, not inferred.

    ★ 这些就是 §12.2.1 的 P1/P2/P3/P7 —— 之前「没测过」的断言现在
      有了实测的依据（方案 §12.2 场景 7/8 的期望值来源）。
    """

    def test_a_gap_through_the_stop_fills_at_the_open(self):
        # 触发价 9.0，开盘跳到 8.0 → **按开盘价成交**（不是触发价）。
        rows = risk_bars(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (8.0, 8.5, 7.5, 8.0),
                (8.0, 8.0, 8.0, 8.0),
                (8.0, 8.0, 8.0, 8.0),
            ]
        )
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                # 建仓价 10.0 → 止损 10% → 触发价 9.0
                "config": config(stop_loss_pct=0.10),
            }
        )
        self.assertTrue(response["ok"], response)
        sells = filled_sells(response, tag="stop_loss")
        self.assertEqual(len(sells), 1, response["orders"])
        self.assertAlmostEqual(float(sells[0]["price"]), 8.0, places=6)

    def test_an_intraday_touch_fills_at_the_trigger(self):
        # 触发价 9.0，当日最低 8.5 → **按触发价成交**。
        rows = risk_bars(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.2, 8.5, 9.5),
                (9.5, 9.5, 9.0, 9.2),
                (9.2, 9.2, 9.2, 9.2),
            ]
        )
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                # 建仓价 10.0 → 止损 10% → 触发价 9.0
                "config": config(stop_loss_pct=0.10),
            }
        )
        self.assertTrue(response["ok"], response)
        sells = filled_sells(response, tag="stop_loss")
        self.assertEqual(len(sells), 1, response["orders"])
        self.assertAlmostEqual(float(sells[0]["price"]), 9.0, places=6)

    def test_a_limit_sell_fills_at_the_open_when_the_open_is_better(self):
        # 止盈是**限价**卖单：开盘价优于限价时**按开盘价成交**（实测）。
        # ★ 之前那条探针的样本恰好「开盘价 = 限价」，把两种口径混成
        #   了 —— 所以这里必须用「开盘价明显优于限价」的样本。
        rows = risk_bars(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (13.5, 13.5, 13.0, 13.2),
                (13.2, 13.2, 13.2, 13.2),
                (13.2, 13.2, 13.2, 13.2),
            ]
        )
        response = run(
            {
                "bars": rows,
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                # 建仓价 10.0 → 止盈 30% → 限价 13.0
                "config": config(take_profit_pct=0.30),
            }
        )
        self.assertTrue(response["ok"], response)
        sells = filled_sells(response, tag="take_profit")
        self.assertEqual(len(sells), 1, response["orders"])
        # 开盘价 13.5 优于限价 13.0 → 按开盘价成交
        self.assertAlmostEqual(float(sells[0]["price"]), 13.5, places=6)


@unittest.skipUnless(_has_akquant(), "akquant is not installed")
class TheRiskControls(unittest.TestCase):
    """The risk controls — 静态止损 / 止盈 / 移动止损 / 最长持有期。

    ★ 走的是**胶水策略**的完整路径：Rust 侧传比例 → 胶水换算成价格
      → 引擎撮合 → 出场原因由**订单的 tag** 承载。
    """

    def _run(self, path, **risk):
        spec = config()
        spec.update(risk)
        response = run(
            {
                "bars": risk_bars(path),
                "signals": [{"date": "2024-01-02", "scores": {"600519": 90.0}}],
                "config": spec,
            }
        )
        self.assertTrue(response["ok"], response)
        return response

    def test_the_static_stop_loss_fires_at_the_trigger(self):
        response = self._run(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.2, 9.0, 9.5),
                (9.5, 9.5, 9.0, 9.2),
                (9.2, 9.2, 9.2, 9.2),
                (9.2, 9.2, 9.2, 9.2),
            ],
            stop_loss_pct=0.08,
        )
        sells = filled_sells(response, tag="stop_loss")
        self.assertEqual(len(sells), 1, response["orders"])
        # 建仓价 10.0 → 触发价 9.20
        self.assertAlmostEqual(float(sells[0]["price"]), 9.2, places=6)

    def test_the_static_take_profit_fires_at_the_limit(self):
        # ★ 止盈是**限价**卖单：开盘价优于限价时按**开盘价**成交（实测）。
        response = self._run(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 10.0, 10.0, 10.0),
                (13.5, 13.5, 13.0, 13.2),
                (13.2, 13.2, 13.2, 13.2),
                (13.2, 13.2, 13.2, 13.2),
                (13.2, 13.2, 13.2, 13.2),
            ],
            take_profit_pct=0.30,
        )
        sells = filled_sells(response, tag="take_profit")
        self.assertEqual(len(sells), 1, response["orders"])
        # 建仓价 10.0 → 限价 13.00；当日开盘 13.5 更优 → 按开盘价成交
        self.assertAlmostEqual(float(sells[0]["price"]), 13.5, places=6)

    def test_the_trailing_stop_fires_below_the_peak(self):
        # 参考位 = 12.0（最高价）→ 价差 0.96 → 触发价 11.04
        response = self._run(
            [
                (10.0, 10.0, 10.0, 10.0),
                (10.0, 12.0, 10.0, 12.0),
                (12.0, 12.0, 10.5, 11.0),
                (11.0, 11.0, 11.0, 11.0),
                (11.0, 11.0, 11.0, 11.0),
                (11.0, 11.0, 11.0, 11.0),
            ],
            trailing_stop_pct=0.08,
        )
        sells = filled_sells(response, tag="trailing_stop")
        self.assertEqual(len(sells), 1, response["orders"])

    def test_the_max_hold_days_closes_the_position(self):
        response = self._run(
            flat(6),
            max_hold_days=2,
        )
        sells = filled_sells(response, tag="max_hold")
        self.assertEqual(len(sells), 1, response["orders"])

    def test_without_a_risk_config_nothing_is_armed(self):
        response = self._run(flat(6))
        self.assertEqual(filled_sells(response), [], response["orders"])

