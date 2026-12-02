//! `bin/ingest_news` — Issue #17 AC §5.
//!
//! Usage:
//!   cargo run --bin ingest_news -- --file backend/fixtures/news.json
//!
//! Reads a JSON payload of `{ "items": [ {category, title, ..., published_at},
//! ...] }` and inserts into the `news` table. Idempotent — re-running
//! the same fixture is safe (ON CONFLICT DO NOTHING).

use std::path::PathBuf;

use sqlx::postgres::PgPoolOptions;
use stock_pilot::services::news::ingest_from_file;
use stock_pilot::AppConfig as Cfg;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    let mut args = std::env::args().skip(1);
    let mut file: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--file" | "-f" => {
                file = args.next().map(PathBuf::from);
            }
            "--help" | "-h" => {
                eprintln!("Usage: ingest_news --file <path-to-json>");
                return Ok(());
            }
            other => {
                eprintln!("unknown arg: {other}");
                std::process::exit(2);
            }
        }
    }
    let path = match file {
        Some(p) => p,
        None => {
            eprintln!("missing --file <path>");
            std::process::exit(2);
        }
    };

    let cfg = Cfg::from_env()?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&cfg.database_url)
        .await?;
    let inserted = ingest_from_file(&pool, &path).await?;
    println!("ingested {inserted} rows from {}", path.display());
    Ok(())
}
