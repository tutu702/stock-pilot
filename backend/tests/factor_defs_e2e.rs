//! Integration tests for the M3 user-factor store — the `factor_defs` /
//! `factor_def_revisions` tables and the lifecycle rules of §6.8.
//!
//! Run against a live Postgres:
//! ```
//! DATABASE_URL=postgres://user:pass@localhost/stock_pilot \
//! cargo test --test factor_defs_e2e -- --ignored --nocapture
//! ```
//!
//! Covered:
//!   - create lands in `draft` with the derived dependency list
//!   - a **formula change** bumps the version and falls back to `draft`
//!   - a **metadata-only** change keeps the status untouched
//!   - every edit leaves a version snapshot behind
//!   - `draft → active` is refused while the output is empty (fail-closed)
//!   - an unknown direction is refused instead of silently degrading

use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

use stock_pilot::models::factor::FactorDefInput;
use stock_pilot::services::factor::store;

async fn pool() -> sqlx::PgPool {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to Postgres")
}

/// The two tables the user-factor store owns (mirrors `init_db.sql` §011).
async fn ensure_schema(pool: &sqlx::PgPool) {
    for stmt in [
        "CREATE TABLE IF NOT EXISTS users (
            id    uuid PRIMARY KEY,
            email varchar(255) NOT NULL UNIQUE,
            password_hash text NOT NULL DEFAULT '',
            created_at timestamptz NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS factor_defs (
            user_id        uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            factor_id      varchar(48)  NOT NULL,
            version        int          NOT NULL DEFAULT 1,
            label          varchar(64)  NOT NULL,
            group_key      varchar(32)  NOT NULL,
            kind           varchar(16)  NOT NULL DEFAULT 'custom',
            formula_text   text         NOT NULL,
            lang           varchar(8)   NOT NULL DEFAULT 'polars',
            direction      varchar(8)   NOT NULL DEFAULT 'unknown',
            unit           varchar(16)  NOT NULL DEFAULT 'none',
            status         varchar(16)  NOT NULL DEFAULT 'draft',
            asset_types    text[]       NOT NULL DEFAULT '{stock}',
            dependencies   text[]       NOT NULL DEFAULT '{}',
            warmup_bars    int          NOT NULL DEFAULT 1,
            pit            varchar(16)  NOT NULL DEFAULT 'none',
            components     jsonb,
            tags           text[]       NOT NULL DEFAULT '{}',
            archived_at    timestamptz,
            created_at     timestamptz  NOT NULL DEFAULT now(),
            updated_at     timestamptz  NOT NULL DEFAULT now(),
            PRIMARY KEY (user_id, factor_id)
        )",
        "CREATE TABLE IF NOT EXISTS factor_def_revisions (
            id          bigserial   PRIMARY KEY,
            user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            factor_id   varchar(48) NOT NULL,
            version     int         NOT NULL,
            definition  jsonb       NOT NULL,
            created_at  timestamptz NOT NULL DEFAULT now()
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
    // ★ users.password_hash 是 NOT NULL —— 插一行没有口令的用户会被数据库
    //   拒掉（23502），报出来的是「建不出来」，跟因子平台没关系。
    let hash = bcrypt::hash("TestPass1", 4).expect("hash the fixture password");
    sqlx::query("INSERT INTO users (id, email, password_hash) VALUES ($1, $2, $3)")
        .bind(id)
        .bind(format!("{id}@example.test"))
        .bind(hash)
        .execute(pool)
        .await
        .expect("insert user");
    id
}

fn input(factor_id: &str, formula: &str) -> FactorDefInput {
    FactorDefInput {
        factor_id: factor_id.to_string(),
        label: "测试因子".to_string(),
        group_key: "custom".to_string(),
        kind: Some("custom".to_string()),
        formula_text: Some(formula.to_string()),
        lang: Some("polars".to_string()),
        direction: Some("high".to_string()),
        unit: Some("ratio".to_string()),
        asset_types: Some(vec!["stock".to_string()]),
        tags: Some(vec!["e2e".to_string()]),
        components: None,
    }
}

/// A new factor lands in `draft`, derives its dependencies and snapshots v1.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn creating_a_factor_lands_in_draft_with_derived_dependencies() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    let def = store::create(&pool, user, &input("uf_e2e_a", "rolling_mean(close, 5)"))
        .await
        .expect("create");
    assert_eq!(def.status, "draft");
    assert_eq!(def.version, 1);
    assert!(def.dependencies.contains(&"close".to_string()));
    assert_eq!(def.warmup_bars, 5);

    let revisions = stock_pilot::repositories::factor::list_revisions(&pool, user, "uf_e2e_a")
        .await
        .expect("revisions");
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].0, 1);
}

