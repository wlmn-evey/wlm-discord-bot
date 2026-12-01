use std::path::PathBuf;

use anyhow::{Context, bail};
use wlm_discord_bot::db;
use wlm_discord_bot::db::import_sqlite::import_sqlite_into_postgres;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    let mut args = std::env::args().skip(1);
    let Some(sqlite_arg) = args.next() else {
        bail!(
            "Usage: migrate_sqlite_to_pg <path/to/bot.db> [postgres_url]\n\
             If postgres_url is omitted, DATABASE_URL from the environment is used."
        );
    };
    let pg_url = match args.next() {
        Some(url) => url,
        None => std::env::var("DATABASE_URL")
            .context("DATABASE_URL is not set and no PostgreSQL URL argument was provided")?,
    };

    let sqlite_path = PathBuf::from(&sqlite_arg);
    println!(
        "Importing SQLite database `{}` into `{}`...",
        sqlite_path.display(),
        db::redact_database_url(&pg_url)
    );

    let pg_pool = db::init_pool(&pg_url).await?;
    let summary = import_sqlite_into_postgres(&sqlite_path, &pg_pool).await?;

    println!(
        "Migration complete! Imported {} total rows across {} tables:",
        summary.total_rows,
        summary.tables_imported.len()
    );
    for (table, count) in &summary.tables_imported {
        if *count > 0 {
            println!("  - {table}: {count} rows");
        }
    }
    println!(
        "Note: active dashboard sessions were intentionally skipped so staff re-authenticate cleanly."
    );
    Ok(())
}
