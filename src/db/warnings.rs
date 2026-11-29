use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WarningRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub user_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub moderator_id: i64,
    pub reason: String,
    pub warning_type: String,
    pub is_active: bool,
    pub created_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub resolved_by: Option<i64>,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagType {
    Yellow,
    Red,
}

impl FlagType {
    pub fn as_str(&self) -> &'static str {
        match self {
            FlagType::Yellow => "yellow",
            FlagType::Red => "red",
        }
    }
}

/// Record a channel flag raised via `/yellow` or `/red`.
pub async fn add_channel_warning(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
    moderator_id: u64,
    reason: &str,
    flag_type: FlagType,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO warnings (guild_id, channel_id, user_id, moderator_id, reason, warning_type)
        VALUES (?, ?, NULL, ?, ?, ?)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(moderator_id as i64)
    .bind(reason)
    .bind(flag_type.as_str())
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Record a user warning issued via `/warn`.
pub async fn add_user_warning(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
    flag_type: FlagType,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO warnings (guild_id, channel_id, user_id, moderator_id, reason, warning_type)
        VALUES (?, ?, ?, ?, ?, ?)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id.map(|id| id as i64))
    .bind(user_id as i64)
    .bind(moderator_id as i64)
    .bind(reason)
    .bind(flag_type.as_str())
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Mark a warning/flag as resolved (inactive). Returns `true` if a row was updated.
pub async fn resolve_warning(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
    resolved_by: u64,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r#"
        UPDATE warnings
        SET is_active = 0,
            resolved_by = ?,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
        WHERE id = ? AND guild_id = ? AND is_active = 1
        "#,
    )
    .bind(resolved_by as i64)
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
}

/// Reopen a resolved warning/flag. Returns `true` if a row was updated.
pub async fn reopen_warning(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r#"
        UPDATE warnings
        SET is_active = 1,
            resolved_by = NULL,
            resolved_at = NULL
        WHERE id = ? AND guild_id = ? AND is_active = 0
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
}

/// Count channel warnings logged since the given UTC timestamp (used by SAM).
pub async fn count_channel_warnings_since(
    pool: &SqlitePool,
    guild_id: u64,
    channel_id: u64,
    since: DateTime<Utc>,
) -> sqlx::Result<i64> {
    let since_str = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let row: (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*) FROM warnings
        WHERE guild_id = ? AND channel_id = ? AND user_id IS NULL AND created_at > ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(since_str)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Count currently active warnings/flags for a guild.
pub async fn count_active_flags(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<i64> {
    let row: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM warnings WHERE guild_id = ? AND is_active = 1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    Ok(row.0)
}

/// List recent warnings/flags for a guild, optionally filtering to active-only.
pub async fn list_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    active_only: bool,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    if active_only {
        sqlx::query_as(
            r#"
            SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
                   CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at
            FROM warnings
            WHERE guild_id = ? AND is_active = 1
            ORDER BY created_at DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(guild_id as i64)
        .bind(limit)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query_as(
            r#"
            SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
                   CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at
            FROM warnings
            WHERE guild_id = ?
            ORDER BY is_active DESC, created_at DESC, id DESC
            LIMIT ?
            "#,
        )
        .bind(guild_id as i64)
        .bind(limit)
        .fetch_all(pool)
        .await
    }
}

/// List warnings for a specific member within a guild.
pub async fn list_user_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at
        FROM warnings
        WHERE guild_id = ? AND user_id = ?
        ORDER BY is_active DESC, created_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(limit)
    .fetch_all(pool)
    .await
}

/// Backwards-compatible helper used by dashboard overview.
pub async fn list_recent_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    list_warnings(pool, guild_id, false, limit).await
}
