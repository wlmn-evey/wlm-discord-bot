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
    pub resolution_note: Option<String>,
    #[serde(skip_serializing)]
    pub log_channel_id: Option<i64>,
    #[serde(skip_serializing)]
    pub log_message_id: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct WarningFilter<'a> {
    pub active_only: Option<bool>,
    pub severity: Option<&'a str>,
    pub scope: Option<&'a str>, // "user" or "channel"
    pub user_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub search: Option<&'a str>,
    pub limit: i64,
    pub offset: i64,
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

/// Record a user warning issued via `/warn` or the dashboard API.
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

/// Store the `#mod-log` channel + message ID for a warning/flag so resolving or deleting it
/// anywhere (slash command, inline list, or web dashboard) can disable the mod-log Resolve button.
pub async fn set_warning_log_message(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
    log_channel_id: u64,
    log_message_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE warnings
        SET log_channel_id = ?, log_message_id = ?
        WHERE id = ? AND guild_id = ?
        "#,
    )
    .bind(log_channel_id as i64)
    .bind(log_message_id as i64)
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetch a single non-deleted warning/flag by ID within a guild.
pub async fn get_warning_by_id(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
) -> sqlx::Result<Option<WarningRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at,
               resolution_note, log_channel_id, log_message_id
        FROM warnings
        WHERE id = ? AND guild_id = ? AND deleted_at IS NULL
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

/// Mark a warning/flag as resolved (inactive), optionally storing a resolution note.
/// Returns `true` if an active row was updated.
pub async fn resolve_warning(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
    resolved_by: u64,
    resolution_note: Option<&str>,
) -> sqlx::Result<bool> {
    let cleaned_note = resolution_note.map(str::trim).filter(|s| !s.is_empty());
    let res = sqlx::query(
        r#"
        UPDATE warnings
        SET is_active = 0,
            resolved_by = ?,
            resolved_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
            resolution_note = ?
        WHERE id = ? AND guild_id = ? AND is_active = 1 AND deleted_at IS NULL
        "#,
    )
    .bind(resolved_by as i64)
    .bind(cleaned_note)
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
            resolved_at = NULL,
            resolution_note = NULL
        WHERE id = ? AND guild_id = ? AND is_active = 0 AND deleted_at IS NULL
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
}

/// Soft-delete (expunge) a mistaken warning/flag atomically while keeping the row for database integrity.
pub async fn soft_delete_warning(
    pool: &SqlitePool,
    guild_id: u64,
    warning_id: i64,
) -> sqlx::Result<Option<WarningRow>> {
    sqlx::query_as(
        r#"
        UPDATE warnings
        SET deleted_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now'),
            is_active = 0
        WHERE id = ? AND guild_id = ? AND deleted_at IS NULL
        RETURNING id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
                  CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at,
                  resolution_note, log_channel_id, log_message_id
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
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
        WHERE guild_id = ? AND channel_id = ? AND user_id IS NULL
          AND deleted_at IS NULL AND created_at > ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(since_str)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Count `(total_warnings, active_warnings)` for a specific user (used for escalation visibility).
pub async fn count_user_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<(i64, i64)> {
    let row: (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) AS total_count,
            COALESCE(SUM(CASE WHEN is_active = 1 THEN 1 ELSE 0 END), 0) AS active_count
        FROM warnings
        WHERE guild_id = ? AND user_id = ? AND deleted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

/// Count currently active warnings/flags for a guild.
pub async fn count_active_flags(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM warnings WHERE guild_id = ? AND is_active = 1 AND deleted_at IS NULL",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// List warnings/flags with structured filtering and pagination, returning `(rows, total_count)`.
pub async fn list_warnings_filtered(
    pool: &SqlitePool,
    guild_id: u64,
    filter: &WarningFilter<'_>,
) -> sqlx::Result<(Vec<WarningRow>, i64)> {
    let active_flag: Option<i64> = filter.active_only.map(|b| if b { 1 } else { 0 });
    let search_clean = filter.search.map(str::trim).filter(|s| !s.is_empty());
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);

    let (total_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM warnings
        WHERE guild_id = ?
          AND deleted_at IS NULL
          AND (? IS NULL OR is_active = ?)
          AND (? IS NULL OR warning_type = ?)
          AND (? IS NULL OR (CASE WHEN ? = 'user' THEN user_id IS NOT NULL ELSE user_id IS NULL END))
          AND (? IS NULL OR user_id = ?)
          AND (? IS NULL OR channel_id = ?)
          AND (? IS NULL OR LOWER(reason) LIKE '%' || LOWER(?) || '%')
        "#,
    )
    .bind(guild_id as i64)
    .bind(active_flag)
    .bind(active_flag)
    .bind(filter.severity)
    .bind(filter.severity)
    .bind(filter.scope)
    .bind(filter.scope)
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_clean)
    .bind(search_clean)
    .fetch_one(pool)
    .await?;

    let rows: Vec<WarningRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               CAST(is_active AS BOOLEAN) AS is_active, created_at, resolved_by, resolved_at,
               resolution_note, log_channel_id, log_message_id
        FROM warnings
        WHERE guild_id = ?
          AND deleted_at IS NULL
          AND (? IS NULL OR is_active = ?)
          AND (? IS NULL OR warning_type = ?)
          AND (? IS NULL OR (CASE WHEN ? = 'user' THEN user_id IS NOT NULL ELSE user_id IS NULL END))
          AND (? IS NULL OR user_id = ?)
          AND (? IS NULL OR channel_id = ?)
          AND (? IS NULL OR LOWER(reason) LIKE '%' || LOWER(?) || '%')
        ORDER BY is_active DESC, created_at DESC, id DESC
        LIMIT ? OFFSET ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(active_flag)
    .bind(active_flag)
    .bind(filter.severity)
    .bind(filter.severity)
    .bind(filter.scope)
    .bind(filter.scope)
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_clean)
    .bind(search_clean)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total_count))
}

/// List recent warnings/flags for a guild, optionally filtering to active-only.
pub async fn list_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    active_only: bool,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    let (rows, _) = list_warnings_filtered(
        pool,
        guild_id,
        &WarningFilter {
            active_only: if active_only { Some(true) } else { None },
            limit,
            ..Default::default()
        },
    )
    .await?;
    Ok(rows)
}

/// List warnings for a specific member within a guild.
pub async fn list_user_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    let (rows, _) = list_warnings_filtered(
        pool,
        guild_id,
        &WarningFilter {
            user_id: Some(user_id),
            limit,
            ..Default::default()
        },
    )
    .await?;
    Ok(rows)
}

/// Backwards-compatible helper used by dashboard overview.
pub async fn list_recent_warnings(
    pool: &SqlitePool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    list_warnings(pool, guild_id, false, limit).await
}
