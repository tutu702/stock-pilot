//! Basic filters — the baseline every strategy inherits before its own
//! conditions run.

use super::types::BasicFilter;

/// The board a ticker belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Board {
    /// 沪深主板.
    Main,
    /// 创业板.
    Gem,
    /// 科创板.
    Star,
    /// 北交所.
    Bse,
    /// Anything else (ETFs, indices, bonds).
    Other,
}

impl Board {
    pub fn as_str(self) -> &'static str {
        match self {
            Board::Main => "main",
            Board::Gem => "gem",
            Board::Star => "star",
            Board::Bse => "bse",
            Board::Other => "other",
        }
    }
}

/// Classify a bare ticker by its numeric prefix.
pub fn board_of(code: &str) -> Board {
    let bare = code.get(..6).unwrap_or(code);
    match bare.as_bytes() {
        [b'6', b'8', b'8', ..] | [b'6', b'8', b'9', ..] => Board::Star,
        [b'3', b'0', ..] => Board::Gem,
        [b'9', b'2', ..] | [b'4', ..] | [b'8', ..] => Board::Bse,
        [b'6', ..] => Board::Main,
        [b'0', ..] => Board::Main,
        _ => Board::Other,
    }
}

/// Whether an instrument name marks it as ST / delisted.
pub fn is_st_name(name: &str) -> bool {
    let upper = name.to_uppercase();
    upper.contains("ST") || name.contains('退')
}

/// The instrument facts a filter is evaluated against.
#[derive(Debug, Clone)]
pub struct InstrumentFacts {
    /// Bare ticker.
    pub code: String,
    pub name: String,
    pub asset_type: String,
    pub board: Board,
    pub price: f64,
    /// Traded amount of the latest bar, in yuan.
    pub amount: f64,
    pub turnover_pct: Option<f64>,
    pub market_cap: Option<f64>,
    pub float_cap: Option<f64>,
    pub is_st: bool,
}

impl InstrumentFacts {
    /// Build the facts from raw values, deriving board and ST status.
    pub fn new(
        code: &str,
        name: &str,
        asset_type: &str,
        price: f64,
        amount: f64,
        total_shares: Option<f64>,
        float_shares: Option<f64>,
    ) -> Self {
        InstrumentFacts {
            code: code.to_string(),
            name: name.to_string(),
            asset_type: asset_type.to_string(),
            board: board_of(code),
            price,
            amount,
            turnover_pct: None,
            market_cap: total_shares.map(|s| price * s),
            float_cap: float_shares.map(|s| price * s),
            is_st: is_st_name(name),
        }
    }
}

/// Whether an instrument survives the filter.
pub fn passes(filter: &BasicFilter, facts: &InstrumentFacts) -> bool {
    if let Some(min) = filter.price_min {
        if facts.price < min {
            return false;
        }
    }
    if let Some(max) = filter.price_max {
        if facts.price > max {
            return false;
        }
    }
    if let Some(min) = filter.amount_min {
        if facts.amount < min {
            return false;
        }
    }
    if let Some(max) = filter.amount_max {
        if facts.amount > max {
            return false;
        }
    }
    if let Some(min) = filter.market_cap_min {
        match facts.market_cap {
            Some(cap) if cap >= min => {}
            _ => return false,
        }
    }
    if let Some(max) = filter.market_cap_max {
        match facts.market_cap {
            Some(cap) if cap <= max => {}
            _ => return false,
        }
    }
    if let Some(min) = filter.float_cap_min {
        match facts.float_cap {
            Some(cap) if cap >= min => {}
            _ => return false,
        }
    }
    if let Some(min) = filter.turnover_pct_min {
        match facts.turnover_pct {
            Some(t) if t >= min => {}
            _ => return false,
        }
    }
    if let Some(max) = filter.turnover_pct_max {
        match facts.turnover_pct {
            Some(t) if t <= max => {}
            _ => return false,
        }
    }
    if filter.exclude_st.unwrap_or(false) && facts.is_st {
        return false;
    }
    // The board whitelist only constrains stocks — ETFs and indices have
    // no board in this classification.
    if facts.asset_type == "stock" {
        if let Some(boards) = &filter.boards {
            if !boards.is_empty() && !boards.iter().any(|b| b == facts.board.as_str()) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(code: &str, name: &str, price: f64, amount: f64, cap: Option<f64>) -> InstrumentFacts {
        InstrumentFacts::new(code, name, "stock", price, amount, cap, cap)
    }

    #[test]
    fn boards_are_classified_by_prefix() {
        assert_eq!(board_of("600519"), Board::Main);
        assert_eq!(board_of("000001"), Board::Main);
        assert_eq!(board_of("300750"), Board::Gem);
        assert_eq!(board_of("688981"), Board::Star);
        assert_eq!(board_of("920002"), Board::Bse);
        assert_eq!(board_of("430047"), Board::Bse);
        assert_eq!(board_of("510300"), Board::Other);
    }

    #[test]
    fn st_names_are_detected() {
        assert!(is_st_name("ST康美"));
        assert!(is_st_name("*ST海投"));
        assert!(is_st_name("退市海润"));
        assert!(!is_st_name("贵州茅台"));
    }

    #[test]
    fn price_bounds_are_enforced() {
        let f = BasicFilter {
            price_min: Some(3.0),
            price_max: Some(300.0),
            ..Default::default()
        };
        assert!(!passes(
            &f,
            &facts("600519", "贵州茅台", 2.0, 1e9, Some(1e11))
        ));
        assert!(passes(
            &f,
            &facts("600519", "贵州茅台", 100.0, 1e9, Some(1e11))
        ));
    }

    #[test]
    fn market_cap_floor_drops_unknown_caps() {
        let f = BasicFilter {
            market_cap_min: Some(1e9),
            ..Default::default()
        };
        assert!(!passes(&f, &facts("600519", "贵州茅台", 100.0, 1e9, None)));
        assert!(passes(
            &f,
            &facts("600519", "贵州茅台", 100.0, 1e9, Some(1e10))
        ));
    }

    #[test]
    fn st_stocks_are_excluded_when_asked() {
        let f = BasicFilter {
            exclude_st: Some(true),
            ..Default::default()
        };
        assert!(!passes(
            &f,
            &facts("600001", "ST某某", 10.0, 1e9, Some(1e10))
        ));
    }

    #[test]
    fn board_whitelist_only_applies_to_stocks() {
        let f = BasicFilter {
            boards: Some(vec!["main".to_string()]),
            ..Default::default()
        };
        assert!(!passes(
            &f,
            &facts("300750", "宁德时代", 10.0, 1e9, Some(1e10))
        ));
        let mut etf = facts("510300", "沪深300ETF", 4.0, 1e9, Some(1e10));
        etf.asset_type = "etf".to_string();
        assert!(passes(&f, &etf));
    }

    #[test]
    fn amount_floor_is_enforced() {
        let f = BasicFilter {
            amount_min: Some(2e7),
            ..Default::default()
        };
        assert!(!passes(
            &f,
            &facts("600519", "贵州茅台", 100.0, 1e6, Some(1e10))
        ));
    }
}
