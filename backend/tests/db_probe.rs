//! Temporary read-only probe of the local dev DB (code formats).
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "manual probe"]
async fn probe() {
    let _ = dotenvy::dotenv();
    let url = std::env::var("DATABASE_URL").unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    for (label, sql) in [
        (
            "stock_basic",
            "SELECT code, market FROM stock_basic ORDER BY code LIMIT 5",
        ),
        (
            "watchlist",
            "SELECT code, symbol, name FROM watchlist ORDER BY added_at DESC LIMIT 5",
        ),
    ] {
        println!("--- {label} ---");
        let rows: Vec<(String, String)> = sqlx::query_as(sql).fetch_all(&pool).await.unwrap();
        for r in rows {
            println!("{:?}", r);
        }
    }
}
