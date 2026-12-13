use sqlx::PgPool;
use tracing::error;

use crate::db::networks;
use crate::serde_snowflake::truncate_chars;

use super::{
    NOTES_MAX_LEN, PrivacyError, PrivacyResult, ProcessingRestrictionRow,
    clear_census_responses_for_scope_in_tx, enforced_restriction_for_consent, restriction_label,
    sanitize_control_chars,
};

fn validate_active_restriction_type(restriction_type: &str) -> PrivacyResult<&'static str> {
    let clean = restriction_type.trim().to_ascii_lowercase();
    super::ACTIVE_RESTRICTION_TYPES
        .iter()
        .find(|(k, _)| *k == clean)
        .map(|(k, _)| *k)
        .ok_or_else(|| {
            let valid = super::ACTIVE_RESTRICTION_TYPES
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join(", ");
            PrivacyError::Validation(format!(
                "That opt-out category isn't recognized. Valid options: {valid}."
            ))
        })
}

fn validate_restriction_type(restriction_type: &str) -> PrivacyResult<&'static str> {
    let clean = restriction_type.trim().to_ascii_lowercase();
    super::RESTRICTION_TYPES
        .iter()
        .find(|(k, _)| *k == clean)
        .map(|(k, _)| *k)
        .ok_or_else(|| {
            let valid = super::ACTIVE_RESTRICTION_TYPES
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join(", ");
            PrivacyError::Validation(format!(
                "That opt-out category isn't recognized. Valid options: {valid}."
            ))
        })
}

/// Atomically add an active processing restriction in `scope_key` (idempotent via unique partial index),
/// revoking any matching active consent row so restrictions and consents remain 1:1 synchronized.
/// Adding a `census_data` restriction also clears saved `onboarding_census_responses` in `scope_key`.
pub async fn add_restriction(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
    reason: Option<&str>,
) -> PrivacyResult<(ProcessingRestrictionRow, bool)> {
    add_restriction_at(
        pool,
        super::MutationTarget::Explicit(scope_key),
        user_id,
        restriction_type,
        reason,
    )
    .await
}

/// Resolve and lock the network scope in the same transaction as the preference change.
pub async fn add_restriction_for_guild(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    restriction_type: &str,
    reason: Option<&str>,
) -> PrivacyResult<(ProcessingRestrictionRow, bool)> {
    add_restriction_at(
        pool,
        super::MutationTarget::Guild(guild_id),
        user_id,
        restriction_type,
        reason,
    )
    .await
}

async fn add_restriction_at(
    pool: &PgPool,
    target: super::MutationTarget<'_>,
    user_id: u64,
    restriction_type: &str,
    reason: Option<&str>,
) -> PrivacyResult<(ProcessingRestrictionRow, bool)> {
    let valid_type = validate_active_restriction_type(restriction_type)?;
    let clean_reason = reason
        .map(sanitize_control_chars)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, NOTES_MAX_LEN));

    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        let scope = target.lock_and_resolve(&mut tx, user_id).await?;
        let scope_key = scope.as_str();
        let inserted: Option<ProcessingRestrictionRow> = sqlx::query_as(
            r#"
            INSERT INTO processing_restrictions (scope_key, user_id, restriction_type, reason)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (scope_key, user_id, restriction_type) WHERE lifted_at IS NULL
            DO NOTHING
            RETURNING id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(valid_type)
        .bind(&clean_reason)
        .fetch_optional(&mut *tx)
        .await?;

        let result_row = if let Some(row) = inserted {
            Some((row, true))
        } else {
            let existing: Option<ProcessingRestrictionRow> = sqlx::query_as(
                r#"
                SELECT id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
                FROM processing_restrictions
                WHERE scope_key = $1 AND user_id = $2 AND restriction_type = $3 AND lifted_at IS NULL
                LIMIT 1
                "#,
            )
            .bind(scope_key)
            .bind(user_id as i64)
            .bind(valid_type)
            .fetch_optional(&mut *tx)
            .await?;
            existing.map(|row| (row, false))
        };

        if let Some((row, created)) = result_row {
            // Keep matching consent synchronized: activating a restriction revokes any active consent.
            if let Some(consent_type) = enforced_restriction_for_consent(valid_type) {
                sqlx::query(
                    r#"
                    UPDATE privacy_consents
                    SET revoked_at = utc_now_iso()
                    WHERE scope_key = $1 AND user_id = $2 AND consent_type = $3 AND revoked_at IS NULL
                    "#,
                )
                .bind(scope_key)
                .bind(user_id as i64)
                .bind(consent_type)
                .execute(&mut *tx)
                .await?;
            }
            if valid_type == "census_data" {
                let _ = clear_census_responses_for_scope_in_tx(&mut tx, scope_key, user_id).await?;
            }
            tx.commit().await?;
            return Ok((row, created));
        }
        tx.rollback().await?;
    }

    Err(PrivacyError::Conflict(
        "Opt-out state changed concurrently; please try again.".to_string(),
    ))
}

/// Lift an active processing restriction in `scope_key`. Returns `true` if a restriction (or
/// withdrawn consent lock for `profile_data`/`census_data`) was lifted.
pub async fn lift_restriction(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
    lifted_by: u64,
) -> PrivacyResult<bool> {
    lift_restriction_at(
        pool,
        super::MutationTarget::Explicit(scope_key),
        user_id,
        restriction_type,
        lifted_by,
    )
    .await
}

/// Resolve and lock the network scope in the same transaction as the preference change.
pub async fn lift_restriction_for_guild(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    restriction_type: &str,
    lifted_by: u64,
) -> PrivacyResult<bool> {
    lift_restriction_at(
        pool,
        super::MutationTarget::Guild(guild_id),
        user_id,
        restriction_type,
        lifted_by,
    )
    .await
}

