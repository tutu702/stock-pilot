//! The strategy pool — the user-owned strategies that live in Postgres.
//!
//! The file registry holds the built-in strategies; this module holds the
//! ones a user wrote. Both are merged into one lookup space before a run,
//! so the engine does not care where a strategy came from.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

use super::registry::{parse_document, LoadError, RegisteredStrategy};
use super::types::{
    ParamSpec, ScoreDirection, StrategyCategory, StrategyDefinition, StrategySource,
};

/// One row of the `strategy` table.
#[derive(Debug, Clone)]
pub struct PoolRow {
    pub id: Uuid,
    pub owner_id: Option<Uuid>,
    pub slug: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub category: String,
    pub is_public: bool,
    pub definition: Value,
    pub tags: Vec<String>,
    pub author: String,
    /// The .py carrier of this strategy, when it has one (§7.0).
    pub code_path: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PoolRow {
    /// The id the engine and the API use — the slug, or the row uuid when
    /// the row predates the slug column.
    pub fn strategy_id(&self) -> String {
        match &self.slug {
            Some(slug) if !slug.is_empty() => slug.clone(),
            _ => self.id.to_string(),
        }
    }
}

/// What the pool list shows for one strategy.
#[derive(Debug, Clone)]
pub struct PoolItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: StrategyCategory,
    pub tags: Vec<String>,
    pub author: String,
    pub source: StrategySource,
    pub is_public: bool,
    pub can_edit: bool,
    pub star_count: usize,
    pub starred: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    pub asset_types: Vec<String>,
    pub timeframes: Vec<String>,
    pub research_only: bool,
    pub params: Vec<ParamSpec>,
    pub scoring: BTreeMap<String, f64>,
    pub scoring_directions: BTreeMap<String, ScoreDirection>,
}

/// The input of a pool write.
#[derive(Debug, Clone, Default)]
pub struct PoolInput {
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub is_public: Option<bool>,
    /// The engine part of the strategy document.
    pub document: Value,
}

/// Load the strategies the user owns plus the public ones.
pub async fn load_rows(db: &PgPool, user_id: Uuid) -> AppResult<Vec<PoolRow>> {
    let rows: Vec<(
        Uuid,
        Option<Uuid>,
        Option<String>,
        String,
        Option<String>,
        String,
        bool,
        Value,
        Vec<String>,
        String,
        Option<String>,
        DateTime<Utc>,
        DateTime<Utc>,
    )> = sqlx::query_as(
        "SELECT s.id, s.owner_id, s.slug, s.name, s.description, s.type, s.is_public,
                s.definition, s.tags, COALESCE(u.nickname, ''), s.code_path,
                s.created_at, s.updated_at
         FROM strategy s
         LEFT JOIN users u ON u.id = s.owner_id
         WHERE s.owner_id = $1 OR s.is_public = TRUE
         ORDER BY s.updated_at DESC",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("load pool: {e}")))?;

    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                owner_id,
                slug,
                name,
                description,
                category,
                is_public,
                definition,
                tags,
                author,
                code_path,
                created_at,
                updated_at,
            )| PoolRow {
                id,
                owner_id,
                slug,
                name,
                description,
                category,
                is_public,
                definition,
                tags,
                author,
                code_path,
                created_at,
                updated_at,
            },
        )
        .collect())
}

/// Turn a pool row into the definition the engine evaluates.
pub fn to_definition(row: &PoolRow) -> Result<StrategyDefinition, String> {
    let mut value = row.definition.clone();
    if !value.is_object() {
        value = json!({});
    }
    value["id"] = json!(row.strategy_id());
    value["name"] = json!(row.name);
    value["description"] = json!(row.description.clone().unwrap_or_default());
    value["tags"] = json!(row.tags);
    value["category"] = json!(row.category);
    parse_document(&value)
}

/// The pool rows as engine entries. Rows that fail to parse are reported
/// as load errors instead of breaking the registry.
pub fn to_registered(
    rows: Vec<PoolRow>,
    strategy_root: &std::path::Path,
) -> (Vec<RegisteredStrategy>, Vec<LoadError>) {
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for row in rows {
        // A row with a .py carrier is served by the **file** registry -- the
        // file is the source of truth (§7.0), the row only points at it.
        if let Some(path) = &row.code_path {
            if !path.is_empty() {
                // ★ `code_path` is **relative to STRATEGY_DIR** (方案 §9.1)
                //   —— the existence check has to resolve it against the
                //   strategy root. Resolving it against the process CWD
                //   silently reports「载体文件不存在」for every row whose
                //   path is relative, and the strategy then vanishes from
                //   the pool.
                let full = strategy_root.join(path);
                if full.exists() {
                    continue;
                }
                errors.push(LoadError {
                    file: format!("strategy:{}", row.strategy_id()),
                    error: format!("载体文件不存在: {}", full.display()),
                });
                continue;
            }
        }
        match to_definition(&row) {
            Ok(def) => out.push(RegisteredStrategy {
                def,
                source: StrategySource::Custom,
                path: std::path::PathBuf::new(),
            }),
            Err(error) => errors.push(LoadError {
                file: format!("strategy:{}", row.strategy_id()),
                error,
            }),
        }
    }
    (out, errors)
}

