use serde::Serialize;
use sqlx::PgPool;

use crate::serde_snowflake;

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ModerationLogRow {
    pub id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    pub action: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub target_user_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub channel_id: Option<i64>,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub moderator_id: i64,
    pub reason: String,
    pub voided_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub voided_by: Option<i64>,
    pub void_reason: Option<String>,
    pub track: String,
    pub severity_weight: i64,
    pub duration_minutes: Option<i64>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default)]
pub struct ModerationLogFilter<'a> {
    pub action: Option<&'a str>,
    pub category: Option<&'a str>,
    pub target_user_id: Option<u64>,
    pub moderator_id: Option<u64>,
    pub channel_id: Option<u64>,
    pub search: Option<&'a str>,
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    pub disciplinary_only: bool,
    pub limit: i64,
    pub offset: i64,
}

/// Default escalation severity weight for each disciplinary moderation action.
pub fn default_severity_weight(action: &str) -> i64 {
    match action {
        "warn_yellow" => 1,
        "warn_red" | "timeout" => 2,
        "kick" => 3,
        "ban" | "tempban" => 5,
        _ => 0,
    }
}

pub async fn record_action(
    pool: &PgPool,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
) -> sqlx::Result<i64> {
    record_case(
        pool,
        guild_id,
        action,
        target_user_id,
        channel_id,
        moderator_id,
        reason,
        "conduct",
        default_severity_weight(action),
        None,
    )
    .await
}

/// Reserve the next `moderation_logs.id` sequence value without inserting a row yet.
/// Used by kick/ban flows that must send a DM (with `Case #N`) before removing the member
/// from the guild, without leaving bogus audit rows if Discord rejects the removal.
pub async fn reserve_case_id(pool: &PgPool) -> sqlx::Result<i64> {
    let row: (i64,) =
        sqlx::query_as("SELECT nextval(pg_get_serial_sequence('moderation_logs', 'id'))")
            .fetch_one(pool)
            .await?;
    Ok(row.0)
}

