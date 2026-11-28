use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::SqlitePool;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct WarningRow {
    pub id: i64,
    pub guild_id: i64,
    pub channel_id: Option<i64>,
    pub user_id: Option<i64>,
    pub moderator_id: i64,
    pub reason: String,
    pub warning_type: String,
    pub is_active: bool,
    pub created_at: String,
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

/// Record a channel warning raised via `/yellow` or `/red`.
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

/// Count warnings logged for a channel since the given UTC timestamp.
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
        WHERE guild_id = ? AND channel_id = ? AND created_at > ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(since_str)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Count currently active flags for a guild (used by the Dashboard Overview).
pub async fn count_active_flags(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<i64> {
    let row: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM warnings WHERE guild_id = ? AND is_active = 1")
            .bind(guild_id as i64)
            .fetch_one(pool)
            .await?;

    Ok(row.0)
}

/// List recent warnings for a guild.
pub async fn list_recent_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               CAST(is_active AS BOOLEAN) AS is_active, created_at
        FROM warnings
        WHERE guild_id = ?
        ORDER BY created_at DESC, id DESC
        LIMIT ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(limit)
    .fetch_all(pool)
    .await
}