/// How often each strategy was starred.
pub async fn star_counts(db: &PgPool) -> AppResult<HashMap<String, usize>> {
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT strategy_id, count(*) FROM strategy_star GROUP BY strategy_id")
            .fetch_all(db)
            .await
            .map_err(|e| AppError::Internal(format!("star counts: {e}")))?;
    Ok(rows.into_iter().map(|(id, n)| (id, n as usize)).collect())
}

/// The strategies the user starred.
pub async fn starred_ids(db: &PgPool, user_id: Uuid) -> AppResult<HashSet<String>> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT strategy_id FROM strategy_star WHERE user_id = $1")
            .bind(user_id)
            .fetch_all(db)
            .await
            .map_err(|e| AppError::Internal(format!("starred ids: {e}")))?;
    Ok(ids.into_iter().collect())
}

/// When each strategy last ran for the user.
pub async fn last_runs(db: &PgPool, user_id: Uuid) -> AppResult<HashMap<String, DateTime<Utc>>> {
    let rows: Vec<(String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT strategy_id, max(as_of) FROM strategy_cache WHERE user_id = $1 GROUP BY strategy_id",
    )
    .bind(user_id)
    .fetch_all(db)
    .await
    .map_err(|e| AppError::Internal(format!("last runs: {e}")))?;
    Ok(rows.into_iter().collect())
}

/// Assemble the pool list out of the file registry and the database rows.
pub async fn build_list(
    db: &PgPool,
    file_registry: &super::registry::Registry,
    user_id: Uuid,
    strategy_root: &std::path::Path,
) -> AppResult<(Vec<PoolItem>, Vec<LoadError>)> {
    let rows = load_rows(db, user_id).await?;
    let (db_strategies, mut load_errors) = to_registered(rows.clone(), strategy_root);

    let counts = star_counts(db).await?;
    let starred = starred_ids(db, user_id).await?;
    let last_runs = last_runs(db, user_id).await?;

    let mut items: Vec<PoolItem> = Vec::new();

    for strategy in file_registry.strategies.values() {
        let id = strategy.def.id.clone();
        let author = if strategy.source == StrategySource::Builtin {
            "系统".to_string()
        } else {
            "AI 生成".to_string()
        };
        items.push(PoolItem {
            star_count: counts.get(&id).copied().unwrap_or(0),
            starred: starred.contains(&id),
            last_run_at: last_runs.get(&id).copied(),
            updated_at: Utc::now(),
            id,
            name: strategy.def.name.clone(),
            description: strategy.def.description.clone(),
            category: strategy.def.category,
            tags: strategy.def.tags.clone(),
            author,
            source: strategy.source,
            is_public: true,
            can_edit: false,
            asset_types: strategy.def.asset_types.clone(),
            timeframes: strategy.def.timeframes.clone(),
            research_only: strategy.def.research_only,
            params: strategy.def.params.clone(),
            scoring: strategy.def.scoring.clone(),
            scoring_directions: strategy.def.scoring_directions.clone(),
        });
    }

    for row in &rows {
        let id = row.strategy_id();
        let def = match to_definition(row) {
            Ok(def) => def,
            Err(_) => continue,
        };
        items.push(PoolItem {
            star_count: counts.get(&id).copied().unwrap_or(0),
            starred: starred.contains(&id),
            last_run_at: last_runs.get(&id).copied(),
            updated_at: row.updated_at,
            id,
            name: row.name.clone(),
            description: row.description.clone().unwrap_or_default(),
            category: StrategyCategory::parse(&row.category),
            tags: row.tags.clone(),
            author: if row.author.is_empty() {
                "系统".to_string()
            } else {
                row.author.clone()
            },
            source: StrategySource::Custom,
            is_public: row.is_public,
            can_edit: row.owner_id == Some(user_id),
            asset_types: def.asset_types.clone(),
            timeframes: def.timeframes.clone(),
            research_only: def.research_only,
            params: def.params.clone(),
            scoring: def.scoring.clone(),
            scoring_directions: def.scoring_directions.clone(),
        });
    }

    load_errors.append(&mut file_registry.load_errors.clone());
    Ok((items, load_errors))
}

