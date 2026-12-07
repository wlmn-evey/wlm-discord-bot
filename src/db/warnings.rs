use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;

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
    pub resolution_outcome: Option<String>,
    #[serde(skip_serializing)]
    pub log_channel_id: Option<i64>,
    #[serde(skip_serializing)]
    pub log_message_id: Option<i64>,
    #[serde(skip_serializing)]
    pub alert_channel_id: Option<i64>,
    #[serde(skip_serializing)]
    pub alert_message_id: Option<i64>,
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
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    moderator_id: u64,
    reason: &str,
    flag_type: FlagType,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO warnings (guild_id, channel_id, user_id, moderator_id, reason, warning_type)
        VALUES ($1, $2, NULL, $3, $4, $5)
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
    pool: &PgPool,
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
        VALUES ($1, $2, $3, $4, $5, $6)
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
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
    log_channel_id: u64,
    log_message_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE warnings
        SET log_channel_id = $1, log_message_id = $2
        WHERE id = $3 AND guild_id = $4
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

/// Store the `#flag-alerts` channel + message ID for a `/red` flag when it differs from `#mod-log`
/// so resolving, reopening, or deleting it can synchronize both messages.
pub async fn set_warning_alert_message(
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
    alert_channel_id: u64,
    alert_message_id: u64,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        UPDATE warnings
        SET alert_channel_id = $1, alert_message_id = $2
        WHERE id = $3 AND guild_id = $4
        "#,
    )
    .bind(alert_channel_id as i64)
    .bind(alert_message_id as i64)
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Fetch a single non-deleted warning/flag by ID within a guild.
pub async fn get_warning_by_id(
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
) -> sqlx::Result<Option<WarningRow>> {
    sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               is_active, created_at, resolved_by, resolved_at,
               resolution_note, resolution_outcome, log_channel_id, log_message_id, alert_channel_id, alert_message_id
        FROM warnings
        WHERE id = $1 AND guild_id = $2 AND deleted_at IS NULL
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

/// Validate and normalize a structured resolution outcome (`addressed`, `false_alarm`, `escalated`).
pub fn normalize_resolution_outcome(raw: Option<&str>) -> Option<&'static str> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) if v.eq_ignore_ascii_case("addressed") => Some("addressed"),
        Some(v) if v.eq_ignore_ascii_case("false_alarm") => Some("false_alarm"),
        Some(v) if v.eq_ignore_ascii_case("escalated") => Some("escalated"),
        _ => None,
    }
}

/// Mark a warning/flag as resolved (inactive), optionally storing a resolution note.
/// Returns `true` if an active row was updated.
pub async fn resolve_warning(
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
    resolved_by: u64,
    resolution_note: Option<&str>,
) -> sqlx::Result<bool> {
    resolve_warning_with_outcome(
        pool,
        guild_id,
        warning_id,
        resolved_by,
        resolution_note,
        None,
    )
    .await
}

/// Mark a warning/flag as resolved (inactive), storing an optional note and structured outcome.
/// Returns `true` if an active row was updated.
pub async fn resolve_warning_with_outcome(
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
    resolved_by: u64,
    resolution_note: Option<&str>,
    resolution_outcome: Option<&str>,
) -> sqlx::Result<bool> {
    let cleaned_note = resolution_note.map(str::trim).filter(|s| !s.is_empty());
    let cleaned_outcome = normalize_resolution_outcome(resolution_outcome);
    let res = sqlx::query(
        r#"
        UPDATE warnings
        SET is_active = FALSE,
            resolved_by = $1,
            resolved_at = utc_now_iso(),
            resolution_note = $2,
            resolution_outcome = $3
        WHERE id = $4 AND guild_id = $5 AND is_active = TRUE AND deleted_at IS NULL
        "#,
    )
    .bind(resolved_by as i64)
    .bind(cleaned_note)
    .bind(cleaned_outcome)
    .bind(warning_id)
    .bind(guild_id as i64)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
}

