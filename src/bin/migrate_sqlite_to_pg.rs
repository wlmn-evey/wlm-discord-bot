use std::path::PathBuf;

use anyhow::{Context, bail};
use tracing_subscriber::EnvFilter;
use wlm_discord_bot::db;
use wlm_discord_bot::db::import_sqlite::import_sqlite_into_postgres;

const USAGE: &str = "Usage: migrate_sqlite_to_pg <path/to/bot.db> [postgres_url]\n\
                     If postgres_url is omitted, DATABASE_URL from the environment is used.\n\
                     Options:\n\
                       -h, --help    Show this help message and exit";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    let mut args = std::env::args().skip(1);
    let Some(sqlite_arg) = args.next() else {
        bail!("{USAGE}");
    };
    if matches!(sqlite_arg.as_str(), "-h" | "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    let pg_arg = args.next();
    if matches!(pg_arg.as_deref(), Some("-h" | "--help")) {
        println!("{USAGE}");
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let pg_url = match pg_arg {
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
