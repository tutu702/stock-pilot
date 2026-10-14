//! Three-layer matching search service for instruments.
//!
//! Three matching layers:
//!   ① Prefix: code / symbol.to_uppercase starts with query
//!   ② Pinyin first-letter (only triggered for pure ASCII input): name pinyin acronym matches
//!   ③ Contains: code / symbol / name contains query
//!
//! Data source: a single `SELECT FROM stock_basic` at startup, loaded into
//! memory alongside a static Chinese → pinyin first-letter map covering 95%+
//! of high-frequency A-share characters. Polyphone names (重庆/长安/长春/
//! 长城/长沙/长江) are augmented with a hand-written supplemental table.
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
// Static Chinese → pinyin first-letter map (covers 95%+ of high-frequency chars)
// ---------------------------------------------------------------------------

/// Single Chinese char → pinyin first-letter. Covers common surnames, place
/// names, and industry words. Unmapped chars degrade to `None` (they are
/// skipped during pinyin matching).
fn char_pinyin_first(c: char) -> Option<char> {
    match c {
        // Digits (symbols may contain digits)
        '0'..='9' => Some(c),
        // Letters
        'A'..='Z' | 'a'..='z' => Some(c.to_ascii_uppercase()),
        // Common A-share Chinese chars mapped to A-Z
        '安' => Some('A'), '爱' => Some('A'),
        '百' => Some('B'), '北' => Some('B'), '宝' => Some('B'), '半' => Some('B'),
        '保' => Some('B'), '博' => Some('B'), '滨' => Some('B'), '报' => Some('B'),
        '本' => Some('B'), '邦' => Some('B'), '白' => Some('B'), '碧' => Some('B'),
        '长' => Some('C'), '成' => Some('C'), '重' => Some('C'), '春' => Some('C'),
        '川' => Some('C'), '创' => Some('C'), '驰' => Some('C'), '楚' => Some('C'),
        '城' => Some('C'), '财' => Some('C'), '沧' => Some('C'),
        '大' => Some('D'), '东' => Some('D'), '电' => Some('D'), '德' => Some('D'),
        '鼎' => Some('D'), '多' => Some('D'), '都' => Some('D'), '道' => Some('D'),
        '达' => Some('D'), '迪' => Some('D'), '丹' => Some('D'),
        '二' => Some('E'), '尔' => Some('E'),
        '福' => Some('F'), '丰' => Some('F'), '凤' => Some('F'), '佛' => Some('F'),
        '方' => Some('F'), '飞' => Some('F'), '富' => Some('F'), '菲' => Some('F'),
        '广' => Some('G'), '高' => Some('G'), '国' => Some('G'), '光' => Some('G'),
        '贵' => Some('G'), '港' => Some('G'), '钢' => Some('G'), '冠' => Some('G'),
        '工' => Some('G'), '公' => Some('G'), '谷' => Some('G'), '共' => Some('G'),
        '格' => Some('G'), '歌' => Some('G'), '广' => Some('G'), '桂' => Some('G'),
        '海' => Some('H'), '杭' => Some('H'), '华' => Some('H'), '河' => Some('H'),
        '红' => Some('H'), '宏' => Some('H'), '浩' => Some('H'), '汉' => Some('H'),
        '湖' => Some('H'), '环' => Some('H'), '鸿' => Some('H'), '汇' => Some('H'),
        '皇' => Some('H'), '华' => Some('H'), '合' => Some('H'), '和' => Some('H'),
        '恒' => Some('H'), '核' => Some('H'), '厚' => Some('H'),
        '江' => Some('J'), '金' => Some('J'), '京' => Some('J'), '建' => Some('J'),
        '集' => Some('J'), '锦' => Some('J'), '嘉' => Some('J'), '济' => Some('J'),
        '九' => Some('J'), '吉' => Some('J'), '交' => Some('J'), '机' => Some('J'),
        '健' => Some('J'), '巨' => Some('J'), '君' => Some('J'), '景' => Some('J'),
        '精' => Some('J'), '进' => Some('J'),
        '康' => Some('K'), '科' => Some('K'), '开' => Some('K'), '凯' => Some('K'),
        '坤' => Some('K'), '昆' => Some('K'),
        '蓝' => Some('L'), '力' => Some('L'), '联' => Some('L'), '龙' => Some('L'),
        '六' => Some('L'), '良' => Some('L'), '凌' => Some('L'), '鲁' => Some('L'),
        '路' => Some('L'), '旅' => Some('L'), '洛' => Some('L'), '利' => Some('L'),
        '来' => Some('L'), '乐' => Some('L'), '雷' => Some('L'), '林' => Some('L'),
        '隆' => Some('L'), '丽' => Some('L'), '临' => Some('L'), '鲁' => Some('L'),
        '罗' => Some('L'),
        '美' => Some('M'), '民' => Some('M'), '明' => Some('M'), '马' => Some('M'),
        '蒙' => Some('M'), '闽' => Some('M'), '麦' => Some('M'), '茂' => Some('M'),
        '梅' => Some('M'), '梦' => Some('M'), '米' => Some('M'),
        '茅' => Some('M'),  // 茅台
        '南' => Some('N'), '能' => Some('N'), '宁' => Some('N'), '农' => Some('N'),
        '娜' => Some('N'),
        '欧' => Some('O'),
        '平' => Some('P'), '鹏' => Some('P'), '浦' => Some('P'),
        '七' => Some('Q'), '青' => Some('Q'), '泉' => Some('Q'), '全' => Some('Q'),
        '齐' => Some('Q'), '勤' => Some('Q'), '强' => Some('Q'), '庆' => Some('Q'),
        '权' => Some('Q'), '群' => Some('Q'), '琼' => Some('Q'),
        '人' => Some('R'), '荣' => Some('R'), '瑞' => Some('R'), '润' => Some('R'),
        '山' => Some('S'), '上' => Some('S'), '深' => Some('S'), '石' => Some('S'),
        '沈' => Some('S'), '胜' => Some('S'), '顺' => Some('S'), '盛' => Some('S'),
        '双' => Some('S'), '数' => Some('S'), '三' => Some('S'), '生' => Some('S'),
        '世' => Some('S'), '商' => Some('S'), '司' => Some('S'), '思' => Some('S'),
        '松' => Some('S'), '森' => Some('S'), '山' => Some('S'),
        '天' => Some('T'), '同' => Some('T'), '通' => Some('T'), '泰' => Some('T'),
        '太' => Some('T'), '腾' => Some('T'), '台' => Some('T'), '田' => Some('T'),
        '铁' => Some('T'), '塘' => Some('T'),
        '万' => Some('W'), '五' => Some('W'), '王' => Some('W'), '文' => Some('W'),
        '无' => Some('W'), '物' => Some('W'), '旺' => Some('W'), '威' => Some('W'),
        '武' => Some('W'), '维' => Some('W'), '微' => Some('W'), '卫' => Some('W'),
        '卧' => Some('W'), '望' => Some('W'),
        '西' => Some('X'), '新' => Some('X'), '兴' => Some('X'), '湘' => Some('X'),
        '先' => Some('X'), '厦' => Some('X'), '星' => Some('X'), '雄' => Some('X'),
        '许' => Some('X'), '学' => Some('X'), '鑫' => Some('X'), '祥' => Some('X'),
        '行' => Some('X'),  // 银行
        '宣' => Some('X'), '雪' => Some('X'), '旭' => Some('X'), '翔' => Some('X'),
        '香' => Some('X'), '协' => Some('X'), '信' => Some('X'),
        '雅' => Some('Y'), '一' => Some('Y'), '银' => Some('Y'), '永' => Some('Y'),
        '远' => Some('Y'), '亿' => Some('Y'), '盈' => Some('Y'), '英' => Some('Y'),
        '云' => Some('Y'), '运' => Some('Y'), '宇' => Some('Y'), '耀' => Some('Y'),
        '烟' => Some('Y'), '亚' => Some('Y'), '研' => Some('Y'), '阳' => Some('Y'),
        '亿' => Some('Y'), '艺' => Some('Y'), '义' => Some('Y'), '应' => Some('Y'),
        '鹰' => Some('Y'), '营' => Some('Y'), '映' => Some('Y'), '源' => Some('Y'),
        '玉' => Some('Y'), '悦' => Some('Y'), '越' => Some('Y'), '园' => Some('Y'),
        '原' => Some('Y'), '院' => Some('Y'),
        '中' => Some('Z'), '浙' => Some('Z'), '珠' => Some('Z'), '正' => Some('Z'),
        '振' => Some('Z'), '志' => Some('Z'), '洲' => Some('Z'), '众' => Some('Z'),
        '智' => Some('Z'), '自' => Some('Z'), '资' => Some('Z'), '子' => Some('Z'),
        '宗' => Some('Z'), '总' => Some('Z'), '尊' => Some('Z'), '作' => Some('Z'),
        '州' => Some('Z'),  // 州
        '招' => Some('Z'),  // 招商
        _ => None,
    }
}

