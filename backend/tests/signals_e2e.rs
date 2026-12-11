//! Integration tests for the signal library (方案 §7.1) — the
//! `signal_defs` table and the lifecycle rules of the store.
//!
//! Run against a live Postgres:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stock_pilot \
//! cargo test --test signals_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - create lands with the declared kind / enabled / expression
//!   - the id rules and the reserved builtin ids are enforced
//!   - an expression that does not compile is refused **before** the write
//!   - update / archive / unarchive / delete
//!   - the resolution scope: builtin + the owner's own signals
//!   - a disabled signal cannot be referenced by a strategy
//!   - the fingerprint follows the expression (§8.2)

use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use stock_pilot::error::AppError;
use stock_pilot::models::signal::SignalInput;
use stock_pilot::services::strategy::signal;
use stock_pilot::services::strategy::types::StrategyDefinition;

async fn pool() -> sqlx::PgPool {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to Postgres")
}

async fn ensure_schema(pool: &sqlx::PgPool) {
    for stmt in [
        "CREATE TABLE IF NOT EXISTS users (
            id    uuid PRIMARY KEY,
            email varchar(255) NOT NULL UNIQUE,
            password_hash text NOT NULL DEFAULT '',
            created_at timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS signal_defs (
            user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            signal_id   varchar(48) NOT NULL,
            label       varchar(64) NOT NULL,
            kind        varchar(16) NOT NULL DEFAULT 'both',
            enabled     boolean     NOT NULL DEFAULT true,
            expression  text        NOT NULL,
            archived_at timestamptz,
            created_at  timestamptz NOT NULL DEFAULT now(),
            updated_at  timestamptz NOT NULL DEFAULT now(),
            PRIMARY KEY (user_id, signal_id)
        )",
    ] {
        sqlx::query(stmt)
            .execute(pool)
            .await
            .expect("ensure schema");
    }
}

/// A throw-away user (the table is `ON DELETE CASCADE` — cleanup is free).
async fn make_user(pool: &sqlx::PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO users (id, email, password_hash) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(format!("{id}@example.test"))
        .bind("test-hash")
        .execute(pool)
        .await
        .expect("insert user");
    id
}

fn input(id: &str, expression: &str) -> SignalInput {
    SignalInput {
        id: Some(id.to_string()),
        name: id.to_string(),
        kind: Some("both".to_string()),
        enabled: Some(true),
        expression: expression.to_string(),
    }
}

/// A strategy that references the given signals.
fn def(entry: &[&str], exit: &[&str]) -> StrategyDefinition {
    serde_json::from_value(json!({
        "id": "demo",
        "name": "demo",
        "asset_types": ["stock"],
        "timeframes": ["1d"],
        "entry_signals": entry,
        "exit_signals": exit,
    }))
    .expect("the strategy definition")
}