/// The document part of a strategy — what the JSON editor shows.
pub fn document_of(def: &StrategyDefinition) -> Value {
    json!({
        "asset_types": def.asset_types,
        "timeframes": def.timeframes,
        "params": def.params,
        "basic_filter": def.basic_filter,
        "entry": def.entry,
        "exit": def.exit,
        "stop_loss": def.stop_loss,
        "max_hold_days": def.max_hold_days,
        "lookback_days": def.lookback_days,
        "scoring": def.scoring,
        "scoring_directions": def.scoring_directions,
        "research_only": def.research_only,
    })
}

/// A slug for a new strategy — readable, but never colliding with an
/// existing id.
pub fn make_slug(name: &str, taken: &HashSet<String>) -> String {
    let base: String = name
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c
            } else if c == '_' || c == '-' || c == ' ' {
                '-'
            } else {
                // Chinese and other non-ASCII characters have no latin
                // spelling here — they collapse into a dash.
                '-'
            }
        })
        .collect();
    let base = base
        .trim_matches('-')
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let base = if base.is_empty() {
        "custom".to_string()
    } else {
        base
    };

    for attempt in 0..100u32 {
        let suffix = short_hash(&format!("{name}:{attempt}"));
        let candidate = format!("{base}-{suffix}");
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", short_hash(name))
}

/// A short, stable hash — used for the slug suffix.
fn short_hash(input: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for byte in input.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    format!("{hash:08x}")[..6].to_string()
}

/// Insert a new strategy.
pub async fn create(
    db: &PgPool,
    user_id: Uuid,
    input: &PoolInput,
    taken: &HashSet<String>,
) -> AppResult<(String, PoolRow)> {
    let name = input.name.trim();
    if name.is_empty() {
        return Err(AppError::ValidationRequired);
    }
    if name.chars().count() > 100 {
        return Err(AppError::ValidationOutOfRange);
    }
    let definition = validate_document(input)?;
    let slug = make_slug(name, taken);
    let category = input
        .category
        .as_deref()
        .map(StrategyCategory::parse)
        .unwrap_or(StrategyCategory::Custom);

    let row: (Uuid, String, String, Option<String>, String, bool, Value, Vec<String>, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO strategy
            (owner_id, slug, name, description, type, is_public, definition, tags, params_schema, version)
         VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8, '[]'::jsonb, '0.1.0')
         RETURNING id, slug, name, description, type, is_public, definition, tags, created_at, updated_at",
    )
    .bind(user_id)
    .bind(&slug)
    .bind(name)
    .bind(input.description.clone().filter(|d| !d.trim().is_empty()))
    .bind(category.as_str())
    .bind(input.is_public.unwrap_or(false))
    .bind(&definition)
    .bind(&input.tags)
    .fetch_one(db)
    .await
    .map_err(|e| AppError::Internal(format!("create strategy: {e}")))?;

    let pool_row = PoolRow {
        id: row.0,
        owner_id: Some(user_id),
        slug: Some(row.1),
        name: row.2,
        description: row.3,
        category: row.4,
        is_public: row.5,
        definition: row.6,
        tags: row.7,
        author: String::new(),
        code_path: None,
        created_at: row.8,
        updated_at: row.9,
    };
    Ok((slug, pool_row))
}

/// Update a strategy the user owns.
pub async fn update(db: &PgPool, user_id: Uuid, id: &str, input: &PoolInput) -> AppResult<PoolRow> {
    let definition = validate_document(input)?;
    let category = input
        .category
        .as_deref()
        .map(StrategyCategory::parse)
        .unwrap_or(StrategyCategory::Custom);

    let row: (Uuid, Option<String>, String, Option<String>, String, bool, Value, Vec<String>, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "UPDATE strategy SET
            name = $3, description = $4, type = $5, is_public = $6,
            definition = $7::jsonb, tags = $8
         WHERE (slug = $1 OR id::text = $1) AND owner_id = $2
         RETURNING id, slug, name, description, type, is_public, definition, tags, created_at, updated_at",
    )
    .bind(id)
    .bind(user_id)
    .bind(input.name.trim())
    .bind(input.description.clone().filter(|d| !d.trim().is_empty()))
    .bind(category.as_str())
    .bind(input.is_public.unwrap_or(false))
    .bind(&definition)
    .bind(&input.tags)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("update strategy: {e}")))?
    .ok_or(AppError::ForbiddenNotOwner)?;

    Ok(PoolRow {
        id: row.0,
        owner_id: Some(user_id),
        slug: row.1,
        name: row.2,
        description: row.3,
        category: row.4,
        is_public: row.5,
        definition: row.6,
        tags: row.7,
        author: String::new(),
        code_path: None,
        created_at: row.8,
        updated_at: row.9,
    })
}

