pub mod activity;
pub mod channel_locks;
pub mod graduations;
pub mod jobs;
pub mod levels;
pub mod moderation;
pub mod notes;
pub mod qa;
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

/// Safely create a consistent, sanitized standalone SQLite snapshot (works cleanly under WAL mode).
/// Live authentication `sessions` rows are securely purged from the snapshot so raw session tokens
/// never leave the server inside downloaded backups.
pub async fn create_online_backup(pool: &SqlitePool, dest_path: &Path) -> anyhow::Result<()> {
    let path_str = dest_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("Backup destination path is not valid UTF-8"))?;
    sqlx::query("VACUUM INTO ?")
        .persistent(false)
        .bind(path_str)
        .execute(pool)
        .await
        .context("SQLite VACUUM INTO backup failed")?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tokio::fs::set_permissions(dest_path, std::fs::Permissions::from_mode(0o600)).await;
    }

    // Open the generated snapshot and securely scrub live auth sessions so tokens cannot leak.
    let snap_opts = SqliteConnectOptions::new()
        .filename(dest_path)
        .create_if_missing(false);
    let snap_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(snap_opts)
        .await
        .context("failed to open SQLite backup snapshot for sanitization")?;
    sqlx::query("PRAGMA secure_delete = ON")
        .execute(&snap_pool)
        .await
        .context("failed to enable secure_delete on backup snapshot")?;
    sqlx::query("DELETE FROM sessions")
        .execute(&snap_pool)
        .await
        .context("failed to scrub sessions table from backup snapshot")?;
    snap_pool.close().await;

    Ok(())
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