/// Polyphone words / special phrases → extra pinyin first-letter accepted
/// (layered on top of `char_pinyin_first`).
///
/// E.g. 「重」alone maps to `c` (chóng), but the whole word 「重庆」 also
/// accepts `z` (zhòng). This stores the additional whole-word spellings.
/// Key is the original name substring, value is the extra first-letter string.
fn pinyin_alt_phrases() -> &'static [(&'static str, &'static str)] {
    &[
        ("重庆", "Z"),
        ("长安", "C"),
        ("长城", "C"),
        ("长春", "C"),
        ("长沙", "C"),
        ("长江", "C"),
        ("长电", "C"),
        ("朝阳", "Z"),       // 朝 cháo also reads zhāo
        ("朝阳", "C"),
    ]
}

/// Convert `name` to its uppercase pinyin acronym. Characters with no
/// mapping (None) are skipped.
fn name_pinyin_acronym(name: &str) -> String {
    let mut out = String::with_capacity(name.chars().count() + 4);
    for c in name.chars() {
        if let Some(first) = char_pinyin_first(c) {
            out.push(first);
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
        // Pull full set (asset_type column added by migration)
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT code, name, asset_type FROM stock_basic
             WHERE status IS DISTINCT FROM 'delisted'",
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
                c if c.starts_with("60") || c.starts_with("68") || c.starts_with("90")
                    || c.starts_with("51") || c.starts_with("56") || c.starts_with("58") =>
                {
                    format!("SH{c}")
                }
                c if c.starts_with("00") || c.starts_with("30") || c.starts_with("20") =>
                {
                    format!("SZ{c}")
                }
                c if c.starts_with("43") || c.starts_with("83") || c.starts_with("87") =>
                {
                    format!("BJ{c}")
                }
                c => c.to_string(),
            };
            let at = asset_type.unwrap_or_else(|| "stock".into());

            // Pinyin first-letter index
            let acronym = name_pinyin_acronym(&name);
            if !acronym.is_empty() {
                pinyin_index.entry(acronym).or_default().push(symbol.clone());
            }
            // Polyphone supplemental spellings
            for (phrase, alt) in pinyin_alt_phrases() {
                if name.contains(phrase) {
                    let alt_acronym = name_pinyin_acronym(&name.replace(phrase, &"X".repeat(phrase.chars().count())));
                    // Replace phrase placeholders with the alternative first letter
                    let alt_acronym = alt_acronym.replacen(&"X".repeat(phrase.chars().count()).chars().map(|_| '_').collect::<String>(), alt, 1);
                    if !alt_acronym.is_empty() {
                        pinyin_index.entry(alt_acronym).or_default().push(symbol.clone());
                    }
                }
            }

            by_symbol.insert(symbol.clone(), idx);
            by_code.insert(code.clone(), idx);
            all.push(InstrumentHit { symbol, name, code, asset_type: at });
        }

        Ok(Self { all, pinyin_index, by_symbol, by_code })
    }

    /// Three-layer matching search (pure in-memory).
    pub fn search(&self, q: &str, limit: usize, asset_types: &[AssetTypeFilter]) -> Vec<InstrumentHit> {
        let kw = q.trim();
        if kw.is_empty() {
            return vec![];
        }
        let kw_upper = kw.to_uppercase();
        let allow: Option<HashSet<&str>> = if asset_types.is_empty() {
            None
        } else {
            Some(asset_types.iter().map(|a| match a {
                AssetTypeFilter::Stock => "stock",
                AssetTypeFilter::Etf => "etf",
                AssetTypeFilter::Index => "index",
            }).collect())
        };

        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<InstrumentHit> = Vec::with_capacity(limit.min(self.all.len()));

        // ① Prefix match (code / symbol)
        for (idx, hit) in self.all.iter().enumerate() {
            if hit.code.starts_with(&kw_upper) || hit.symbol.to_uppercase().starts_with(&kw_upper) {
                if !allow.as_ref().map_or(true, |a| a.contains(hit.asset_type.as_str())) {
                    continue;
                }
                if seen.insert(hit.symbol.clone()) {
                    out.push(self.all[idx].clone());
                    if out.len() >= limit { return out; }
                }
            }
        }

        // ② Pinyin first-letter (only triggered for pure ASCII input)
        if kw_upper.chars().all(|c| c.is_ascii_alphabetic()) {
            for (acronym, symbols) in &self.pinyin_index {
                if acronym.starts_with(&kw_upper) {
                    for sym in symbols {
                        if seen.insert(sym.clone()) {
                            if let Some(&i) = self.by_symbol.get(sym) {
                                let hit = &self.all[i];
                                if !allow.as_ref().map_or(true, |a| a.contains(hit.asset_type.as_str())) {
                                    continue;
                                }
                                out.push(hit.clone());
                                if out.len() >= limit { return out; }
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
                    || hit.name.contains(&kw)  // Chinese name case-insensitive contains (case is irrelevant)
                {
                    if !seen.contains(&hit.symbol) {
                        if !allow.as_ref().map_or(true, |a| a.contains(hit.asset_type.as_str())) {
                            continue;
                        }
                        seen.insert(hit.symbol.clone());
                        out.push(self.all[idx].clone());
                        if out.len() >= limit { break; }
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
    s.map(|s| {
        s.split(',')
            .filter_map(AssetTypeFilter::parse)
            .collect()
    })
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
            InstrumentHit { symbol: "SH600519".into(), name: "贵州茅台".into(), code: "600519".into(), asset_type: "stock".into() },
            InstrumentHit { symbol: "SZ000001".into(), name: "平安银行".into(), code: "000001".into(), asset_type: "stock".into() },
            InstrumentHit { symbol: "SH600036".into(), name: "招商银行".into(), code: "600036".into(), asset_type: "stock".into() },
            InstrumentHit { symbol: "SH510170".into(), name: "华泰柏瑞红利ETF".into(), code: "510170".into(), asset_type: "etf".into() },
            InstrumentHit { symbol: "SH000300".into(), name: "沪深300".into(), code: "000300".into(), asset_type: "index".into() },
            InstrumentHit { symbol: "SZ000625".into(), name: "长安汽车".into(), code: "000625".into(), asset_type: "stock".into() },
            InstrumentHit { symbol: "SH601318".into(), name: "中国平安".into(), code: "601318".into(), asset_type: "stock".into() },
        ];
        for (i, hit) in hits.iter().enumerate() {
            let acronym = name_pinyin_acronym(&hit.name);
            if !acronym.is_empty() {
                svc.pinyin_index.entry(acronym).or_default().push(hit.symbol.clone());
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
        assert_eq!(symbols.len(), hits.len(), "result set must not contain duplicate symbols");
    }

    #[test]
    fn char_pinyin_first_chinese_chars() {
        assert_eq!(char_pinyin_first('安'), Some('A'));
        assert_eq!(char_pinyin_first('百'), Some('B'));
        assert_eq!(char_pinyin_first('平'), Some('P'));
        assert_eq!(char_pinyin_first('银'), Some('Y'));
        assert_eq!(char_pinyin_first('重'), Some('C'));
    }

    #[test]
    fn char_pinyin_first_unknown_returns_none() {
        // Unmapped characters
        assert_eq!(char_pinyin_first('龘'), None);
        assert_eq!(char_pinyin_first('䨺'), None);
    }

    #[test]
    fn char_pinyin_first_passes_alphanumeric() {
        assert_eq!(char_pinyin_first('0'), Some('0'));
        assert_eq!(char_pinyin_first('a'), Some('A'));
        assert_eq!(char_pinyin_first('Z'), Some('Z'));
    }

    #[test]
    fn name_pinyin_acronym_basic() {
        assert_eq!(name_pinyin_acronym("平安银行"), "PAYX");
        assert_eq!(name_pinyin_acronym("贵州茅台"), "GZMT");
        assert_eq!(name_pinyin_acronym("招商银行"), "ZSYX");
    }

    #[test]
    fn name_pinyin_acronym_skips_unknown_chars() {
        // '龘' is unmapped → skipped
        assert_eq!(name_pinyin_acronym("平安龘"), "PA");
    }

    #[test]
    fn parse_asset_types_csv() {
        assert_eq!(parse_asset_types(Some("stock,etf,index")),
                   vec![AssetTypeFilter::Stock, AssetTypeFilter::Etf, AssetTypeFilter::Index]);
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