/// The carrier file of a strategy the user owns.
///
/// Read **before** the delete -- the row is gone afterwards.
pub async fn code_path_of(db: &PgPool, user_id: Uuid, id: &str) -> AppResult<Option<String>> {
    let path: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT code_path FROM strategy
          WHERE (slug = $1 OR id::text = $1) AND owner_id = $2",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(db)
    .await
    .map_err(|e| AppError::Internal(format!("read strategy code path: {e}")))?;
    Ok(path.and_then(|(value,)| value))
}

/// Delete a strategy the user owns.
pub async fn delete(db: &PgPool, user_id: Uuid, id: &str) -> AppResult<bool> {
    let affected =
        sqlx::query("DELETE FROM strategy WHERE (slug = $1 OR id::text = $1) AND owner_id = $2")
            .bind(id)
            .bind(user_id)
            .execute(db)
            .await
            .map_err(|e| AppError::Internal(format!("delete strategy: {e}")))?
            .rows_affected();
    Ok(affected > 0)
}

/// Copy a strategy into a new one the user owns.
pub async fn duplicate(
    db: &PgPool,
    user_id: Uuid,
    id: &str,
    taken: &HashSet<String>,
) -> AppResult<String> {
    let source: Option<(String, Option<String>, String, Value, Vec<String>, bool)> =
        sqlx::query_as(
            "SELECT name, description, type, definition, tags, is_public
         FROM strategy WHERE (slug = $1 OR id::text = $1) AND (owner_id = $2 OR is_public = TRUE)",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(db)
        .await
        .map_err(|e| AppError::Internal(format!("duplicate strategy: {e}")))?;

    let Some((name, description, category, definition, tags, is_public)) = source else {
        return Err(AppError::NotFoundStrategy);
    };

    let input = PoolInput {
        name: format!("{name} 副本"),
        description,
        category: Some(category),
        tags,
        is_public: Some(is_public),
        document: definition,
    };
    let (slug, _) = create(db, user_id, &input, taken).await?;
    Ok(slug)
}

/// Star or unstar a strategy.
pub async fn set_star(db: &PgPool, user_id: Uuid, id: &str, starred: bool) -> AppResult<()> {
    if starred {
        sqlx::query(
            "INSERT INTO strategy_star (user_id, strategy_id) VALUES ($1, $2)
             ON CONFLICT DO NOTHING",
        )
        .bind(user_id)
        .bind(id)
        .execute(db)
        .await
        .map_err(|e| AppError::Internal(format!("star strategy: {e}")))?;
    } else {
        sqlx::query("DELETE FROM strategy_star WHERE user_id = $1 AND strategy_id = $2")
            .bind(user_id)
            .bind(id)
            .execute(db)
            .await
            .map_err(|e| AppError::Internal(format!("unstar strategy: {e}")))?;
    }
    Ok(())
}

/// Validate the document part of a pool write.
fn validate_document(input: &PoolInput) -> AppResult<Value> {
    let mut value = input.document.clone();
    if !value.is_object() {
        value = json!({});
    }
    value["name"] = json!(input.name.trim());
    value["id"] = json!("pool");
    parse_document(&value).map_err(AppError::ValidationStrategyConfig)?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_readable_and_stable() {
        let taken = HashSet::new();
        let slug = make_slug("放量突破 20 日均线", &taken);
        // The Chinese characters have no latin spelling here — only the
        // ascii parts survive.
        assert!(slug.starts_with("20-"), "slug was {slug}");
        assert!(slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        assert_eq!(slug, make_slug("放量突破 20 日均线", &taken));
    }

    #[test]
    fn a_name_without_ascii_falls_back_to_a_generic_slug() {
        let slug = make_slug("均线多头", &HashSet::new());
        assert!(slug.starts_with("custom-"), "slug was {slug}");
    }

    #[test]
    fn a_latin_name_keeps_its_words() {
        let slug = make_slug("My Breakout Strategy", &HashSet::new());
        assert!(slug.starts_with("my-breakout-strategy-"), "slug was {slug}");
    }

    #[test]
    fn a_taken_slug_gets_another_suffix() {
        let first = make_slug("abc", &HashSet::new());
        let mut taken = HashSet::new();
        taken.insert(first.clone());
        let second = make_slug("abc", &taken);
        assert_ne!(first, second);
    }

    #[test]
    fn categories_parse_into_the_pool_labels() {
        assert_eq!(
            StrategyCategory::parse("pattern"),
            StrategyCategory::Pattern
        );
        assert_eq!(StrategyCategory::parse("custom"), StrategyCategory::Custom);
        assert_eq!(StrategyCategory::parse("技术"), StrategyCategory::Technical);
        assert_eq!(StrategyCategory::parse("技术").label(), "技术");
    }
}
