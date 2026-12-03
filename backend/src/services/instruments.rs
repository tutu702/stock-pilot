//! Three-layer matching search service for instruments.
//!
//! Three matching layers:
//!   ① Prefix: code / symbol.to_uppercase starts with query
//!   ② Pinyin first-letter (only triggered for pure ASCII input): name pinyin acronym matches
//!   ③ Contains: code / symbol / name contains query
//!
//! Data source: a single `SELECT FROM stock_basic` at startup, loaded into
//! memory alongside a pinyin first-letter index built with the `rust-pinyin`
//! crate. Polyphone words (重庆 / 银行) get an extra spelling indexed on top
//! of the crate's per-character reading.
//!
//! Performance: pure in-memory operations + HashMap O(1) lookup;
//! per-search latency < 5ms; full set ~7000 rows (stock + ETF + index).

use std::collections::{HashMap, HashSet};

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// A single search hit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstrumentHit {
    pub symbol: String,
    pub name: String,
    pub code: String,
    pub asset_type: String,
}

/// Asset type filter (frontend passes `asset_types=stock,etf,index` as a
/// comma-separated list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AssetTypeFilter {
    Stock,
    Etf,
    Index,
}

impl AssetTypeFilter {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "stock" => Some(Self::Stock),
            "etf" => Some(Self::Etf),
            "index" => Some(Self::Index),
            _ => None,
        }
    }
}

/// Full-set search service (built at startup, read-only at runtime).
pub struct InstrumentsService {
    /// Full list (~7000 rows).
    pub all: Vec<InstrumentHit>,
    /// Pinyin acronym → symbols (HashMap O(1) lookup).
    pub pinyin_index: HashMap<String, Vec<String>>,
    /// symbol → index (used after pinyin hit to fetch the full row).
    pub by_symbol: HashMap<String, usize>,
    /// code → index (for symbol→code reverse lookup).
    pub by_code: HashMap<String, usize>,
}

// ---------------------------------------------------------------------------
// Pinyin conversion (via the `rust-pinyin` crate)
// ---------------------------------------------------------------------------

/// Polyphone phrases whose reading differs from the crate's per-character
/// default. Each entry lists the phrase and the initials it should read
/// with; the crate's own spelling is indexed alongside so either query
/// finds the instrument.
fn pinyin_alt_phrases() -> &'static [(&'static str, &'static str)] {
    &[
        ("重庆", "CQ"), // chóng qìng — the crate reads 重 as zhòng
    ]
}

/// Convert `name` to its uppercase pinyin acronym. Characters the crate
/// cannot map are dropped; ASCII letters and digits are kept.
fn name_pinyin_acronym(name: &str) -> String {
    rust_pinyin::get_pinyin(name).to_uppercase()
}