#[allow(clippy::too_many_arguments)]
pub async fn record_case_with_id(
    pool: &PgPool,
    case_id: i64,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
    track: &str,
    severity_weight: i64,
    duration_minutes: Option<i64>,
) -> sqlx::Result<i64> {
    let clean_action = serde_snowflake::strip_nul_bytes(action);
    let clean_reason = serde_snowflake::strip_nul_bytes(reason);
    let clean_track = if track == "content" {
        "content"
    } else {
        "conduct"
    };
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO moderation_logs (
            id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
            track, severity_weight, duration_minutes
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
        RETURNING id
        "#,
    )
    .bind(case_id)
    .bind(guild_id as i64)
    .bind(clean_action.as_ref())
    .bind(target_user_id.map(|id| id as i64))
    .bind(channel_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(clean_reason.as_ref())
    .bind(clean_track)
    .bind(severity_weight.max(0))
    .bind(duration_minutes)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

#[allow(clippy::too_many_arguments)]
pub async fn record_case(
    pool: &PgPool,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
    track: &str,
    severity_weight: i64,
    duration_minutes: Option<i64>,
) -> sqlx::Result<i64> {
    let clean_action = serde_snowflake::strip_nul_bytes(action);
    let clean_reason = serde_snowflake::strip_nul_bytes(reason);
    let clean_track = if track == "content" {
        "content"
    } else {
        "conduct"
    };
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO moderation_logs (
            guild_id, action, target_user_id, channel_id, moderator_id, reason,
            track, severity_weight, duration_minutes
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_action.as_ref())
    .bind(target_user_id.map(|id| id as i64))
    .bind(channel_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(clean_reason.as_ref())
    .bind(clean_track)
    .bind(severity_weight.max(0))
    .bind(duration_minutes)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

pub async fn list_actions_filtered(
    pool: &PgPool,
    guild_id: u64,
    filter: &ModerationLogFilter<'_>,
) -> sqlx::Result<(Vec<ModerationLogRow>, i64)> {
    let action_clean = filter
        .action
        .map(serde_snowflake::strip_nul_bytes)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let category_clean = filter
        .category
        .map(serde_snowflake::strip_nul_bytes)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let search_escaped = filter
        .search
        .map(serde_snowflake::strip_nul_bytes)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| crate::db::escape_like_pattern(&s));
    let from_clean = filter
        .from
        .map(serde_snowflake::strip_nul_bytes)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let to_clean = filter
        .to
        .map(serde_snowflake::strip_nul_bytes)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);

    let (total_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM moderation_logs
        WHERE guild_id = $1
          AND ($2::text IS NULL OR action = $2)
          AND ($3::text IS NULL OR (
                ($3 = 'warnings_flags' AND action IN ('warn_yellow', 'warn_red', 'flag_yellow', 'flag_red', 'flag_resolved', 'flag_reopened', 'warn_deleted', 'flag_velocity_escalated', 'flag_pattern_alert', 'flag_restricted', 'flag_unrestricted'))
             OR ($3 = 'removals' AND action IN ('timeout', 'untimeout', 'kick', 'ban', 'tempban', 'softban', 'unban', 'case_voided', 'appeal_resolved'))
             OR ($3 = 'channels' AND action IN ('lock', 'unlock', 'slowmode', 'purge'))
             OR ($3 = 'notes' AND action IN ('note', 'note_deleted'))
             OR ($3 = 'onboarding_admin' AND (action IN ('approve', 'graduate', 'ungraduate', 'pronoun_revert', 'config_updated', 'bot_nickname_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked', 'role_update', 'promote', 'demote', 'tomato_adjust', 'template_created', 'template_updated', 'template_deleted') OR action LIKE 'qa\_%' ESCAPE '\' OR action LIKE 'automod\_%' ESCAPE '\' OR action LIKE 'escalation\_%' ESCAPE '\'))
          ))
          AND ($4::bigint IS NULL OR target_user_id = $4)
          AND ($5::bigint IS NULL OR moderator_id = $5)
          AND ($6::bigint IS NULL OR channel_id = $6)
          AND ($7::text IS NULL OR LOWER(reason) LIKE '%' || LOWER($7) || '%' ESCAPE '\' OR LOWER(action) LIKE '%' || LOWER($7) || '%' ESCAPE '\')
          AND ($8::text IS NULL OR created_at >= $8)
          AND ($9::text IS NULL OR created_at <= $9)
          AND (NOT $10 OR (action NOT IN ('approve', 'graduate', 'ungraduate', 'config_updated', 'bot_nickname_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked', 'role_update', 'promote', 'demote', 'tomato_adjust', 'template_created', 'template_updated', 'template_deleted') AND action NOT LIKE 'qa\_%' ESCAPE '\' AND action NOT LIKE 'automod\_%' ESCAPE '\' AND action NOT LIKE 'escalation\_%' ESCAPE '\'))
        "#,
    )
    .bind(guild_id as i64)
    .bind(action_clean.as_deref())
    .bind(category_clean.as_deref())
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_escaped.as_deref())
    .bind(from_clean.as_deref())
    .bind(to_clean.as_deref())
    .bind(filter.disciplinary_only)
    .fetch_one(pool)
    .await?;

    let rows: Vec<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason,
               voided_at, voided_by, void_reason, track, severity_weight, duration_minutes, created_at
        FROM moderation_logs
        WHERE guild_id = $1
          AND ($2::text IS NULL OR action = $2)
          AND ($3::text IS NULL OR (
                ($3 = 'warnings_flags' AND action IN ('warn_yellow', 'warn_red', 'flag_yellow', 'flag_red', 'flag_resolved', 'flag_reopened', 'warn_deleted', 'flag_velocity_escalated', 'flag_pattern_alert', 'flag_restricted', 'flag_unrestricted'))
             OR ($3 = 'removals' AND action IN ('timeout', 'untimeout', 'kick', 'ban', 'tempban', 'softban', 'unban', 'case_voided', 'appeal_resolved'))
             OR ($3 = 'channels' AND action IN ('lock', 'unlock', 'slowmode', 'purge'))
             OR ($3 = 'notes' AND action IN ('note', 'note_deleted'))
             OR ($3 = 'onboarding_admin' AND (action IN ('approve', 'graduate', 'ungraduate', 'pronoun_revert', 'config_updated', 'bot_nickname_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked', 'role_update', 'promote', 'demote', 'tomato_adjust', 'template_created', 'template_updated', 'template_deleted') OR action LIKE 'qa\_%' ESCAPE '\' OR action LIKE 'automod\_%' ESCAPE '\' OR action LIKE 'escalation\_%' ESCAPE '\'))
          ))
          AND ($4::bigint IS NULL OR target_user_id = $4)
          AND ($5::bigint IS NULL OR moderator_id = $5)
          AND ($6::bigint IS NULL OR channel_id = $6)
          AND ($7::text IS NULL OR LOWER(reason) LIKE '%' || LOWER($7) || '%' ESCAPE '\' OR LOWER(action) LIKE '%' || LOWER($7) || '%' ESCAPE '\')
          AND ($8::text IS NULL OR created_at >= $8)
          AND ($9::text IS NULL OR created_at <= $9)
          AND (NOT $10 OR (action NOT IN ('approve', 'graduate', 'ungraduate', 'config_updated', 'bot_nickname_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked', 'role_update', 'promote', 'demote', 'tomato_adjust', 'template_created', 'template_updated', 'template_deleted') AND action NOT LIKE 'qa\_%' ESCAPE '\' AND action NOT LIKE 'automod\_%' ESCAPE '\' AND action NOT LIKE 'escalation\_%' ESCAPE '\'))
        ORDER BY created_at DESC, id DESC
        LIMIT $11 OFFSET $12
        "#,
    )
    .bind(guild_id as i64)
    .bind(action_clean.as_deref())
    .bind(category_clean.as_deref())
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_escaped.as_deref())
    .bind(from_clean.as_deref())
    .bind(to_clean.as_deref())
    .bind(filter.disciplinary_only)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total_count))
}

pub async fn list_distinct_actions(pool: &PgPool, guild_id: u64) -> sqlx::Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT action FROM moderation_logs WHERE guild_id = $1 ORDER BY action ASC",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(a,)| a).collect())
}

pub async fn list_recent_actions(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
) -> sqlx::Result<Vec<ModerationLogRow>> {
    let (rows, _) = list_actions_filtered(
        pool,
        guild_id,
        &ModerationLogFilter {
            limit,
            ..Default::default()
        },
    )
    .await?;
    Ok(rows)
}

/// Check whether a user should be treated as a returning/graduated veteran rather than newly
/// enrolled in `New In Town`.
pub async fn has_prior_onboarding_history(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<Option<bool>> {
    let latest: Option<(String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT action, reason FROM moderation_logs
        WHERE guild_id = $1 AND target_user_id = $2
          AND action IN ('approve', 'graduate', 'ungraduate', 'pronoun_revert')
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;

    match latest {
        None => Ok(None),
        Some((action, _)) if action == "ungraduate" => Ok(Some(false)),
        Some((action, reason))
            if action == "pronoun_revert"
                && reason
                    .as_deref()
                    .is_some_and(|r| r.contains("[had_new_in_town]")) =>
        {
            Ok(Some(false))
        }
        Some(_) => Ok(Some(true)),
    }
}
