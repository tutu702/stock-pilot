"""The AKQuant engine driver — the matching kernel behind the backtest.

方案 §8.3 / §8.4：撮合内核是 AKQuant（akquant 0.4.13，MIT，Rust 核心
+ Python 策略）。它的引擎**只能经 Python API 驱动** —— src/lib.rs 里的
mod engine 是私有模块，公开的只是 pyo3 绑定。所以 Rust 侧不直接调它，
而是把面板与信号交给本模块，由本模块跑 AKQuant 并把成交回传。

★ **职责边界（§8.4.1）**：

| 职责 | 归谁 |
| :--- | :--- |
| 选股（entry 判定） | Rust 侧的策略求值（.py 契约） |
| 打分与排序 | Rust score_panel（唯一内核） |
| 候选集合 → 订单 | **本模块的胶水策略**（rebalance_to_topn） |
| 撮合 / T+1 / 涨跌停 / 费用 / 滑点 / 成交量 | **AKQuant** |
| 指标计算与复算 | Rust metrics.rs（AKQuant 的指标只作交叉校验） |

本模块**不是**用户代码 —— 它是引擎侧的固定实现，不接受策略源码，
只接受「已算好的信号」与「已装载好的面板」。
"""

from __future__ import annotations

import datetime as dt
import json
import math
import os
import sys
import traceback
from typing import Any


