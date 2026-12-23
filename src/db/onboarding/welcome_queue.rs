use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgPool};

use crate::serde_snowflake;

use super::{OnboardingError, OnboardingResult};

/// Duration (hours) after which a volunteer's Welcome Queue claim is considered stale and may
/// be taken over or released by another Welcome Wagon volunteer without admin force-override.
pub const WELCOME_CLAIM_TTL_HOURS: i64 = 24;

/// Returns `true` if a Welcome Queue claim timestamp is missing, unparseable, or at least
/// `WELCOME_CLAIM_TTL_HOURS` (24h) old relative to `now`.
pub fn is_welcome_claim_expired(claimed_at: Option<&str>, now: DateTime<Utc>) -> bool {
    let Some(raw) = claimed_at.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| {
            now.signed_duration_since(dt.with_timezone(&Utc))
                >= Duration::hours(WELCOME_CLAIM_TTL_HOURS)
        })
        .unwrap_or(true)
}

#[derive(Debug, Clone, FromRow, Serialize)]
pub struct WelcomeQueueItemRow {
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub guild_id: i64,
    #[serde(serialize_with = "serde_snowflake::serialize_i64")]
    pub user_id: i64,
    pub status: String,
    pub approved_at: String,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub claimed_by: Option<i64>,
    pub claimed_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub engaged_by: Option<i64>,
    pub engaged_at: Option<String>,
    #[serde(serialize_with = "serde_snowflake::serialize_opt_i64")]
    pub escalated_by: Option<i64>,
    pub escalated_at: Option<String>,
    pub escalation_reason: Option<String>,
    pub falling_off_flagged_at: Option<String>,
    pub notes: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct FallingOffCandidateRow {
    pub user_id: i64,
    pub approved_at: String,
    pub status: String,
    pub claimed_by: Option<i64>,
}

/// Insert a newly approved newcomer into the Welcome Queue idempotently.
/// If a departed member rejoins and is freshly approved, resets them cleanly to `pending`.
pub async fn enqueue_welcome_item(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    approved_at: Option<&str>,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let row: WelcomeQueueItemRow = sqlx::query_as(
        "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, updated_at)
         VALUES ($1, $2, 'pending', COALESCE($3, utc_now_iso()), utc_now_iso())
         ON CONFLICT (guild_id, user_id) DO UPDATE SET
             status = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN 'pending'
                 ELSE welcome_queue_items.status
             END,
             approved_at = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN COALESCE($3, utc_now_iso())
                 ELSE welcome_queue_items.approved_at
             END,
             claimed_by = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.claimed_by
             END,
             claimed_at = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.claimed_at
             END,
             engaged_by = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.engaged_by
             END,
             engaged_at = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.engaged_at
             END,
             escalated_by = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.escalated_by
             END,
             escalated_at = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.escalated_at
             END,
             escalation_reason = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.escalation_reason
             END,
             falling_off_flagged_at = CASE
                 WHEN welcome_queue_items.status = 'departed' THEN NULL
                 ELSE welcome_queue_items.falling_off_flagged_at
             END,
             updated_at = utc_now_iso()
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(approved_at)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

pub async fn get_welcome_item(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<Option<WelcomeQueueItemRow>> {
    let row: Option<WelcomeQueueItemRow> = sqlx::query_as(
        "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                falling_off_flagged_at, notes, updated_at
         FROM welcome_queue_items
         WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn list_welcome_queue(
    pool: &PgPool,
    guild_id: u64,
    include_terminal: bool,
) -> OnboardingResult<Vec<WelcomeQueueItemRow>> {
    let rows: Vec<WelcomeQueueItemRow> = if include_terminal {
        sqlx::query_as(
            "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                    engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                    falling_off_flagged_at, notes, updated_at
             FROM welcome_queue_items
             WHERE guild_id = $1
             ORDER BY approved_at DESC, user_id ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                    engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                    falling_off_flagged_at, notes, updated_at
             FROM welcome_queue_items
             WHERE guild_id = $1 AND status NOT IN ('graduated', 'departed')
             ORDER BY
                 CASE status
                     WHEN 'escalated' THEN 0
                     WHEN 'pending' THEN 1
                     WHEN 'claimed' THEN 2
                     WHEN 'engaged' THEN 3
                     ELSE 4
                 END,
                 approved_at ASC",
        )
        .bind(guild_id as i64)
        .fetch_all(pool)
        .await?
    };
    Ok(rows)
}

pub async fn get_welcome_queue_map(
    pool: &PgPool,
    guild_id: u64,
) -> OnboardingResult<HashMap<u64, WelcomeQueueItemRow>> {
    let rows = list_welcome_queue(pool, guild_id, true).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| (r.user_id > 0).then_some((r.user_id as u64, r)))
        .collect())
}

/// Atomically claim a newcomer for welcoming. Upserts the row if an existing New In Town
/// member hasn't been inserted into `welcome_queue_items` yet.
/// Fails with `AlreadyClaimedBy(other_uid)` when claimed by someone else unless `force` is true.
pub async fn claim_welcome_item(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: u64,
    force: bool,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, updated_at)
         VALUES ($1, $2, 'pending', utc_now_iso(), utc_now_iso())
         ON CONFLICT (guild_id, user_id) DO NOTHING",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let current: WelcomeQueueItemRow = sqlx::query_as(
        "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                falling_off_flagged_at, notes, updated_at
         FROM welcome_queue_items
         WHERE guild_id = $1 AND user_id = $2
         FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if current.status == "graduated" || current.status == "departed" {
        return Err(OnboardingError::Conflict(format!(
            "Cannot claim a member whose welcome queue status is '{}'.",
            current.status
        )));
    }

    if let Some(existing_claimer) = current.claimed_by
        && existing_claimer > 0
        && existing_claimer as u64 != actor_id
        && !force
        && !is_welcome_claim_expired(current.claimed_at.as_deref(), Utc::now())
    {
        return Err(OnboardingError::AlreadyClaimedBy(existing_claimer as u64));
    }

    let next_status = if current.status == "escalated" || current.status == "engaged" {
        current.status.as_str()
    } else {
        "claimed"
    };

    let updated: WelcomeQueueItemRow = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = $3,
             claimed_by = $4,
             claimed_at = utc_now_iso(),
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(next_status)
    .bind(actor_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(updated)
}

pub async fn unclaim_welcome_item(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: u64,
    is_admin: bool,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let mut tx = pool.begin().await?;
    let Some(current) = sqlx::query_as::<_, WelcomeQueueItemRow>(
        "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                falling_off_flagged_at, notes, updated_at
         FROM welcome_queue_items
         WHERE guild_id = $1 AND user_id = $2
         FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(OnboardingError::NotFound(
            "Welcome queue entry not found.".into(),
        ));
    };

    if let Some(existing_claimer) = current.claimed_by
        && existing_claimer > 0
        && existing_claimer as u64 != actor_id
        && !is_admin
        && !is_welcome_claim_expired(current.claimed_at.as_deref(), Utc::now())
    {
        return Err(OnboardingError::AlreadyClaimedBy(existing_claimer as u64));
    }

    let next_status = if current.status == "claimed" {
        "pending"
    } else {
        current.status.as_str()
    };

    let updated: WelcomeQueueItemRow = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = $3,
             claimed_by = NULL,
             claimed_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(next_status)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(updated)
}

pub async fn mark_welcome_engaged(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: Option<u64>,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, updated_at)
         VALUES ($1, $2, 'pending', utc_now_iso(), utc_now_iso())
         ON CONFLICT (guild_id, user_id) DO NOTHING",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let current: WelcomeQueueItemRow = sqlx::query_as(
        "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                falling_off_flagged_at, notes, updated_at
         FROM welcome_queue_items
         WHERE guild_id = $1 AND user_id = $2
         FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if matches!(current.status.as_str(), "graduated" | "departed") {
        return Err(OnboardingError::Conflict(format!(
            "Cannot mark a member as engaged whose welcome queue status is '{}'.",
            current.status
        )));
    }

    let row: WelcomeQueueItemRow = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = 'engaged',
             engaged_by = COALESCE($3, engaged_by),
             engaged_at = utc_now_iso(),
             falling_off_flagged_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(actor_id.map(|v| v as i64))
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

/// Revert an `engaged` welcome queue item back to `claimed` (if someone claimed it) or `pending`.
pub async fn revert_welcome_engaged(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let row: Option<WelcomeQueueItemRow> = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = CASE WHEN claimed_by IS NOT NULL THEN 'claimed' ELSE 'pending' END,
             engaged_by = NULL,
             engaged_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2 AND status = 'engaged'
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_optional(pool)
    .await?;
    row.ok_or_else(|| {
        OnboardingError::Conflict("This member is not currently marked as engaged.".into())
    })
}

pub async fn escalate_welcome_item(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    actor_id: Option<u64>,
    reason: &str,
) -> OnboardingResult<WelcomeQueueItemRow> {
    let cleaned = reason.trim();
    if cleaned.is_empty() || cleaned.chars().count() > 500 {
        return Err(OnboardingError::Validation(
            "Escalation reason must be between 1 and 500 characters.".into(),
        ));
    }

    let mut tx = pool.begin().await?;

    sqlx::query(
        "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, updated_at)
         VALUES ($1, $2, 'pending', utc_now_iso(), utc_now_iso())
         ON CONFLICT (guild_id, user_id) DO NOTHING",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(&mut *tx)
    .await?;

    let current: WelcomeQueueItemRow = sqlx::query_as(
        "SELECT guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                falling_off_flagged_at, notes, updated_at
         FROM welcome_queue_items
         WHERE guild_id = $1 AND user_id = $2
         FOR UPDATE",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;

    if matches!(current.status.as_str(), "graduated" | "departed") {
        return Err(OnboardingError::Conflict(format!(
            "Cannot escalate a member whose welcome queue status is '{}'.",
            current.status
        )));
    }

    let row: WelcomeQueueItemRow = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = 'escalated',
             escalated_by = $3,
             escalated_at = utc_now_iso(),
             escalation_reason = $4,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(actor_id.map(|v| v as i64))
    .bind(cleaned)
    .fetch_one(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(row)
}

pub async fn resolve_welcome_escalation(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    next_status: &str,
) -> OnboardingResult<WelcomeQueueItemRow> {
    if !matches!(next_status, "pending" | "claimed" | "engaged") {
        return Err(OnboardingError::Validation(
            "Resolved status must be 'pending', 'claimed', or 'engaged'.".into(),
        ));
    }

    let row: Option<WelcomeQueueItemRow> = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET status = CASE
                 WHEN $3 = 'claimed' AND claimed_by IS NULL THEN 'pending'
                 ELSE $3
             END,
             escalated_by = NULL,
             escalated_at = NULL,
             escalation_reason = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2 AND status = 'escalated'
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(next_status)
    .fetch_optional(pool)
    .await?;
    row.ok_or_else(|| OnboardingError::Conflict("This member is not currently escalated.".into()))
}

/// A handoff note that was saved.
pub struct SavedWelcomeNote {
    pub row: WelcomeQueueItemRow,
    /// The note that was there before, if it said something else.
    pub replaced: Option<String>,
}

pub async fn update_welcome_notes(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    notes: &str,
) -> OnboardingResult<SavedWelcomeNote> {
    let cleaned = notes.trim();
    if cleaned.chars().count() > 1000 {
        return Err(OnboardingError::Validation(
            "Welcome queue notes must be 1,000 characters or fewer.".into(),
        ));
    }

    let mut tx = pool.begin().await?;
    // This adds the person if they weren't in the queue yet, and holds on to their entry until the
    // new note is saved. So of two notes saved at the same moment, one always knows about the other.
    let before: String = sqlx::query_scalar(
        "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, updated_at)
         VALUES ($1, $2, 'pending', utc_now_iso(), utc_now_iso())
         ON CONFLICT (guild_id, user_id) DO UPDATE SET updated_at = utc_now_iso()
         RETURNING notes",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .fetch_one(&mut *tx)
    .await?;
    let row: WelcomeQueueItemRow = sqlx::query_as(
        "UPDATE welcome_queue_items
         SET notes = $3, updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2
         RETURNING guild_id, user_id, status, approved_at, claimed_by, claimed_at,
                   engaged_by, engaged_at, escalated_by, escalated_at, escalation_reason,
                   falling_off_flagged_at, notes, updated_at",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .bind(cleaned)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    let replaced = (!before.is_empty() && before != row.notes).then_some(before);
    Ok(SavedWelcomeNote { row, replaced })
}

pub async fn mark_welcome_graduated(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE welcome_queue_items
         SET status = 'graduated',
             claimed_by = NULL,
             claimed_at = NULL,
             falling_off_flagged_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_welcome_ungraduated(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE welcome_queue_items
         SET status = 'pending',
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2 AND status = 'graduated'",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_welcome_departed(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<()> {
    sqlx::query(
        "UPDATE welcome_queue_items
         SET status = 'departed',
             claimed_by = NULL,
             claimed_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = $2 AND status NOT IN ('graduated', 'departed')",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Clear `falling_off_flagged_at` for a newcomer who has resumed chatting/activity (`COMM-10`).
pub async fn clear_falling_off_flag_for_user(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
) -> OnboardingResult<bool> {
    let res = sqlx::query(
        "UPDATE welcome_queue_items
         SET falling_off_flagged_at = NULL,
             updated_at = utc_now_iso()
         WHERE guild_id = $1
           AND user_id = $2
           AND falling_off_flagged_at IS NOT NULL",
    )
    .bind(guild_id as i64)
    .bind(user_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() > 0)
}

/// Clear stale `falling_off_flagged_at` badges for any queued newcomer who now has `xp > 0`
/// or `message_count > 0` (`COMM-10`).
pub async fn clear_stale_falling_off_flags(pool: &PgPool, guild_id: u64) -> OnboardingResult<u64> {
    let res = sqlx::query(
        "UPDATE welcome_queue_items w
         SET falling_off_flagged_at = NULL,
             updated_at = utc_now_iso()
         WHERE w.guild_id = $1
           AND w.falling_off_flagged_at IS NOT NULL
           AND (
               EXISTS (
                   SELECT 1 FROM users u
                   WHERE u.guild_id = w.guild_id AND u.user_id = w.user_id AND u.xp > 0
               )
               OR EXISTS (
                   SELECT 1 FROM activity a
                   WHERE a.guild_id = w.guild_id AND a.user_id = w.user_id AND a.message_count > 0
               )
           )",
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Find approved newcomers in the Welcome Queue with 0 messages and 0 XP whose `approved_at`
/// is on or before `cutoff_iso`, who haven't been flagged for falling-off yet, and who do NOT
/// hold an active `xp_tracking` GDPR restriction in `privacy_scope_key` (`PRIV-10`).
pub async fn list_falling_off_candidates_for_scope(
    pool: &PgPool,
    guild_id: u64,
    privacy_scope_key: &str,
    cutoff_iso: &str,
) -> OnboardingResult<Vec<FallingOffCandidateRow>> {
    let rows: Vec<FallingOffCandidateRow> = sqlx::query_as(
        "SELECT w.user_id, w.approved_at, w.status, w.claimed_by
         FROM welcome_queue_items w
         LEFT JOIN users u ON u.guild_id = w.guild_id AND u.user_id = w.user_id
         LEFT JOIN activity a ON a.guild_id = w.guild_id AND a.user_id = w.user_id
         WHERE w.guild_id = $1
           AND w.status IN ('pending', 'claimed')
           AND w.falling_off_flagged_at IS NULL
           AND w.approved_at <= $2
           AND COALESCE(u.is_approved, TRUE) = TRUE
           AND COALESCE(u.xp, 0) = 0
           AND COALESCE(a.message_count, 0) = 0
           AND NOT EXISTS (
               SELECT 1 FROM processing_restrictions pr
               WHERE pr.scope_key = $3
                 AND pr.user_id = w.user_id
                 AND pr.restriction_type = 'xp_tracking'
                 AND pr.lifted_at IS NULL
           )
         ORDER BY w.approved_at ASC
         LIMIT 100",
    )
    .bind(guild_id as i64)
    .bind(cutoff_iso)
    .bind(privacy_scope_key)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Find approved newcomers in the Welcome Queue with 0 messages and 0 XP whose `approved_at`
/// is on or before `cutoff_iso` and who haven't been flagged for falling-off yet
/// (using the default guild-local privacy scope `guild:<guild_id>`).
pub async fn list_falling_off_candidates(
    pool: &PgPool,
    guild_id: u64,
    cutoff_iso: &str,
) -> OnboardingResult<Vec<FallingOffCandidateRow>> {
    list_falling_off_candidates_for_scope(pool, guild_id, &format!("guild:{guild_id}"), cutoff_iso)
        .await
}

pub async fn mark_falling_off_flagged(
    pool: &PgPool,
    guild_id: u64,
    user_ids: &[u64],
) -> OnboardingResult<u64> {
    if user_ids.is_empty() {
        return Ok(0);
    }
    let ids: Vec<i64> = user_ids.iter().map(|&u| u as i64).collect();
    let res = sqlx::query(
        "UPDATE welcome_queue_items
         SET falling_off_flagged_at = utc_now_iso(),
             updated_at = utc_now_iso()
         WHERE guild_id = $1 AND user_id = ANY($2) AND falling_off_flagged_at IS NULL",
    )
    .bind(guild_id as i64)
    .bind(&ids)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}