async fn lift_restriction_at(
    pool: &PgPool,
    target: super::MutationTarget<'_>,
    user_id: u64,
    restriction_type: &str,
    lifted_by: u64,
) -> PrivacyResult<bool> {
    let valid_type = validate_restriction_type(restriction_type)?;
    let mut tx = pool.begin().await?;
    let scope = target.lock_and_resolve(&mut tx, user_id).await?;
    let scope_key = scope.as_str();
    let lifted_restr = sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET lifted_at = utc_now_iso(), lifted_by = $4
        WHERE scope_key = $1 AND user_id = $2 AND restriction_type = $3 AND lifted_at IS NULL
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(valid_type)
    .bind(lifted_by as i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;

    let mut lifted = lifted_restr;

    if let Some(consent_type) = enforced_restriction_for_consent(valid_type) {
        let is_consent_backed = matches!(valid_type, "profile_data" | "census_data");
        if lifted_restr || is_consent_backed {
            let has_revoked_without_active: Option<(i64,)> = sqlx::query_as(
                r#"
                SELECT 1::bigint
                FROM privacy_consents pc_rev
                WHERE pc_rev.scope_key = $1
                  AND pc_rev.user_id = $2
                  AND pc_rev.consent_type = $3
                  AND pc_rev.revoked_at IS NOT NULL
                  AND NOT EXISTS (
                      SELECT 1 FROM privacy_consents pc_act
                      WHERE pc_act.scope_key = $1
                        AND pc_act.user_id = $2
                        AND pc_act.consent_type = $3
                        AND pc_act.revoked_at IS NULL
                  )
                LIMIT 1
                "#,
            )
            .bind(scope_key)
            .bind(user_id as i64)
            .bind(consent_type)
            .fetch_optional(&mut *tx)
            .await?;

            if has_revoked_without_active.is_some() {
                sqlx::query(
                    r#"
                    INSERT INTO privacy_consents (scope_key, user_id, consent_type, source)
                    VALUES ($1, $2, $3, 'api')
                    ON CONFLICT (scope_key, user_id, consent_type) WHERE revoked_at IS NULL
                    DO NOTHING
                    "#,
                )
                .bind(scope_key)
                .bind(user_id as i64)
                .bind(consent_type)
                .execute(&mut *tx)
                .await?;
                if is_consent_backed {
                    lifted = true;
                }
            }
        }
    }

    tx.commit().await?;
    Ok(lifted)
}

pub async fn list_active_restrictions(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> PrivacyResult<Vec<ProcessingRestrictionRow>> {
    let rows: Vec<ProcessingRestrictionRow> = sqlx::query_as(
        r#"
        SELECT id, user_id, restriction_type, reason, created_at, lifted_at, lifted_by
        FROM processing_restrictions
        WHERE scope_key = $1 AND user_id = $2 AND lifted_at IS NULL
        ORDER BY created_at DESC, id DESC
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

pub async fn is_restricted(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
) -> PrivacyResult<bool> {
    let mut conn = pool.acquire().await?;
    is_restricted_on(&mut conn, scope_key, user_id, restriction_type).await
}

pub async fn is_restricted_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
) -> PrivacyResult<bool> {
    is_restricted_on(tx, scope_key, user_id, restriction_type).await
}

async fn is_restricted_on(
    conn: &mut sqlx::PgConnection,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
) -> PrivacyResult<bool> {
    let valid_type = validate_restriction_type(restriction_type)?;
    let found: Option<(i64,)> = sqlx::query_as(
        r#"
        SELECT 1::bigint
        FROM processing_restrictions
        WHERE scope_key = $1 AND user_id = $2 AND restriction_type = $3 AND lifted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(valid_type)
    .fetch_optional(&mut *conn)
    .await?;
    if found.is_some() {
        return Ok(true);
    }

    if matches!(valid_type, "profile_data" | "census_data") {
        let revoked_without_active: Option<(i64,)> = sqlx::query_as(
            r#"
            SELECT 1::bigint
            FROM privacy_consents pc_rev
            WHERE pc_rev.scope_key = $1
              AND pc_rev.user_id = $2
              AND pc_rev.consent_type = $3
              AND pc_rev.revoked_at IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1 FROM privacy_consents pc_act
                  WHERE pc_act.scope_key = $1
                    AND pc_act.user_id = $2
                    AND pc_act.consent_type = $3
                    AND pc_act.revoked_at IS NULL
              )
            LIMIT 1
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(valid_type)
        .fetch_optional(&mut *conn)
        .await?;
        return Ok(revoked_without_active.is_some());
    }

    Ok(false)
}

/// Fail-closed check for privacy enforcement across bot & API surfaces using a known `scope_key`.
pub async fn is_restricted_fail_closed(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    restriction_type: &str,
) -> bool {
    match is_restricted(pool, scope_key, user_id, restriction_type).await {
        Ok(val) => val,
        Err(err) => {
            error!(
                scope_key,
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

/// Convenience fail-closed check resolving a guild's effective privacy scope key from PostgreSQL.
pub async fn is_restricted_for_guild_fail_closed(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    restriction_type: &str,
) -> bool {
    match networks::resolve_privacy_scope_key(pool, guild_id).await {
        Ok(scope_key) => {
            is_restricted_fail_closed(pool, &scope_key, user_id, restriction_type).await
        }
        Err(err) => {
            error!(
                guild_id,
                user_id,
                restriction_type,
                error = %err,
                "Failed to resolve privacy scope key; failing closed to protect member data"
            );
            true
        }
    }
}