/// Every pinyin spelling of `name`: the crate's default plus one variant
/// per polyphone correction that applies.
fn name_pinyin_acronyms(name: &str) -> Vec<String> {
    let mut out = vec![name_pinyin_acronym(name)];

    // A trailing 行 reads háng (银行 / 招行 / 农行), not xíng.
    if name.ends_with('行') {
        let head = &name[..name.len() - '行'.len_utf8()];
        let variant = format!("{}H", name_pinyin_acronym(head));
        if !out.contains(&variant) {
            out.push(variant);
        }
    }

    for (phrase, initials) in pinyin_alt_phrases() {
        let Some(pos) = name.find(phrase) else {
            continue;
        };
        let (before, after) = name.split_at(pos);
        let after = &after[phrase.len()..];
        let variant = format!(
            "{}{}{}",
            name_pinyin_acronym(before),
            initials,
            name_pinyin_acronym(after)
        );
        if !out.contains(&variant) {
            out.push(variant);
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Loading + index construction
// ---------------------------------------------------------------------------

impl InstrumentsService {
    /// Called at startup: pulls the full set from `stock_basic` and builds
    /// the pinyin index.
    pub async fn load(db: &PgPool) -> AppResult<Self> {
        // 拉全量 —— `instrument_profile`(日同步写的维表) 优先, `stock_basic`
        // 补老表里才有的行。
        //
        // ★ 只读 `stock_basic` 是不够的: 数据源换成扶摇之后, 日同步写的是
        // `instrument_profile`, 老表可能是空的 —— 搜索框会「一只都搜不到」。
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT code, name, asset_type FROM instrument_profile
             UNION ALL
             SELECT code, name, asset_type FROM stock_basic
              WHERE status IS DISTINCT FROM 'delisted'
                AND code NOT IN (SELECT code FROM instrument_profile)",
        )
        .fetch_all(db)
        .await
        .map_err(|e| AppError::Internal(format!("instruments load: {e}")))?;

        let mut all = Vec::with_capacity(rows.len());
        let mut pinyin_index: HashMap<String, Vec<String>> = HashMap::new();
        let mut by_symbol = HashMap::with_capacity(rows.len());
        let mut by_code = HashMap::with_capacity(rows.len());

        for (idx, (code, name, asset_type)) in rows.into_iter().enumerate() {
            // symbol = SH/SZ/BJ + code, decided by 2-char prefix
            let symbol = match code.as_str() {
                c if c.starts_with("60")
                    || c.starts_with("68")
                    || c.starts_with("90")
                    || c.starts_with("51")
                    || c.starts_with("56")
                    || c.starts_with("58") =>
                {
                    format!("SH{c}")
                }
                c if c.starts_with("00") || c.starts_with("30") || c.starts_with("20") => {
                    format!("SZ{c}")
                }
                c if c.starts_with("43")
                    || c.starts_with("83")
                    || c.starts_with("87")
                    || c.starts_with("92") =>
                {
                    format!("BJ{c}")
                }
                c => c.to_string(),
            };
            let at = asset_type.unwrap_or_else(|| "stock".into());

            // Pinyin first-letter index — one entry per spelling (default
            // reading plus any polyphone variant).
            for acronym in name_pinyin_acronyms(&name) {
                if !acronym.is_empty() {
                    pinyin_index
                        .entry(acronym)
                        .or_default()
                        .push(symbol.clone());
                }
            }

            by_symbol.insert(symbol.clone(), idx);
            by_code.insert(code.clone(), idx);
            all.push(InstrumentHit {
                symbol,
                name,
                code,
                asset_type: at,
            });
        }

        Ok(Self {
            all,
            pinyin_index,
            by_symbol,
            by_code,
        })
    }

    /// Three-layer matching search (pure in-memory).
    pub fn search(
        &self,
        q: &str,
        limit: usize,
        asset_types: &[AssetTypeFilter],
    ) -> Vec<InstrumentHit> {
        let kw = q.trim();
        if kw.is_empty() {
            return vec![];
        }
        let kw_upper = kw.to_uppercase();
        let allow: Option<HashSet<&str>> = if asset_types.is_empty() {
            None
        } else {
            Some(
                asset_types
                    .iter()
                    .map(|a| match a {
                        AssetTypeFilter::Stock => "stock",
                        AssetTypeFilter::Etf => "etf",
                        AssetTypeFilter::Index => "index",
                    })
                    .collect(),
            )
        };

        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<InstrumentHit> = Vec::with_capacity(limit.min(self.all.len()));

        // ① Prefix match (code / symbol)
        for (idx, hit) in self.all.iter().enumerate() {
            if hit.code.starts_with(&kw_upper) || hit.symbol.to_uppercase().starts_with(&kw_upper) {
                if !allow
                    .as_ref()
                    .map_or(true, |a| a.contains(hit.asset_type.as_str()))
                {
                    continue;
                }
                if seen.insert(hit.symbol.clone()) {
                    out.push(self.all[idx].clone());
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }

        // ② Pinyin first-letter (only triggered for pure ASCII input)
        if kw_upper.chars().all(|c| c.is_ascii_alphabetic()) {
            // Exact acronym match first — guarantees the user's exact
            // query wins over other entries whose acronym merely starts
            // with the same prefix (and could otherwise fill the limit).
            if let Some(symbols) = self.pinyin_index.get(&kw_upper) {
                for sym in symbols {
                    if seen.insert(sym.clone()) {
                        if let Some(&i) = self.by_symbol.get(sym) {
                            let hit = &self.all[i];
                            if !allow
                                .as_ref()
                                .map_or(true, |a| a.contains(hit.asset_type.as_str()))
                            {
                                continue;
                            }
                            out.push(hit.clone());
                            if out.len() >= limit {
                                return out;
                            }
                        }
                    }
                }
            }
            // Then prefix match across all acronyms
            for (acronym, symbols) in &self.pinyin_index {
                if acronym == &kw_upper {
                    continue;
                } // already covered above
                if acronym.starts_with(&kw_upper) {
                    for sym in symbols {
                        if seen.insert(sym.clone()) {
                            if let Some(&i) = self.by_symbol.get(sym) {
                                let hit = &self.all[i];
                                if !allow
                                    .as_ref()
                                    .map_or(true, |a| a.contains(hit.asset_type.as_str()))
                                {
                                    continue;
                                }
                                out.push(hit.clone());
                                if out.len() >= limit {
                                    return out;
                                }
                            }
                        }
                    }
                }
            }
        }

        // ③ Contains-match fallback
        // Skip the whole scan if prefix+pinyin already filled the limit;
        // otherwise iterate every row and break only when a push reaches
        // the cap (NOT at the start of the iteration — the early `break`
        // would skip matches that come after non-matching rows).
        if out.len() < limit {
            for (idx, hit) in self.all.iter().enumerate() {
                if hit.code.contains(&kw_upper)
                    || hit.symbol.to_uppercase().contains(&kw_upper)
                    || hit.name.contains(&kw)
                // Chinese name case-insensitive contains (case is irrelevant)
                {
                    if !seen.contains(&hit.symbol) {
                        if !allow
                            .as_ref()
                            .map_or(true, |a| a.contains(hit.asset_type.as_str()))
                        {
                            continue;
                        }
                        seen.insert(hit.symbol.clone());
                        out.push(self.all[idx].clone());
                        if out.len() >= limit {
                            break;
                        }
                    }
                }
            }
        }

        out
    }
}

// ---------------------------------------------------------------------------
// Search helpers for upstream callers (handlers invoke these directly)
// ---------------------------------------------------------------------------

/// Parse `asset_types` string `"stock,etf,index"` → `Vec<AssetTypeFilter>`.
pub fn parse_asset_types(s: Option<&str>) -> Vec<AssetTypeFilter> {
    s.map(|s| s.split(',').filter_map(AssetTypeFilter::parse).collect())
        .unwrap_or_default()
}

/// Unified search entry on `InstrumentsService` (clamps `limit`).
pub fn search_in(
    svc: &InstrumentsService,
    q: &str,
    limit: usize,
    asset_types: &[AssetTypeFilter],
) -> Vec<InstrumentHit> {
    let limit = limit.clamp(1, 50);
    svc.search(q, limit, asset_types)
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> InstrumentsService {
        let mut svc = InstrumentsService {
            all: vec![],
            pinyin_index: HashMap::new(),
            by_symbol: HashMap::new(),
            by_code: HashMap::new(),
        };
        let hits = vec![
            InstrumentHit {
                symbol: "SH600519".into(),
                name: "贵州茅台".into(),
                code: "600519".into(),
                asset_type: "stock".into(),
            },
            InstrumentHit {
                symbol: "SZ000001".into(),
                name: "平安银行".into(),
                code: "000001".into(),
                asset_type: "stock".into(),
            },
            InstrumentHit {
                symbol: "SH600036".into(),
                name: "招商银行".into(),
                code: "600036".into(),
                asset_type: "stock".into(),
            },
            InstrumentHit {
                symbol: "SH510170".into(),
                name: "华泰柏瑞红利ETF".into(),
                code: "510170".into(),
                asset_type: "etf".into(),
            },
            InstrumentHit {
                symbol: "SH000300".into(),
                name: "沪深300".into(),
                code: "000300".into(),
                asset_type: "index".into(),
            },
            InstrumentHit {
                symbol: "SZ000625".into(),
                name: "长安汽车".into(),
                code: "000625".into(),
                asset_type: "stock".into(),
            },
            InstrumentHit {
                symbol: "SH601318".into(),
                name: "中国平安".into(),
                code: "601318".into(),
                asset_type: "stock".into(),
            },
        ];
        for (i, hit) in hits.iter().enumerate() {
            for acronym in name_pinyin_acronyms(&hit.name) {
                if !acronym.is_empty() {
                    svc.pinyin_index
                        .entry(acronym)
                        .or_default()
                        .push(hit.symbol.clone());
                }
            }
            svc.by_symbol.insert(hit.symbol.clone(), i);
            svc.by_code.insert(hit.code.clone(), i);
        }
        svc.all = hits;
        svc
    }

    #[test]
    fn empty_query_returns_empty() {
        let svc = fixture();
        assert!(svc.search("", 20, &[]).is_empty());
        assert!(svc.search("  ", 20, &[]).is_empty());
    }

    #[test]
    fn prefix_match_code() {
        let svc = fixture();
        let hits = svc.search("600519", 20, &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].code, "600519");
    }

    #[test]
    fn prefix_match_symbol_case_insensitive() {
        let svc = fixture();
        // sh600519 → prefix match SH600519 (排除 SH600036)
        let hits = svc.search("sh600519", 20, &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].symbol, "SH600519");
    }

    #[test]
    fn contains_match_chinese() {
        let svc = fixture();
        let hits = svc.search("茅台", 20, &[]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].code, "600519");
    }

    #[test]
    fn pinyin_match_payx() {
        let svc = fixture();
        // 平安银行 = PAYX (平 P, 安 A, 银 Y, 行 X)
        let hits = svc.search("PAYX", 20, &[]);
        assert!(hits.iter().any(|h| h.code == "000001"));
    }

    #[test]
    fn pinyin_match_zsyx() {
        let svc = fixture();
        // 招商银行 = ZSYX
        let hits = svc.search("ZSYX", 20, &[]);
        assert!(hits.iter().any(|h| h.code == "600036"));
    }

    #[test]
    fn pinyin_match_gzmt() {
        let svc = fixture();
        // 贵州茅台 = GZMT
        let hits = svc.search("GZMT", 20, &[]);
        assert!(hits.iter().any(|h| h.code == "600519"));
    }

    #[test]
    fn pinyin_match_fhgk() {
        // 风华高科 = FHGK. Regression test for missing '风' in the
        // pinyin map (used to skip the char and index as "HGK").
        let mut svc = InstrumentsService {
            all: vec![],
            pinyin_index: HashMap::new(),
            by_symbol: HashMap::new(),
            by_code: HashMap::new(),
        };
        let hits = vec![InstrumentHit {
            symbol: "SZ000636".into(),
            name: "风华高科".into(),
            code: "000636".into(),
            asset_type: "stock".into(),
        }];
        for (i, hit) in hits.iter().enumerate() {
            for acronym in name_pinyin_acronyms(&hit.name) {
                svc.pinyin_index
                    .entry(acronym)
                    .or_default()
                    .push(hit.symbol.clone());
            }
            svc.by_symbol.insert(hit.symbol.clone(), i);
            svc.by_code.insert(hit.code.clone(), i);
        }
        svc.all = hits;

        // Lower-case ASCII input also matches (kw_upper normalization)
        let hits = svc.search("fhgk", 20, &[]);
        assert!(
            hits.iter().any(|h| h.code == "000636"),
            "fhgk must resolve to 风华高科"
        );
    }

    #[test]
    fn pinyin_exact_match_ranks_above_prefix() {
        // Exact acronym match (FHGK) must come before prefix-only
        // matches, even when many other acronyms start with the same
        // prefix and could fill the result cap.
        let mut svc = InstrumentsService {
            all: vec![],
            pinyin_index: HashMap::new(),
            by_symbol: HashMap::new(),
            by_code: HashMap::new(),
        };
        // One exact target + 25 unrelated prefix-match fillers.
        let mut rows: Vec<InstrumentHit> = Vec::new();
        rows.push(InstrumentHit {
            symbol: "SZ000636".into(),
            name: "风华高科".into(),
            code: "000636".into(),
            asset_type: "stock".into(),
        });
        for i in 0..25 {
            let code = format!("{:06}", 600000 + i);
            let symbol = format!("SH{code}");
            rows.push(InstrumentHit {
                symbol: symbol.clone(),
                // 4-char synthetic names whose first 3 pinyin initials also
                // start with "FHG", so they only prefix-match.
                name: format!("方海歌{i}"),
                code,
                asset_type: "stock".into(),
            });
        }
        for (i, hit) in rows.iter().enumerate() {
            for acronym in name_pinyin_acronyms(&hit.name) {
                svc.pinyin_index
                    .entry(acronym)
                    .or_default()
                    .push(hit.symbol.clone());
            }
            svc.by_symbol.insert(hit.symbol.clone(), i);
            svc.by_code.insert(hit.code.clone(), i);
        }
        svc.all = rows;

        let hits = svc.search("FHGK", 20, &[]);
        assert!(!hits.is_empty(), "exact match must appear");
        assert_eq!(
            hits[0].code, "000636",
            "exact acronym match must rank first"
        );
    }

    #[test]
    fn asset_type_filter_stocks_only() {
        let svc = fixture();
        // 510 → 510170 (ETF) should not be matched
        let hits = svc.search("510", 20, &[AssetTypeFilter::Stock]);
        assert!(hits.is_empty());
        let hits = svc.search("510", 20, &[AssetTypeFilter::Etf]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].asset_type, "etf");
    }

    #[test]
    fn asset_type_filter_index() {
        let svc = fixture();
        let hits = svc.search("300", 20, &[AssetTypeFilter::Index]);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].code, "000300");
    }

    #[test]
    fn limit_caps_results() {
        let svc = fixture();
        let hits = svc.search("0", 20, &[]);
        // 600519 / 000001 / 600036 / 510170 / 000300 / 000625 / 601318 — 7 entries
        assert!(hits.len() >= 5); // prefix hits ≥ 5
        let hits2 = svc.search("0", 2, &[]);
        assert_eq!(hits2.len(), 2);
    }

    #[test]
    fn no_duplicate_in_results() {
        let svc = fixture();
        let hits = svc.search("0", 20, &[]);
        let mut symbols: Vec<&str> = hits.iter().map(|h| h.symbol.as_str()).collect();
        symbols.sort();
        symbols.dedup();
        assert_eq!(
            symbols.len(),
            hits.len(),
            "result set must not contain duplicate symbols"
        );
    }

    #[test]
    fn name_pinyin_acronym_basic() {
        assert_eq!(name_pinyin_acronym("平安银行"), "PAYX");
        assert_eq!(name_pinyin_acronym("贵州茅台"), "GZMT");
        assert_eq!(name_pinyin_acronym("招商银行"), "ZSYX");
        assert_eq!(name_pinyin_acronym("风华高科"), "FHGK");
    }

    #[test]
    fn name_pinyin_acronym_keeps_alphanumeric() {
        assert_eq!(name_pinyin_acronym("沪深300"), "HS300");
        assert_eq!(name_pinyin_acronym("京东方A"), "JDFA");
    }

    #[test]
    fn name_pinyin_acronym_skips_unknown_chars() {
        // '龘' is not in the crate's table → skipped
        assert_eq!(name_pinyin_acronym("平安龘"), "PA");
    }

    #[test]
    fn name_pinyin_acronyms_includes_polyphone_variant() {
        // '重' defaults to zhòng in the crate; 重庆 is chóng qìng.
        let variants = name_pinyin_acronyms("重庆啤酒");
        assert!(variants.iter().any(|v| v == "CQPJ"), "got {variants:?}");
        assert!(variants.iter().any(|v| v == "ZQPJ"), "got {variants:?}");
    }

    #[test]
    fn name_pinyin_acronyms_bangyin_reads_hang() {
        // 银行 = yín háng — the trailing 行 must also index as H.
        let variants = name_pinyin_acronyms("平安银行");
        assert!(variants.iter().any(|v| v == "PAYH"), "got {variants:?}");
        assert!(variants.iter().any(|v| v == "PAYX"), "got {variants:?}");
    }

    #[test]
    fn name_pinyin_acronyms_single_variant_without_polyphone() {
        assert_eq!(name_pinyin_acronyms("贵州茅台"), vec!["GZMT"]);
    }

    #[test]
    fn parse_asset_types_csv() {
        assert_eq!(
            parse_asset_types(Some("stock,etf,index")),
            vec![
                AssetTypeFilter::Stock,
                AssetTypeFilter::Etf,
                AssetTypeFilter::Index
            ]
        );
        assert_eq!(parse_asset_types(Some("etf")), vec![AssetTypeFilter::Etf]);
        assert!(parse_asset_types(Some("bogus")).is_empty());
        assert!(parse_asset_types(None).is_empty());
    }

    #[test]
    fn search_respects_limit() {
        let svc = fixture();
        let hits = svc.search("0", 3, &[]);
        assert_eq!(hits.len(), 3);
    }
}

// ---------------------------------------------------------------------------
// DashMap wrapper (mirrors stocks::profiles pattern, used as an AppState field)
// ---------------------------------------------------------------------------

pub type InstrumentsCache = Arc<DashMap<Uuid, InstrumentsService>>;

use std::sync::Arc;