/// Reopen a resolved warning/flag. Returns `true` if a row was updated.
pub async fn reopen_warning(pool: &PgPool, guild_id: u64, warning_id: i64) -> sqlx::Result<bool> {
    let res = sqlx::query(
        r#"
        UPDATE warnings
        SET is_active = TRUE,
            resolved_by = NULL,
            resolved_at = NULL,
            resolution_note = NULL,
            resolution_outcome = NULL
        WHERE id = $1 AND guild_id = $2 AND is_active = FALSE AND deleted_at IS NULL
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
    pool: &PgPool,
    guild_id: u64,
    warning_id: i64,
) -> sqlx::Result<Option<WarningRow>> {
    sqlx::query_as(
        r#"
        UPDATE warnings
        SET deleted_at = utc_now_iso(),
            is_active = FALSE
        WHERE id = $1 AND guild_id = $2 AND deleted_at IS NULL
        RETURNING id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
                  is_active, created_at, resolved_by, resolved_at,
                  resolution_note, resolution_outcome, log_channel_id, log_message_id, alert_channel_id, alert_message_id
        "#,
    )
    .bind(warning_id)
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await
}

/// Count channel warnings logged since the given UTC timestamp.
pub async fn count_channel_warnings_since(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    since: DateTime<Utc>,
) -> sqlx::Result<i64> {
    let since_str = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let row: (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*) FROM warnings
        WHERE guild_id = $1 AND channel_id = $2 AND user_id IS NULL
          AND deleted_at IS NULL AND created_at > $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(channel_id as i64)
    .bind(since_str)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Count non-deleted channel flags (`/yellow` or `/red`, where `user_id IS NULL`) raised by a
/// specific user in a guild since the given UTC timestamp (used for the rolling 24h member cap).
pub async fn count_user_channel_flags_since(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    since: DateTime<Utc>,
) -> sqlx::Result<i64> {
    let since_str = since.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let row: (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*) FROM warnings
        WHERE guild_id = $1 AND user_id IS NULL AND moderator_id = $2
          AND deleted_at IS NULL AND created_at > $3
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(since_str)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// Count `(total_warnings, active_warnings)` for a specific user (used for escalation visibility).
pub async fn count_user_warnings(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<(i64, i64)> {
    let row: (i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*) AS total_count,
            COALESCE(SUM(CASE WHEN is_active THEN 1 ELSE 0 END), 0)::bigint AS active_count
        FROM warnings
        WHERE guild_id = $1 AND user_id = $2 AND deleted_at IS NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(row)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserWarningCounts {
    pub total: i64,
    pub active: i64,
    pub active_red: i64,
}

#[derive(Debug, sqlx::FromRow)]
struct UserWarningCountRow {
    user_id: i64,
    total_count: i64,
    active_count: i64,
    active_red_count: i64,
}

/// Bulk-aggregate warning counts per user for a guild (excludes soft-deleted warnings and channel-only flags).
pub async fn get_user_warning_counts(
    pool: &PgPool,
    guild_id: u64,
) -> sqlx::Result<HashMap<u64, UserWarningCounts>> {
    let rows: Vec<UserWarningCountRow> = sqlx::query_as(
        r#"
        SELECT
            user_id,
            COUNT(*)::bigint AS total_count,
            COALESCE(SUM(CASE WHEN is_active THEN 1 ELSE 0 END), 0)::bigint AS active_count,
            COALESCE(SUM(CASE WHEN is_active AND warning_type = 'red' THEN 1 ELSE 0 END), 0)::bigint AS active_red_count
        FROM warnings
        WHERE guild_id = $1 AND user_id IS NOT NULL AND deleted_at IS NULL
        GROUP BY user_id
        "#,
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let uid = serde_snowflake::from_db_id(r.user_id)?.get();
            Some((
                uid,
                UserWarningCounts {
                    total: r.total_count,
                    active: r.active_count,
                    active_red: r.active_red_count,
                },
            ))
        })
        .collect())
}

/// Count currently active warnings/flags for a guild.
pub async fn count_active_flags(pool: &PgPool, guild_id: u64) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM warnings WHERE guild_id = $1 AND is_active = TRUE AND deleted_at IS NULL",
    )
    .bind(guild_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

/// List warnings/flags with structured filtering and pagination, returning `(rows, total_count)`.
pub async fn list_warnings_filtered(
    pool: &PgPool,
    guild_id: u64,
    filter: &WarningFilter<'_>,
) -> sqlx::Result<(Vec<WarningRow>, i64)> {
    let search_escaped = filter
        .search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(crate::db::escape_like_pattern);
    let scope_clean = filter.scope.map(str::trim).filter(|s| !s.is_empty());
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);

    let (total_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM warnings
        WHERE guild_id = $1
          AND deleted_at IS NULL
          AND ($2::boolean IS NULL OR is_active = $2)
          AND ($3::text IS NULL OR warning_type = $3)
          AND ($4::text IS NULL OR ($4 = 'user' AND user_id IS NOT NULL) OR ($4 = 'channel' AND user_id IS NULL))
          AND ($5::bigint IS NULL OR user_id = $5)
          AND ($6::bigint IS NULL OR channel_id = $6)
          AND ($7::text IS NULL OR LOWER(reason) LIKE '%' || LOWER($7) || '%' ESCAPE '\')
        "#,
    )
    .bind(guild_id as i64)
    .bind(filter.active_only)
    .bind(filter.severity)
    .bind(scope_clean)
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_escaped.as_deref())
    .fetch_one(pool)
    .await?;

    let rows: Vec<WarningRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, channel_id, user_id, moderator_id, reason, warning_type,
               is_active, created_at, resolved_by, resolved_at,
               resolution_note, resolution_outcome, log_channel_id, log_message_id, alert_channel_id, alert_message_id
        FROM warnings
        WHERE guild_id = $1
          AND deleted_at IS NULL
          AND ($2::boolean IS NULL OR is_active = $2)
          AND ($3::text IS NULL OR warning_type = $3)
          AND ($4::text IS NULL OR ($4 = 'user' AND user_id IS NOT NULL) OR ($4 = 'channel' AND user_id IS NULL))
          AND ($5::bigint IS NULL OR user_id = $5)
          AND ($6::bigint IS NULL OR channel_id = $6)
          AND ($7::text IS NULL OR LOWER(reason) LIKE '%' || LOWER($7) || '%' ESCAPE '\')
        ORDER BY is_active DESC, created_at DESC, id DESC
        LIMIT $8 OFFSET $9
        "#,
    )
    .bind(guild_id as i64)
    .bind(filter.active_only)
    .bind(filter.severity)
    .bind(scope_clean)
    .bind(filter.user_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_escaped.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total_count))
}

/// List recent warnings/flags for a guild, optionally filtering to active-only.
pub async fn list_warnings(
    pool: &PgPool,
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
    pool: &PgPool,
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
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<WarningRow>> {
    list_warnings(pool, guild_id, false, limit).await
}
