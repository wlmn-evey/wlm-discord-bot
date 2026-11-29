pub mod activity;
pub mod graduations;
pub mod levels;
pub mod moderation;
pub mod sam;
pub mod sessions;
pub mod settings;
pub mod tomato;
pub mod warnings;

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

/// Initialize the SQLite connection pool and run embedded migrations.
pub async fn init_pool(database_url: &str) -> anyhow::Result<SqlitePool> {
    let is_memory = database_url.contains(":memory:");

    if !is_memory
        && let Some(file_path) = extract_sqlite_file_path(database_url)
        && let Some(parent) = Path::new(file_path).parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("failed to create DB directory {:?}", parent))?;
    }

    let mut options = SqliteConnectOptions::from_str(database_url)
        .with_context(|| format!("invalid DATABASE_URL: {database_url}"))?
        .create_if_missing(true)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    if !is_memory {
        options = options.journal_mode(SqliteJournalMode::Wal);
    }

    let max_conns = if is_memory { 1 } else { 8 };
    let pool = SqlitePoolOptions::new()
        .max_connections(max_conns)
        .connect_with(options)
        .await
        .context("failed to connect to SQLite database")?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .context("failed to run SQLite database migrations")?;

    Ok(pool)
}

fn extract_sqlite_file_path(url: &str) -> Option<&str> {
    let stripped = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))?;
    let path = stripped.split('?').next()?;
    if path.is_empty() || path == ":memory:" {
        None
    } else {
        Some(path)
    }
}
