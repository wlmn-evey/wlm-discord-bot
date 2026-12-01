use serde::Serialize;
use sqlx::SqlitePool;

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

pub async fn record_action(
    pool: &SqlitePool,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    channel_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
) -> sqlx::Result<i64> {
    let row: (i64,) = sqlx::query_as(
        r#"
        INSERT INTO moderation_logs (guild_id, action, target_user_id, channel_id, moderator_id, reason)
        VALUES (?, ?, ?, ?, ?, ?)
        RETURNING id
        "#,
    )
    .bind(guild_id as i64)
    .bind(action)
    .bind(target_user_id.map(|id| id as i64))
    .bind(channel_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(reason)
    .fetch_one(pool)
    .await?;

    Ok(row.0)
}

pub async fn list_actions_filtered(
    pool: &SqlitePool,
    guild_id: u64,
    filter: &ModerationLogFilter<'_>,
) -> sqlx::Result<(Vec<ModerationLogRow>, i64)> {
    let action_clean = filter.action.map(str::trim).filter(|s| !s.is_empty());
    let category_clean = filter.category.map(str::trim).filter(|s| !s.is_empty());
    let search_clean = filter.search.map(str::trim).filter(|s| !s.is_empty());
    let from_clean = filter.from.map(str::trim).filter(|s| !s.is_empty());
    let to_clean = filter.to.map(str::trim).filter(|s| !s.is_empty());
    let disciplinary_flag: i64 = if filter.disciplinary_only { 1 } else { 0 };
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);

    let (total_count,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM moderation_logs
        WHERE guild_id = ?
          AND (? IS NULL OR action = ?)
          AND (? IS NULL OR (
                (? = 'warnings_flags' AND action IN ('warn_yellow', 'warn_red', 'flag_yellow', 'flag_red', 'flag_resolved', 'flag_reopened', 'warn_deleted'))
             OR (? = 'removals' AND action IN ('timeout', 'untimeout', 'kick', 'ban', 'softban', 'unban'))
             OR (? = 'channels' AND action IN ('lock', 'unlock', 'slowmode', 'purge'))
             OR (? = 'notes' AND action IN ('note', 'note_deleted'))
             OR (? = 'onboarding_admin' AND (action IN ('approve', 'graduate', 'ungraduate', 'pronoun_revert', 'config_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked') OR action LIKE 'qa_%'))
          ))
          AND (? IS NULL OR target_user_id = ?)
          AND (? IS NULL OR moderator_id = ?)
          AND (? IS NULL OR channel_id = ?)
          AND (? IS NULL OR LOWER(reason) LIKE '%' || LOWER(?) || '%' OR LOWER(action) LIKE '%' || LOWER(?) || '%')
          AND (? IS NULL OR created_at >= ?)
          AND (? IS NULL OR created_at <= ?)
          AND (? = 0 OR (action NOT IN ('approve', 'graduate', 'ungraduate', 'config_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked') AND action NOT LIKE 'qa_%'))
        "#,
    )
    .bind(guild_id as i64)
    .bind(action_clean)
    .bind(action_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_clean)
    .bind(search_clean)
    .bind(search_clean)
    .bind(from_clean)
    .bind(from_clean)
    .bind(to_clean)
    .bind(to_clean)
    .bind(disciplinary_flag)
    .fetch_one(pool)
    .await?;

    let rows: Vec<ModerationLogRow> = sqlx::query_as(
        r#"
        SELECT id, guild_id, action, target_user_id, channel_id, moderator_id, reason, created_at
        FROM moderation_logs
        WHERE guild_id = ?
          AND (? IS NULL OR action = ?)
          AND (? IS NULL OR (
                (? = 'warnings_flags' AND action IN ('warn_yellow', 'warn_red', 'flag_yellow', 'flag_red', 'flag_resolved', 'flag_reopened', 'warn_deleted'))
             OR (? = 'removals' AND action IN ('timeout', 'untimeout', 'kick', 'ban', 'softban', 'unban'))
             OR (? = 'channels' AND action IN ('lock', 'unlock', 'slowmode', 'purge'))
             OR (? = 'notes' AND action IN ('note', 'note_deleted'))
             OR (? = 'onboarding_admin' AND (action IN ('approve', 'graduate', 'ungraduate', 'pronoun_revert', 'config_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked') OR action LIKE 'qa_%'))
          ))
          AND (? IS NULL OR target_user_id = ?)
          AND (? IS NULL OR moderator_id = ?)
          AND (? IS NULL OR channel_id = ?)
          AND (? IS NULL OR LOWER(reason) LIKE '%' || LOWER(?) || '%' OR LOWER(action) LIKE '%' || LOWER(?) || '%')
          AND (? IS NULL OR created_at >= ?)
          AND (? IS NULL OR created_at <= ?)
          AND (? = 0 OR (action NOT IN ('approve', 'graduate', 'ungraduate', 'config_updated', 'admin_backup', 'xp_adjust', 'sessions_revoked') AND action NOT LIKE 'qa_%'))
        ORDER BY created_at DESC, id DESC
        LIMIT ? OFFSET ?
        "#,
    )
    .bind(guild_id as i64)
    .bind(action_clean)
    .bind(action_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(category_clean)
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.target_user_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.moderator_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(filter.channel_id.map(|id| id as i64))
    .bind(search_clean)
    .bind(search_clean)
    .bind(search_clean)
    .bind(from_clean)
    .bind(from_clean)
    .bind(to_clean)
    .bind(to_clean)
    .bind(disciplinary_flag)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total_count))
}

pub async fn list_distinct_actions(pool: &SqlitePool, guild_id: u64) -> sqlx::Result<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT action FROM moderation_logs WHERE guild_id = ? ORDER BY action ASC",
    )
    .bind(guild_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|(a,)| a).collect())
}

pub async fn list_recent_actions(
    pool: &SqlitePool,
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
///
/// Returns:
/// - `Ok(None)` when the user has no onboarding history in `moderation_logs` (caller may check legacy `users.is_approved`)
/// - `Ok(Some(false))` when their latest onboarding event is `ungraduate` or `pronoun_revert [had_new_in_town]`
/// - `Ok(Some(true))` when they have prior `approve`, `graduate`, or veteran `pronoun_revert` history
pub async fn has_prior_onboarding_history(
    pool: &SqlitePool,
    guild_id: u64,
    user_id: u64,
) -> sqlx::Result<Option<bool>> {
    let latest: Option<(String, Option<String>)> = sqlx::query_as(
        r#"
        SELECT action, reason FROM moderation_logs
        WHERE guild_id = ? AND target_user_id = ?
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