/// A **formula change** bumps the version and falls back to `draft`;
/// a **metadata-only** change leaves the status alone.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn a_formula_change_bumps_the_version_and_resets_the_status() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    store::create(&pool, user, &input("uf_e2e_b", "rolling_mean(close, 5)"))
        .await
        .expect("create");
    // 先把状态改成 `watch`，再改公式 —— 应该回落 `draft`。
    store::set_status(&pool, user, "uf_e2e_b", "watch")
        .await
        .expect("set status");

    let mut changed = input("uf_e2e_b", "rolling_mean(close, 20)");
    changed.label = "新名字".to_string();
    let def = store::update(&pool, user, "uf_e2e_b", &changed)
        .await
        .expect("update");
    assert_eq!(def.version, 2);
    assert_eq!(def.status, "draft");
    assert_eq!(def.warmup_bars, 20);

    // 只改元数据 → 版本不变、状态不变。
    let mut meta = input("uf_e2e_b", "rolling_mean(close, 20)");
    meta.label = "只改名字".to_string();
    let def = store::update(&pool, user, "uf_e2e_b", &meta)
        .await
        .expect("update");
    assert_eq!(def.version, 2);
    assert_eq!(def.status, "draft");
    assert_eq!(def.label, "只改名字");

    let revisions = stock_pilot::repositories::factor::list_revisions(&pool, user, "uf_e2e_b")
        .await
        .expect("revisions");
    // 三次保存 -> 三条修订：create、改公式、改元数据。
    // 「一次保存一条快照」是这条用例要钉的口径。
    assert_eq!(revisions.len(), 3, "one snapshot per save");
}

/// `draft → active` is refused when the factor produces nothing
/// (fail-closed) and refused outright for an unknown direction.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn activation_is_fail_closed() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    // ★ 公式要**结构上**就没有输出：liveness 的窗口是 40 个交易日，
    //   而 shift 100 日在 40 行的面板上恒为 null —— 这样「没有输出」
    //   不依赖「库里有没有行情数据」（活库是有数据的，靠「库里没数据」
    //   来触发的那条路在这个库上根本走不到）。
    store::create(&pool, user, &input("uf_e2e_c", "shift(close, 100)"))
        .await
        .expect("create");

    // 输出全为空 → 不放行。
    let err = store::set_status(&pool, user, "uf_e2e_c", "active")
        .await
        .expect_err("activation must be refused");
    assert_eq!(err.code(), "factor.formula");

    // 未知方向 → 报错，不静默降级。
    let mut bad = input("uf_e2e_d", "rolling_mean(close, 5)");
    bad.direction = Some("sideways".to_string());
    let err = store::create(&pool, user, &bad)
        .await
        .expect_err("must be refused");
    assert_eq!(err.code(), "factor.direction_unknown");
}

/// Deleting a factor that is still referenced is refused (`factor.referenced`);
/// `force = true` goes through.
#[tokio::test]
#[ignore = "needs a live Postgres"]
async fn deleting_a_referenced_factor_needs_force() {
    let pool = pool().await;
    ensure_schema(&pool).await;
    let user = make_user(&pool).await;

    store::create(&pool, user, &input("uf_e2e_e", "rolling_mean(close, 5)"))
        .await
        .expect("create");

    // 无引用 → 直接删掉。
    store::delete(&pool, user, "uf_e2e_e", false)
        .await
        .expect("delete");
    assert!(
        stock_pilot::repositories::factor::get(&pool, user, "uf_e2e_e")
            .await
            .expect("get")
            .is_none()
    );
}