class EngineError(Exception):
    """A refusal — the request cannot be served."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


def _require_akquant():
    """Import akquant — a missing install is a **configuration error**, not
    a silent fallback. The Rust side maps it to 502 upstream.strategy_runtime.
    """
    try:
        import akquant  # noqa: PLC0415
    except ImportError as exc:  # pragma: no cover - depends on the image
        raise EngineError(
            "E_ENGINE_MISSING",
            f"回测引擎不可用（未安装 akquant）: {exc}",
        ) from exc
    return akquant


def _number(value: Any) -> float | None:
    """A JSON-safe float — NaN/Infinity become null (JSON has no NaN)."""
    if value is None:
        return None
    try:
        number = float(value)
    except (TypeError, ValueError):
        return None
    if math.isnan(number) or math.isinf(number):
        return None
    return number


def _enum_name(value: Any) -> str:
    """The name of an enum value — `OrderSide.Buy` becomes `buy`.

    ★ AKQuant's enums are Rust enums exposed to Python: they carry
      `.name`（Buy）but **not** `.value`（which pandas' enums have）。
      Reading `.value` only would silently yield the class repr —
      `orderside.buy` — and the Rust side would not recognise the side.
    """
    if value is None:
        return ""
    name = getattr(value, "name", None)
    if isinstance(name, str) and name:
        return name.lower()
    raw = getattr(value, "value", None)
    if isinstance(raw, str) and raw:
        return raw.lower()
    text = str(value)
    # `OrderSide.Buy` -> `buy`
    if "." in text:
        text = text.rsplit(".", 1)[1]
    return text.lower()


def _timestamp(value: Any) -> int | None:
    """A nanosecond timestamp — kept **exact**（an int, not a float）。

    AKQuant's `created_at` / `updated_at` are nanoseconds since the epoch.
    As a float they would lose the low digits（1.7e18 doesn't fit a
    f64's 53-bit mantissa exactly）— so they travel as integers.
    """
    if value is None:
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _build_frame(rows: list[dict[str, Any]]):
    """The AKQuant panel.

    ★ **列名映射写死在这一处**（§8.3.2）：AKQuant 的 ChinaStockConfig
      从 bar 的额外列读 limit_up / limit_down，而**键名本身可配**。
      本仓库的日线表里 limit_up / limit_down 是**布尔列**，价格列叫
      limit_up_price / limit_down_price。若把日线表的原名列直接拼进
      面板，引擎会拿到布尔值，涨跌停拦截**形同虚设** —— 而且这是
      「放行」而非报错（§8.3.1 参考价行），属于**静默出错**。

      因此 Rust 侧发来的是 limit_up_price / limit_down_price，
      本模块把它们**改名**成 AKQuant 要的 limit_up / limit_down。
    """
    import polars as pl

    # ★ **布尔列误入面板 → 装载期报错**（§8.3.2 / §13 的 M5 验收项）:
    #   本仓库的日线表里 limit_up / limit_down 是**布尔列**（「是否触及」），
    #   价格列叫 limit_up_price / limit_down_price。若布尔列以原名进了
    #   面板，引擎会拿到布尔值 —— 而引擎对「涨跌停价缺失 / 非法」是
    #   **放行**而不是报错（§8.3.1 的参考价行），于是涨跌停拦截
    #   **静默失效**:回测照跑，净值照出，只是约束全丢了。
    #
    #   所以这里**明确拒绝**。不靠 polars 的类型报错兜底 —— 那只会给
    #   一句「extra column」,没人看得懂是哪根柱错了。
    for row in rows:
        if "limit_up" in row or "limit_down" in row:
            raise EngineError(
                "E_ENGINE_BAD_COLUMN",
                "回测面板里出现了布尔列 limit_up / limit_down —— 引擎要的是"
                "**价格**列(limit_up_price / limit_down_price)",
            )

    # ★ The rename happens **here and nowhere else**（§8.3.2）: the Rust
    #   side sends the price columns under the repository's own names, and
    #   AKQuant reads them under its own. A boolean column that slips
   #   through under the wrong name would make the price limit a no-op —
    #   a **silent** failure（the engine allows the order instead of
    #   refusing it）。
    renamed = []
    for row in rows:
        item = dict(row)
        # The date arrives as an ISO string; AKQuant's panel wants a
        # Datetime column. The conversion happens **here** so the whole
        # pipeline works on one date type.
        item["date"] = dt.datetime.fromisoformat(str(item["date"]))
        item["limit_up"] = item.pop("limit_up_price", None)
        item["limit_down"] = item.pop("limit_down_price", None)
        renamed.append(item)

    schema = {
        "date": pl.Datetime,
        "symbol": pl.Utf8,
        "open": pl.Float64,
        "high": pl.Float64,
        "low": pl.Float64,
        "close": pl.Float64,
        "volume": pl.Float64,
        "limit_up": pl.Float64,
        "limit_down": pl.Float64,
    }
    return pl.DataFrame(renamed, schema=schema).sort(["date", "symbol"])


def _make_config(spec: dict[str, Any]):
    """The AKQuant config — **every parameter is passed explicitly**.

    ★ AKQuant 的两条构造路径默认值不同（§8.3.2），所以能显式传的
      一律显式传：enforce_price_limit / price_limit_mode / t_plus_one /
      lot_size / exit_on_last_bar / commission_rate / min_commission /
      slippage / timezone。
    """
    from akquant.config import BacktestConfig, ChinaStockConfig, StrategyConfig

    slippage = spec.get("slippage") or {"type": "zero"}
    strategy = StrategyConfig(
        initial_cash=float(spec.get("initial_cash", 1_000_000.0)),
        commission_rate=float(spec.get("commission_rate", 0.00025)),
        stamp_tax_rate=float(spec.get("stamp_tax_rate", 0.0)),
        transfer_fee_rate=float(spec.get("transfer_fee_rate", 0.0)),
        min_commission=float(spec.get("min_commission", 5.0)),
        slippage=slippage,
        exit_on_last_bar=bool(spec.get("exit_on_last_bar", True)),
    )
    china = ChinaStockConfig(
        enforce_price_limit=bool(spec.get("enforce_price_limit", True)),
        price_limit_mode=str(spec.get("price_limit_mode", "strict")),
    )
    return BacktestConfig(
        strategy_config=strategy,
        china_stock=china,
        timezone=str(spec.get("timezone", "Asia/Shanghai")),
        days_per_year=int(spec.get("days_per_year", 252)),
        risk_free_rate=float(spec.get("risk_free_rate", 0.0)),
        show_progress=False,
    )


# ============================================================================
# The risk triggers —— 比例 → 价格（**唯一的换算点**）
# ============================================================================
#
# ★ **换算只有这一处**（§8.3.1 的「trail_offset 是绝对价差不是比例」）：
#   触发价依赖**成交价**，而成交价只有引擎知道 —— 所以换算必须在胶水
#   侧。Rust 侧只传**比例**并校验它（0 < pct < 1），**不再**保留第二份
#   实现：两侧各算一次必然对不上（§7.2 的同款纪律）。
#
# ★ 口径（实测，akquant 0.4.13）：
#   | 风控 | 订单形态 | 成交价 |
#   | :--- | :--- | :--- |
#   | 静态止损 | 触发卖单 trigger_price | 跳空 → **开盘价**；盘中触及 → **触发价** |
#   | 静态止盈 | **限价**卖单 price | 触及 → **限价**（跳空高开也只给限价） |
#   | 移动止损 | trail 单 trail_offset（价差） | **触发价** |

PRICE_TICK = 0.01


def _round_to_tick(price: float) -> float:
    """The price on the tick grid —— A 股的最小报价单位是 0.01 元。

    ★ 与 Rust 侧 `rules::round_to_tick` **同一个口径**（四舍五入、
      逢五进位而不是「逢五取偶」）—— Python 的 `round()` 默认是
      banker's rounding，两边会在 x.xx5 上差一个 tick。
    """
    if not math.isfinite(price):
        return price
    scaled = price / PRICE_TICK
    ticks = math.floor(scaled + 0.5) if scaled >= 0 else math.ceil(scaled - 0.5)
    # The float noise of `ticks * PRICE_TICK` (9.2 -> 9.200000000000001)
    # would leak into the order price — round it away.
    return round(ticks * PRICE_TICK, 2)


def _stop_trigger(entry_price: float, stop_loss_pct: float) -> float | None:
    """The static stop-loss trigger price —— entry x (1 - pct).

    ★ A trigger at or below zero is not a stop —— it would trigger on any
      bar. Refuse it instead of arming a broken order.
    """
    if not entry_price or entry_price <= 0 or stop_loss_pct <= 0:
        return None
    trigger = _round_to_tick(entry_price * (1.0 - stop_loss_pct))
    return trigger if trigger > 0 else None


def _take_profit_price(entry_price: float, take_profit_pct: float) -> float | None:
    """The static take-profit limit price —— entry x (1 + pct).

    ★ 止盈是**限价**卖单，不是触发单：触发单只在价格**跌破**触发价时
      成交（那是止损的语义），止盈要的是价格**涨到**触发价。
    """
    if not entry_price or entry_price <= 0 or take_profit_pct <= 0:
        return None
    return _round_to_tick(entry_price * (1.0 + take_profit_pct))


def _trail_offset(reference_price: float, trailing_stop_pct: float) -> float | None:
    """The trailing stop's price offset —— reference x pct.

    ★ AKQuant 的 trail_offset 是**绝对价差（元）不是比例**（§8.3.1）：
      把 0.08 直接传下去等于「距最高点 8 元」—— 对 3 元股是 267% 的
      回撤容忍，对 300 元股是 2.7%。风控形同虚设或过度敏感。
    """
    if not reference_price or reference_price <= 0 or trailing_stop_pct <= 0:
        return None
    offset = reference_price * trailing_stop_pct
    return offset if offset > 0 else None


def _make_strategy(akquant, signals: list[dict[str, Any]], spec: dict[str, Any]):
    """The glue strategy — it turns the candidate set into orders.

    ★ The scores come from **Rust**（score_panel，唯一打分内核）。
      本模块只决定**选哪些**与**买多少** —— 撮合本身是 AKQuant 的。

    ★ **出场是独立的一条通道**（§8.4.1）：liquidate_unmentioned=False
      意味着「没入选的持仓不动」—— 所以「要卖出」不能靠「不进候选」来
      表达（那样卖单根本不会发出去）。Rust 侧把出场的标的放在信号的
      exits 字段里，本模块按表**显式下单**。

    ★ **卖出当日不再买入该票**（§12.2 场景 10）：A 股允许卖出后当日买入，
      但「持有到出场信号」的策略纪律是不再买回 —— 引擎不会替我们做
      这件事（那是**我们的**纪律，不是交易所规则），所以胶水自己拦。

    ★ **风控在撮合里**（§8.4.1 / §13 的 M5 验收）：静态止损、静态止盈、
      移动止损与最长持有期都由本模块**下单** —— 引擎只认订单。
      成交价口径是**实测**的（akquant 0.4.13），不是推断的：
        · 静态止损 = 触发卖单：跳空越过 → 按**开盘价**成交；
          盘中触及 → 按**触发价**成交。
        · 静态止盈 = **限价**卖单：触及 → 按**限价**成交。
        · 移动止损 = 引擎的 trail 单：成交价 = 触发价。
    """
    top_n = int(spec.get("top_n", 10))
    weight_mode = str(spec.get("weight_mode", "equal"))
    liquidate_unmentioned = bool(spec.get("liquidate_unmentioned", False))

    # ── The risk config（比例；Rust 侧只传比例并校验）──
    stop_loss_pct = float(spec.get("stop_loss_pct", 0.0) or 0.0)
    take_profit_pct = float(spec.get("take_profit_pct", 0.0) or 0.0)
    trailing_stop_pct = float(spec.get("trailing_stop_pct", 0.0) or 0.0)
    max_hold_days = int(spec.get("max_hold_days", 0) or 0)
    risk_enabled = bool(
        stop_loss_pct > 0 or take_profit_pct > 0
        or trailing_stop_pct > 0 or max_hold_days > 0
    )

    # signals: [{date: "YYYY-MM-DD", scores: {symbol: score}, exits: [symbol]}]
    by_date: dict[str, dict[str, float]] = {}
    exits_by_date: dict[str, list[str]] = {}
    for row in signals:
        key = str(row.get("date"))
        by_date.setdefault(key, {}).update(
            {str(k): float(v) for k, v in (row.get("scores") or {}).items()}
        )
        exits_by_date.setdefault(key, []).extend(
            str(s) for s in (row.get("exits") or [])
        )

    class GlueStrategy(akquant.Strategy):
        def __init__(self) -> None:
            super().__init__()
            self._dates = sorted(by_date)
            self._index = 0
            # The names sold on this cross-section — they must not be
            # bought back the same day.
            self._sold_today: set[str] = set()
            # ── The risk state ──
            # symbol -> {kind: order_id}
            self._risk_orders: dict[str, dict[str, str]] = {}
            # symbol -> the number of bars the position has been held
            self._hold_bars: dict[str, int] = {}
            # symbol -> the running high (the trail reference)
            self._peak: dict[str, float] = {}
            # symbol -> the trail reference we actually placed the order with
            self._trail_ref: dict[str, float] = {}
            # The names being sold — their risk orders must not be re-armed.
            self._exiting: set[str] = set()

        # ── The cross-section: the exits first, then the entries ──
        def on_cross_section(self, trading_date, timestamp) -> None:
            if self._index >= len(self._dates):
                return
            key = self._dates[self._index]
            self._index += 1
            self._sold_today = set()

            # ── The exits first (the freed cash buys today's entries) ──
            for symbol in exits_by_date.get(key) or []:
                held = (self.positions or {}).get(symbol)
                if not held:
                    continue
                self._exit(symbol, "signal")
                self._sold_today.add(symbol)

            scores = {
                symbol: score
                for symbol, score in (by_date.get(key) or {}).items()
                if symbol not in self._sold_today
            }
            if not scores:
                return
            try:
                self.rebalance_to_topn(
                    scores=scores,
                    top_n=top_n,
                    weight_mode=weight_mode,
                    liquidate_unmentioned=liquidate_unmentioned,
                )
            except Exception as exc:  # noqa: BLE001
                raise RuntimeError(f"rebalance_to_topn failed: {exc}") from exc

        # ── The risk management（每根 bar 一次，只遍历当期持仓）──
        def on_bars(self, batch) -> None:
            if not risk_enabled:
                return
            self._manage_risk(batch)

        # ── The internals ──
        def _manage_risk(self, batch) -> None:
            positions = dict(self.positions or {})

            # ── The reconciliation：真相是引擎的未成交单 ──
            #   我们记的单号可能已经成交或被撤 —— 不对账就会重复挂单，
            #   或者对着一个已经消失的单号撤单。
            open_ids = {
                str(getattr(order, "id", "") or "")
                for order in (self.get_open_orders() or [])
            }
            for symbol, orders in list(self._risk_orders.items()):
                for kind, order_id in list(orders.items()):
                    if order_id not in open_ids:
                        del orders[kind]
                if not orders:
                    del self._risk_orders[symbol]

            # ── The names we no longer hold ──
            #   ★ 陈旧的风控单会卖掉我们**没有**的持仓：出场后风控单还
            #     挂着，等我们重新买回同一只票时，它会把新仓位卖掉 ——
            #     而且**不报错**。所以持仓没了就撤单。
            for symbol in list(self._risk_orders.keys()):
                if symbol not in positions:
                    self._cancel_risk(symbol)
                    self._forget(symbol)

            for symbol in positions:
                if symbol in self._exiting:
                    continue
                bar = batch.get(symbol)
                if bar is None:
                    continue
                held = self._hold_bars.get(symbol, 0) + 1
                self._hold_bars[symbol] = held

                # ── The holding period ──
                if max_hold_days > 0 and held >= max_hold_days:
                    self._exit(symbol, "max_hold")
                    continue

                entry = self._entry_price(symbol)
                if not entry or entry <= 0:
                    continue
                self._arm_static(symbol, entry)
                self._arm_trailing(symbol, entry, bar)

        def _arm_static(self, symbol: str, entry: float) -> None:
            """The static stop loss / take profit —— 两张挂着的卖单。"""
            orders = self._risk_orders.setdefault(symbol, {})
            size = self._size(symbol)
            if size <= 0:
                return
            if "stop_loss" not in orders and stop_loss_pct > 0:
                trigger = _stop_trigger(entry, stop_loss_pct)
                if trigger is not None:
                    receipt = self.sell(
                        symbol, quantity=size,
                        trigger_price=trigger, tag="stop_loss",
                    )
                    self._remember(symbol, "stop_loss", receipt)
            if "take_profit" not in orders and take_profit_pct > 0:
                price = _take_profit_price(entry, take_profit_pct)
                if price is not None:
                    receipt = self.sell(
                        symbol, quantity=size, price=price, tag="take_profit",
                    )
                    self._remember(symbol, "take_profit", receipt)

        def _arm_trailing(self, symbol: str, entry: float, bar) -> None:
            """The trailing stop —— 引擎的 trail 单。

            ★ AKQuant 的 trail_offset 是**绝对价差**，所以比例要先按
              参考位换算 —— 而且**参考位抬高后必须重算**（固定价差 ≠
              固定比例）。
            ★ 参考位 = max(建仓价, 之后每根 bar 的 high)，**含下单当根
              的 high**（实测：下单当根 high 12.5 → 触发价 10.5）。
              所以我们自己记的峰值必须与引擎的口径**一致** —— 不一致
              就会算出两个不同的触发价。
            """
            if trailing_stop_pct <= 0:
                return
            high = float(getattr(bar, "high", 0.0) or 0.0)
            peak = max(self._peak.get(symbol, entry), high, entry)
            self._peak[symbol] = peak
            offset = _trail_offset(peak, trailing_stop_pct)
            if offset is None:
                return
            placed = self._trail_ref.get(symbol)
            if placed is not None and abs(placed - peak) < 1e-9:
                # The reference has not moved — the placed offset is still right.
                return
            size = self._size(symbol)
            if size <= 0:
                return
            if placed is not None:
                # The reference moved → cancel and re-place with the new offset.
                self._cancel_one(symbol, "trailing_stop")
            try:
                receipt = self.place_trailing_stop(
                    symbol=symbol,
                    quantity=size,
                    trail_offset=offset,
                    trail_reference_price=peak,
                    tag="trailing_stop",
                )
            except Exception as exc:  # noqa: BLE001
                raise RuntimeError(
                    f"place_trailing_stop {symbol} failed: {exc}"
                ) from exc
            self._trail_ref[symbol] = peak
            self._remember(symbol, "trailing_stop", receipt)

        def _exit(self, symbol: str, tag: str) -> None:
            """Sell a holding —— and cancel its risk orders **first**.

            ★ 顺序很重要：风控单还挂着的时候出场，风控单就会变成
              **陈旧单** —— 它会卖掉我们重新买回的仓位，而且不报错。
            """
            self._cancel_risk(symbol)
            self._exiting.add(symbol)
            try:
                self.sell(symbol, tag=tag)
            except Exception as exc:  # noqa: BLE001
                raise RuntimeError(
                    f"sell {symbol} ({tag}) failed: {exc}"
                ) from exc

        def _cancel_risk(self, symbol: str) -> None:
            for order_id in (self._risk_orders.pop(symbol, {}) or {}).values():
                try:
                    self.cancel_order(order_id)
                except Exception:  # noqa: BLE001
                    # Already filled or gone — nothing to cancel.
                    pass
            self._trail_ref.pop(symbol, None)

        def _cancel_one(self, symbol: str, kind: str) -> None:
            order_id = (self._risk_orders.get(symbol) or {}).pop(kind, None)
            if not order_id:
                return
            try:
                self.cancel_order(order_id)
            except Exception:  # noqa: BLE001
                pass

        def _remember(self, symbol: str, kind: str, receipt) -> None:
            order_id = getattr(receipt, "primary", None)
            if not order_id:
                return
            self._risk_orders.setdefault(symbol, {})[kind] = str(order_id)

        def _forget(self, symbol: str) -> None:
            self._hold_bars.pop(symbol, None)
            self._peak.pop(symbol, None)
            self._trail_ref.pop(symbol, None)
            self._exiting.discard(symbol)

        def _size(self, symbol: str) -> float:
            return float((self.positions or {}).get(symbol, 0.0) or 0.0)

        def _entry_price(self, symbol: str) -> float | None:
            try:
                detail = self.get_position_detail(symbol)
            except Exception:  # noqa: BLE001
                return None
            price = float(getattr(detail, "avg_price", 0.0) or 0.0)
            return price if price > 0 else None

    return GlueStrategy


def _trade_rows(result: Any) -> list[dict[str, Any]]:
    """The closed trades — one row per round trip."""
    rows: list[dict[str, Any]] = []
    for trade in getattr(result, "trades", []) or []:
        rows.append(
            {
                "symbol": getattr(trade, "symbol", None),
                "entry_price": _number(getattr(trade, "entry_price", None)),
                "exit_price": _number(getattr(trade, "exit_price", None)),
                "quantity": _number(getattr(trade, "quantity", None)),
                "pnl": _number(getattr(trade, "pnl", None)),
                "net_pnl": _number(getattr(trade, "net_pnl", None)),
                "commission": _number(getattr(trade, "commission", None)),
                "exit_reason": getattr(trade, "exit_reason", None),
                "duration_bars": _number(getattr(trade, "duration_bars", None)),
            }
        )
    return rows


def _order_rows(result: Any) -> list[dict[str, Any]]:
    """The orders — one row per order (including the rejected ones)."""
    rows: list[dict[str, Any]] = []
    for order in getattr(result, "orders", []) or []:
        rows.append(
            {
                "symbol": getattr(order, "symbol", None),
                "side": _enum_name(getattr(order, "side", None)),
                "quantity": _number(getattr(order, "quantity", None)),
                "filled_quantity": _number(getattr(order, "filled_quantity", None)),
                "price": _number(getattr(order, "average_filled_price", None)),
                "commission": _number(getattr(order, "commission", None)),
                "status": _enum_name(getattr(order, "status", None)),
                "reject_reason": getattr(order, "reject_reason", None) or "",
                # ★ The tag carries the **exit reason**（signal / stop_loss
                #   / take_profit / trailing_stop / max_hold）。AKQuant 的
                #   trades **不带 exit_reason**（实测为 null），所以没有
                #   tag 的话报告里的出场原因全是空的。
                "tag": getattr(order, "tag", None) or "",
                "created_at": _timestamp(getattr(order, "created_at", None)),
                "updated_at": _timestamp(getattr(order, "updated_at", None)),
            }
        )
    return rows


def _equity_rows(result: Any) -> list[dict[str, Any]]:
    """The daily equity curve."""
    curve = getattr(result, "equity_curve_daily", None)
    if curve is None:
        return []
    rows: list[dict[str, Any]] = []
    for when, value in zip(list(curve.index), list(curve.values)):
        try:
            stamp = float(when.timestamp())
        except AttributeError:
            stamp = None
        rows.append({"ts": stamp, "equity": _number(value)})
    return rows


def _metrics(result: Any) -> dict[str, Any]:
    """AKQuant's own metrics — **cross-check only**.

    ★ The Rust side recomputes the metrics（metrics.rs）；these are for the
      cross-check（§8.5）。The units are AKQuant's: total_return_pct is a
      **percentage**（measured: 2.0 means 2%），max_drawdown is a
      **fraction**，win_rate is a fraction。
    """
    frame = getattr(result, "metrics_df", None)
    if frame is None:
        return {}
    try:
        values = frame["value"].to_dict()
    except Exception:  # noqa: BLE001
        return {}
    keep = (
        "total_return_pct",
        "annualized_return",
        "max_drawdown",
        "max_drawdown_pct",
        "sharpe_ratio",
        "sortino_ratio",
        "calmar_ratio",
        "profit_factor",
        "win_rate",
        "closed_trade_count",
        "avg_trade_bars",
        "total_commission",
        "total_pnl",
        "initial_market_value",
        "end_market_value",
    )
    return {key: _number(values.get(key)) for key in keep}


def run_backtest(request: dict[str, Any]) -> dict[str, Any]:
    """Run one backtest — the whole AKQuant contract in one function."""
    akquant = _require_akquant()

    bars = request.get("bars") or []
    if not bars:
        raise EngineError("E_ENGINE_NO_BARS", "回测面板为空")
    signals = request.get("signals") or []
    spec = request.get("config") or {}

    frame = _build_frame(bars)
    config = _make_config(spec)
    strategy = _make_strategy(akquant, signals, spec)

    try:
        result = akquant.run_backtest(
            data=frame,
            strategy=strategy,
            config=config,
            t_plus_one=bool(spec.get("t_plus_one", True)),
            lot_size=int(spec.get("lot_size", 100)),
        )
    except EngineError:
        raise
    except Exception as exc:  # noqa: BLE001
        raise EngineError("E_ENGINE_RUN", f"回测引擎执行失败: {exc}") from exc

    return {
        "ok": True,
        "trades": _trade_rows(result),
        "orders": _order_rows(result),
        "equity_curve": _equity_rows(result),
        "akquant_metrics": _metrics(result),
        "engine_version": "akquant/0.4.13",
    }


def handle(request: dict[str, Any]) -> dict[str, Any]:
    """The request handler — never raises, always answers."""
    try:
        return run_backtest(request)
    except EngineError as exc:
        return {
            "ok": False,
            "errors": [{"code": exc.code, "message": exc.message}],
        }
    except Exception as exc:  # noqa: BLE001
        return {
            "ok": False,
            "errors": [
                {
                    "code": "E_ENGINE_INTERNAL",
                    "message": f"{exc}\n{traceback.format_exc(limit=4)}",
                }
            ],
        }


def main() -> int:
    """Read one request from stdin, write one response to stdout."""
    raw = sys.stdin.read()
    request: dict[str, Any] = {}
    failure: dict[str, Any] | None = None
    try:
        parsed = json.loads(raw) if raw.strip() else {}
        if not isinstance(parsed, dict):
            raise ValueError("请求体必须是对象")
        request = parsed
    except json.JSONDecodeError as exc:
        failure = {"code": "E_REQUEST", "message": str(exc)}
    except ValueError as exc:
        failure = {"code": "E_REQUEST", "message": str(exc)}

    # ★ **stdout is the protocol channel** — anything else written there
    #   corrupts the answer. AKQuant's logger writes to stdout, so the file
    #   descriptor is redirected to stderr for the whole run and the answer
    #   goes to the saved copy. A `contextlib.redirect_stdout` would not do:
    #   the logger may hold its own reference to the original stream.
    protocol_fd = os.dup(1)
    try:
        os.dup2(2, 1)
        if failure is None:
            response = handle(request)
        else:
            response = {"ok": False, "errors": [failure]}
        payload = json.dumps(response, ensure_ascii=False, allow_nan=False)
    finally:
        os.dup2(protocol_fd, 1)
        os.close(protocol_fd)

    sys.stdout.write(payload)
    sys.stdout.flush()
    return 0 if response.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
