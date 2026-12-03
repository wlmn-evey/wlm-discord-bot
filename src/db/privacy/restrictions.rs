use sqlx::PgPool;
use tracing::error;

use crate::serde_snowflake::truncate_chars;

use super::{
    NOTES_MAX_LEN, PrivacyError, PrivacyResult, ProcessingRestrictionRow, restriction_label,
    sanitize_control_chars,
};

fn validate_restriction_type(restriction_type: &str) -> PrivacyResult<&'static str> {
    let clean = restriction_type.trim().to_ascii_lowercase();
    super::RESTRICTION_TYPES
        .iter()
        .find(|(k, _)| *k == clean)
        .map(|(k, _)| *k)
        .ok_or_else(|| {
            let valid = super::RESTRICTION_TYPES
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join(", ");
            PrivacyError::Validation(format!(
                "That opt-out category isn't recognized. Valid options: {valid}."
            ))
        })
}

/// Atomically add an active processing restriction (idempotent via unique partial index).
pub async fn add_restriction(
    pool: &PgPool,
    user_id: u64,
    restriction_type: &str,
    reason: Option<&str>,
) -> PrivacyResult<(ProcessingRestrictionRow, bool)> {
    let valid_type = validate_restriction_type(restriction_type)?;
    let clean_reason = reason
        .map(sanitize_control_chars)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, NOTES_MAX_LEN));

    for _ in 0..2 {
        let inserted: Option<ProcessingRestrictionRow> = sqlx::query_as(
            r#"
            INSERT INTO processing_restrictions (user_id, restriction_type, reason)
            VALUES ($1, $2, $3)
            ON CONFLICT (user_id, restriction_type) WHERE lifted_at IS NULL
            DO NOTHING
            RETURNING id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
            "#,
        )
        .bind(user_id as i64)
        .bind(valid_type)
        .bind(&clean_reason)
        .fetch_optional(pool)
        .await?;

        if let Some(row) = inserted {
            return Ok((row, true));
        }

        let existing: Option<ProcessingRestrictionRow> = sqlx::query_as(
            r#"
            SELECT id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
            FROM processing_restrictions
            WHERE user_id = $1 AND restriction_type = $2 AND lifted_at IS NULL
            LIMIT 1
            "#,
        )
        .bind(user_id as i64)
        .bind(valid_type)
        .fetch_optional(pool)
        .await?;

        if let Some(row) = existing {
            return Ok((row, false));
        }
    }

    Err(PrivacyError::Conflict(
        "Opt-out state changed concurrently; please try again.".to_string(),
    ))
}

/// Lift an active processing restriction. Returns `true` if a restriction was lifted.
pub async fn lift_restriction(
    pool: &PgPool,
    user_id: u64,
    restriction_type: &str,
    lifted_by: u64,
) -> PrivacyResult<bool> {
    let valid_type = validate_restriction_type(restriction_type)?;
    let res = sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET lifted_at = utc_now_iso(), lifted_by = $3
        WHERE user_id = $1 AND restriction_type = $2 AND lifted_at IS NULL
        "#,
    )
    .bind(user_id as i64)
    .bind(valid_type)
    .bind(lifted_by as i64)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
}

pub async fn list_active_restrictions(
    pool: &PgPool,
    user_id: u64,
) -> PrivacyResult<Vec<ProcessingRestrictionRow>> {
    let rows: Vec<ProcessingRestrictionRow> = sqlx::query_as(
        r#"
        SELECT id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
        FROM processing_restrictions
        WHERE user_id = $1 AND lifted_at IS NULL
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(user_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn is_restricted(
    pool: &PgPool,
    user_id: u64,
    restriction_type: &str,
) -> PrivacyResult<bool> {
    let valid_type = validate_restriction_type(restriction_type)?;
    let found: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT 1::bigint
        FROM processing_restrictions
        WHERE user_id = $1 AND restriction_type = $2 AND lifted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(user_id as i64)
    .bind(valid_type)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Fail-closed check for privacy enforcement across bot & API surfaces:
/// if the database check fails, returns `true` (restricted) so opted-out data is never processed.
pub async fn is_restricted_fail_closed(
    pool: &PgPool,
    user_id: u64,
    restriction_type: &str,
) -> bool {
    match is_restricted(pool, user_id, restriction_type).await {
        Ok(val) => val,
        Err(err) => {
            error!(
                user_id,
                restriction_type,
                label = restriction_label(restriction_type).unwrap_or("unknown"),
                error = %err,
                "Privacy restriction check failed; failing closed to protect member data"
            );
            true
        }
    }
}
