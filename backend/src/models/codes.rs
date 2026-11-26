//! Canonical code format.
//!
//! Two spellings coexist in the project and every layer expects a
//! different one:
//!
//! * **bare ticker** — `300285`. Key of `stock_basic.code` and
//!   `watchlist.code`, the form used in URLs and by the frontend.
//! * **exchange symbol** — `SZ300285`. Key of the quote cache
//!   (`market:snapshot:{symbol}`) and the form the upstream speaks.
//!
//! [`normalize`] accepts either spelling and resolves both at once, so a
//! caller never has to guess which form a downstream layer wants.

/// A code resolved into its two canonical spellings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Code {
    /// Bare 6-digit ticker — `300285`.
    pub bare: String,
    /// Exchange-prefixed symbol — `SZ300285`.
    pub symbol: String,
}

/// Resolve a user-supplied code into its canonical spellings.
///
/// Accepts the bare ticker (`300285`) and the exchange-prefixed form
/// (`SZ300285`). The prefixed form keeps the caller's exchange, so
/// `SH000001` (上证指数) does not collapse onto `SZ000001` (平安银行).
/// Anything else returns `None` — the caller turns that into a 400.
pub fn normalize(code: &str) -> Option<Code> {
    let bytes = code.as_bytes();
    if bytes.len() == 6 && bytes.iter().all(|b| b.is_ascii_digit()) {
        return Some(Code {
            bare: code.to_string(),
            symbol: format!("{}{code}", exchange_of(code)),
        });
    }
    if bytes.len() == 8
        && bytes[0].is_ascii_uppercase()
        && bytes[1].is_ascii_uppercase()
        && bytes[2..].iter().all(|b| b.is_ascii_digit())
    {
        return Some(Code {
            bare: code[2..].to_string(),
            symbol: code.to_string(),
        });
    }
    None
}

/// The daily price limit of a board, in percent.
///
/// | board | limit |
/// |---|---|
/// | 创业板 (300/301) · 科创板 (688) | 20% |
/// | 北交所 (8xxxxx / 4xxxxx / 92xxxx) | 30% |
/// | 主板 (600/601/603/605/000/001/002) | 10% |
///
/// ST stocks have a 5% limit, but the upstream does not flag them — the
/// main-board limit is used for them.
pub fn limit_pct(code: &str) -> f64 {
    let bare = code.get(..6).unwrap_or(code);
    match bare.as_bytes() {
        // 创业板 / 科创板
        [b'3', b'0', b'0' | b'1', ..] | [b'3', b'0', b'2', ..] => 20.0,
        [b'6', b'8', b'8', ..] => 20.0,
        // 北交所
        [b'8', ..] | [b'4', ..] => 30.0,
        [b'9', b'2', ..] => 30.0,
        _ => 10.0,
    }
}

/// Exchange suffix of a bare A-share ticker.
///
/// The mapping mirrors the symbols the upstream publishes.
///
/// | prefix | exchange | examples |
/// |---|---|---|
/// | `6`      | `SH` | 600519 贵州茅台, 688981 中芯国际 |
/// | `5`      | `SH` | 510300 沪深 300 ETF |
/// | `90`     | `SH` | 900xxx B 股 |
/// | `93`     | `SH` | 932000 中证 2000 |
/// | `0`,`3`  | `SZ` | 000001 平安银行, 300433 蓝思科技 |
/// | `1`      | `SZ` | 159xxx ETF, 12xxxx 可转债 |
/// | `2`      | `SZ` | 2xxxxx B 股 |
/// | `97`,`98`| `SZ` | 980015 国证指数 |
/// | `89`,`92`| `BJ` | 899050 北证 50, 920002 万达轴承 |
/// | `4`,`8`  | `BJ` | 4xxxxx / 83xxxx / 87xxxx 北交所 |
pub fn exchange_of(ticker: &str) -> &'static str {
    match ticker.as_bytes() {
        [b'6' | b'5', ..] => "SH",
        [b'9', b'0' | b'3', ..] => "SH",
        [b'9', b'7' | b'8', ..] => "SZ",
        [b'9', ..] => "BJ",
        [b'4' | b'8', ..] => "BJ",
        _ => "SZ",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_ticker_resolves_to_both_spellings() {
        let c = normalize("300285").expect("valid code");
        assert_eq!(c.bare, "300285");
        assert_eq!(c.symbol, "SZ300285");
    }

    #[test]
    fn prefixed_ticker_keeps_the_caller_exchange() {
        let c = normalize("SH600519").expect("valid code");
        assert_eq!(c.bare, "600519");
        assert_eq!(c.symbol, "SH600519");
    }

    #[test]
    fn prefixed_index_does_not_fall_back_to_the_sz_symbol() {
        let c = normalize("SH000001").expect("valid code");
        assert_eq!(c.bare, "000001");
        assert_eq!(c.symbol, "SH000001");
    }

    #[test]
    fn exchange_inferred_from_the_ticker_prefix() {
        assert_eq!(normalize("600519").unwrap().symbol, "SH600519");
        assert_eq!(normalize("688981").unwrap().symbol, "SH688981");
        assert_eq!(normalize("510300").unwrap().symbol, "SH510300");
        assert_eq!(normalize("000001").unwrap().symbol, "SZ000001");
        assert_eq!(normalize("430047").unwrap().symbol, "BJ430047");
        assert_eq!(normalize("300285").unwrap().symbol, "SZ300285");
    }

    #[test]
    fn exchange_matches_the_upstream_symbol_ranges() {
        // 北交所 — 92xxxx stocks, 89xxxx 北证 50.
        assert_eq!(normalize("920002").unwrap().symbol, "BJ920002");
        assert_eq!(normalize("899050").unwrap().symbol, "BJ899050");
        // 国证指数 — 97xxxx / 98xxxx live on SZ.
        assert_eq!(normalize("980015").unwrap().symbol, "SZ980015");
        assert_eq!(normalize("970070").unwrap().symbol, "SZ970070");
        // 中证指数 — 93xxxx lives on SH.
        assert_eq!(normalize("932000").unwrap().symbol, "SH932000");
        // 上交所 B 股.
        assert_eq!(normalize("900901").unwrap().symbol, "SH900901");
    }

    #[test]
    fn malformed_codes_are_rejected() {
        assert!(normalize("").is_none());
        assert!(normalize("30028").is_none()); // too short
        assert!(normalize("3002850").is_none()); // too long
        assert!(normalize("sh600519").is_none()); // lowercase prefix
        assert!(normalize("30028A").is_none()); // non-digit
        assert!(normalize("1H600519").is_none()); // digit where letter expected
        assert!(normalize("SH 600519").is_none()); // space
        assert!(normalize("300285.0").is_none());
    }
}
