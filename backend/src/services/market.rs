//! Market board (板块) ranking.
//!
//! The upstream publishes the 申万 industry classification as *universes*
//! (`CN_Equity_SW1_*` / `SW2` / `SW3`), each carrying its constituents.
//! This service turns that into the board ranking the market page shows:
//! every board's equal-weighted average change plus its strongest stock.
//!
//! The constituents change rarely, so they are cached in Redis for a day;
//! the ranking itself is cached for a minute — it moves with the quotes.

use std::sync::Arc;

use redis::AsyncCommands;

use crate::adapters::tickflow::MarketSource;
use crate::error::AppResult;
use crate::models::market::{Board, SectorItem, SectorLeader, SectorResponse, CST};

/// How long the board constituents stay cached.
const BOARDS_TTL: u64 = 86_400;

/// How long a computed ranking stays cached.
const SECTORS_TTL: u64 = 60;

/// Which boards to rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorKind {
    /// Every board the upstream knows.
    All,
    /// The 申万一级行业.
    Industry,
    /// The concept boards — the upstream has none yet.
    Concept,
}

impl SectorKind {
    /// Parse the `kind` query parameter.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "all" | "全部" => Some(Self::All),
            "industry" | "行业" => Some(Self::Industry),
            "concept" | "概念" => Some(Self::Concept),
            _ => None,
        }
    }

    /// The wire name of the kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Industry => "industry",
            Self::Concept => "concept",
        }
    }

    /// The classification levels the kind covers.
    fn levels(self) -> &'static [&'static str] {
        match self {
            Self::All => &["SW1", "SW2", "SW3"],
            Self::Industry => &["SW1"],
            Self::Concept => &[],
        }
    }
}

/// The board ranking service.
pub struct SectorService<'a> {
    pub market: &'a Arc<dyn MarketSource>,
}

impl<'a> SectorService<'a> {
    /// Rank the boards by their average change.
    pub async fn ranking(
        &self,
        kind: SectorKind,
        limit: u32,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<SectorResponse> {
        let mut redis = redis;
        let cache_key = format!("market:sectors:{}:{limit}", kind.as_str());

        // 1. The cached ranking.
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(resp) = serde_json::from_str::<SectorResponse>(&json) {
                    return Ok(resp);
                }
            }
        }

        // 2. The boards and their constituents.
        let boards = self.boards(redis.as_deref_mut()).await?;

        // 3. Aggregate the quotes into the ranking.
        let resp = self.compute(kind, limit, &boards).await?;

        // 4. Cache the ranking.
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> = conn.set_ex(&cache_key, payload, SECTORS_TTL).await;
            }
        }
        Ok(resp)
    }

    /// The boards and their constituents — cached for a day.
    async fn boards(
        &self,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Vec<Board>> {
        let mut redis = redis;
        let cache_key = "market:boards:shenwan";
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(boards) = serde_json::from_str::<Vec<Board>>(&json) {
                    return Ok(boards);
                }
            }
        }
        let boards = self.market.board_constituents().await?;
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&boards) {
                let _: redis::RedisResult<()> = conn.set_ex(&cache_key, payload, BOARDS_TTL).await;
            }
        }
        Ok(boards)
    }

    /// Aggregate the quotes into the board ranking.
    async fn compute(
        &self,
        kind: SectorKind,
        limit: u32,
        boards: &[Board],
    ) -> AppResult<SectorResponse> {
        let levels = kind.levels();
        // The upstream splits one industry across several universe ids
        // (the same name appears with different sub-codes), so the boards
        // are merged by name first.
        let mut merged: Vec<(String, Vec<String>)> = Vec::new();
        for board in boards.iter().filter(|b| levels.contains(&b.level.as_str())) {
            match merged.iter_mut().find(|(name, _)| *name == board.name) {
                Some((_, symbols)) => symbols.extend(board.symbols.iter().cloned()),
                None => merged.push((board.name.clone(), board.symbols.clone())),
            }
        }
        let selected: Vec<(String, Vec<String>)> = merged;
        if selected.is_empty() {
            return Ok(SectorResponse {
                kind: kind.as_str().to_string(),
                items: vec![],
                as_of: chrono::Utc::now().with_timezone(&CST),
            });
        }

        // The change of every stock in the market.
        let changes = self.market.market_changes().await?;

        let mut rows: Vec<SectorItem> = Vec::with_capacity(selected.len());
        for (name, symbols) in selected {
            let mut sum = 0.0f64;
            let mut count = 0u32;
            let mut leader: Option<SectorLeader> = None;
            for symbol in &symbols {
                let Some((name, change_pct)) = changes.get(symbol) else {
                    continue;
                };
                sum += change_pct;
                count += 1;
                if leader
                    .as_ref()
                    .map(|l| change_pct > &l.change_pct)
                    .unwrap_or(true)
                {
                    leader = Some(SectorLeader {
                        code: symbol.clone(),
                        name: name.clone(),
                        change_pct: *change_pct,
                    });
                }
            }
            if count == 0 {
                continue;
            }
            rows.push(SectorItem {
                rank: 0,
                name,
                count,
                change_pct: sum / count as f64,
                leader,
            });
        }

        // The strongest boards first — that is what the page shows.
        rows.sort_by(|a, b| {
            b.change_pct
                .partial_cmp(&a.change_pct)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        rows.truncate(limit as usize);
        for (i, row) in rows.iter_mut().enumerate() {
            row.rank = (i + 1) as u32;
        }

        Ok(SectorResponse {
            kind: kind.as_str().to_string(),
            items: rows,
            as_of: chrono::Utc::now().with_timezone(&CST),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_parses_both_spellings() {
        assert_eq!(SectorKind::parse("all"), Some(SectorKind::All));
        assert_eq!(SectorKind::parse("全部"), Some(SectorKind::All));
        assert_eq!(SectorKind::parse("industry"), Some(SectorKind::Industry));
        assert_eq!(SectorKind::parse("行业"), Some(SectorKind::Industry));
        assert_eq!(SectorKind::parse("concept"), Some(SectorKind::Concept));
        assert_eq!(SectorKind::parse("nope"), None);
    }

    #[test]
    fn industry_covers_the_first_shenwan_level() {
        assert_eq!(SectorKind::Industry.levels(), &["SW1"]);
        assert_eq!(SectorKind::All.levels(), &["SW1", "SW2", "SW3"]);
        assert!(SectorKind::Concept.levels().is_empty());
    }
}