#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn the_signal_lifecycle_works_end_to_end() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    // --- create ---------------------------------------------------------
    let created = signal::create_user(&pool, user, &input("my_entry", "close > ma20"))
        .await
        .expect("create");
    assert_eq!(created.id, "my_entry");
    assert_eq!(created.source, "custom");
    assert!(created.enabled);
    assert!(!created.archived);

    // A duplicate id is refused.
    let duplicate = signal::create_user(&pool, user, &input("my_entry", "close > ma20")).await;
    assert!(matches!(duplicate, Err(AppError::ConflictDuplicate)));

    // An id that collides with a **builtin** signal is refused — the
    // builtin ids are reserved words.
    let builtin_id = signal::builtin().first().map(|b| b.id.clone()).unwrap();
    let reserved = signal::create_user(&pool, user, &input(&builtin_id, "close > ma20")).await;
    assert!(matches!(reserved, Err(AppError::ConflictDuplicate)));

    // An expression that does not compile is refused **before** the write.
    let broken = signal::create_user(&pool, user, &input("bad_expr", "nosuchcolumn > 1")).await;
    assert!(matches!(broken, Err(AppError::ValidationExpression(_))));
    let missing = signal::get_user(&pool, user, "bad_expr")
        .await
        .expect("get");
    assert!(missing.is_none(), "a refused signal must not land");

    // A numeric expression is refused too — a signal must be a mask.
    let numeric = signal::create_user(&pool, user, &input("numeric_expr", "close")).await;
    assert!(matches!(numeric, Err(AppError::ValidationExpression(_))));

    // --- the resolution scope (while the signal is still enabled) --------
    let set = signal::resolve_set(&pool, &def(&["my_entry"], &[]), Some(user))
        .await
        .expect("resolve");
    assert_eq!(set.entry.len(), 1);
    assert_eq!(set.entry[0].id, "my_entry");
    assert!(set.exit.is_empty());

    // An unknown signal is refused.
    let unknown = signal::resolve_set(&pool, &def(&["nope"], &[]), Some(user)).await;
    assert!(matches!(unknown, Err(AppError::SignalUnknown(_))));

    // Another user's signal is **not** visible.
    let other = make_user(&pool).await;
    let foreign = signal::resolve_set(&pool, &def(&["my_entry"], &[]), Some(other)).await;
    assert!(matches!(foreign, Err(AppError::SignalUnknown(_))));

    // A builtin signal resolves for everybody.
    let builtin_set = signal::resolve_set(&pool, &def(&[&builtin_id], &[]), Some(other))
        .await
        .expect("resolve the builtin signal");
    assert_eq!(builtin_set.entry.len(), 1);

    // --- update ---------------------------------------------------------
    let updated = signal::update_user(
        &pool,
        user,
        "my_entry",
        &SignalInput {
            id: None,
            name: "改名了".to_string(),
            kind: Some("entry".to_string()),
            enabled: Some(false),
            expression: "close > ma60".to_string(),
        },
    )
    .await
    .expect("update");
    assert_eq!(updated.name, "改名了");
    assert_eq!(updated.kind.as_str(), "entry");
    assert!(!updated.enabled);
    assert_eq!(updated.expression, "close > ma60");

    // A **disabled** signal cannot be referenced — the strategy would
    // silently lose a condition.
    let disabled = signal::resolve_set(&pool, &def(&["my_entry"], &[]), Some(user)).await;
    assert!(matches!(disabled, Err(AppError::SignalDisabled(_))));

    // --- the fingerprint ------------------------------------------------
    // ★ 指纹跟着**表达式**走：改了表达式就是改了运行（§8.2）。
    let before = set.fingerprint();
    let other_set = signal::resolve_set(&pool, &def(&[&builtin_id], &[]), Some(user))
        .await
        .expect("resolve the builtin signal");
    assert_ne!(before, other_set.fingerprint());
    assert_eq!(before, set.fingerprint());
    assert_ne!(before, String::new());

    // --- archive / unarchive --------------------------------------------
    let archived = signal::set_archived(&pool, user, "my_entry", true)
        .await
        .expect("archive");
    assert!(archived.archived);
    let listed = signal::list_user(&pool, user, false).await.expect("list");
    assert!(listed.is_empty(), "an archived signal is hidden by default");
    let listed = signal::list_user(&pool, user, true).await.expect("list");
    assert_eq!(listed.len(), 1);
    let unarchived = signal::set_archived(&pool, user, "my_entry", false)
        .await
        .expect("unarchive");
    assert!(!unarchived.archived);

    // --- delete ----------------------------------------------------------
    signal::delete_user(&pool, user, "my_entry")
        .await
        .expect("delete");
    let missing = signal::get_user(&pool, user, "my_entry")
        .await
        .expect("get");
    assert!(missing.is_none());
    let again = signal::delete_user(&pool, user, "my_entry").await;
    assert!(matches!(again, Err(AppError::NotFoundSignal)));
}
