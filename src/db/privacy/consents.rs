use sqlx::PgPool;

use super::{
    PrivacyConsentRow, PrivacyError, PrivacyResult, clear_census_responses_for_scope_in_tx,
    enforced_restriction_for_consent,
};

fn validate_consent_type(consent_type: &str) -> PrivacyResult<&'static str> {
    let clean = consent_type.trim().to_ascii_lowercase();
    super::CONSENT_TYPES
        .iter()
        .find(|(k, _)| *k == clean)
        .map(|(k, _)| *k)
        .ok_or_else(|| {
            let valid = super::ACTIVE_CONSENT_TYPES
                .iter()
                .map(|(_, label)| *label)
                .collect::<Vec<_>>()
                .join(", ");
            PrivacyError::Validation(format!(
                "That consent category isn't recognized. Valid options: {valid}."
            ))
        })
}

fn normalize_source(source: &str) -> &'static str {
    match source.trim() {
        "onboarding" => "onboarding",
        "web_dashboard" => "web_dashboard",
        "api" => "api",
        "admin" => "admin",
        _ => "bot_command",
    }
}

/// Atomically record an active consent grant in `scope_key` (idempotent via unique partial index)
/// and lift any corresponding active `processing_restrictions` entry so consents and opt-outs stay
/// 1:1 synchronized.
pub async fn grant_consent(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    consent_type: &str,
    source: &str,
) -> PrivacyResult<(PrivacyConsentRow, bool)> {
    grant_consent_at(
        pool,
        super::MutationTarget::Explicit(scope_key),
        user_id,
        consent_type,
        source,
    )
    .await
}

/// Resolve and lock the network scope in the same transaction as the preference change.
pub async fn grant_consent_for_guild(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    consent_type: &str,
    source: &str,
) -> PrivacyResult<(PrivacyConsentRow, bool)> {
    grant_consent_at(
        pool,
        super::MutationTarget::Guild(guild_id),
        user_id,
        consent_type,
        source,
    )
    .await
}

async fn grant_consent_at(
    pool: &PgPool,
    target: super::MutationTarget<'_>,
    user_id: u64,
    consent_type: &str,
    source: &str,
) -> PrivacyResult<(PrivacyConsentRow, bool)> {
    let valid_type = validate_consent_type(consent_type)?;
    let clean_source = normalize_source(source);

    for _ in 0..2 {
        let mut tx = pool.begin().await?;
        let scope = target.lock_and_resolve(&mut tx, user_id).await?;
        let scope_key = scope.as_str();

        // Enrollment may record first consent, never undo a later explicit withdrawal.
        if valid_type == "census_data"
            && clean_source == "onboarding"
            && super::restrictions::is_restricted_in_tx(&mut tx, scope_key, user_id, valid_type)
                .await?
        {
            return Err(PrivacyError::Conflict(
                "Re-enable the census in Privacy Settings before submitting a new answer.".into(),
            ));
        }

        let inserted: Option<PrivacyConsentRow> = sqlx::query_as(
            r#"
            INSERT INTO privacy_consents (scope_key, user_id, consent_type, source)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (scope_key, user_id, consent_type) WHERE revoked_at IS NULL
            DO NOTHING
            RETURNING id, user_id, consent_type, source, granted_at, revoked_at
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(valid_type)
        .bind(clean_source)
        .fetch_optional(&mut *tx)
        .await?;

        let result_row = if let Some(row) = inserted {
            Some((row, true))
        } else {
            let existing: Option<PrivacyConsentRow> = sqlx::query_as(
                r#"
                SELECT id, user_id, consent_type, source, granted_at, revoked_at
                FROM privacy_consents
                WHERE scope_key = $1 AND user_id = $2 AND consent_type = $3 AND revoked_at IS NULL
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
            // Keep overlapping/enforced restrictions synchronized: granting consent lifts any active restriction.
            if let Some(restriction_type) = enforced_restriction_for_consent(valid_type) {
                sqlx::query(
                    r#"
                    UPDATE processing_restrictions
                    SET lifted_at = utc_now_iso(), lifted_by = $2
                    WHERE scope_key = $1 AND user_id = $2 AND restriction_type = $3 AND lifted_at IS NULL
                    "#,
                )
                .bind(scope_key)
                .bind(user_id as i64)
                .bind(restriction_type)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            return Ok((row, created));
        }
        tx.rollback().await?;
    }

    Err(PrivacyError::Conflict(
        "Consent state changed concurrently; please try again.".to_string(),
    ))
}

/// Revoke an active consent grant in `scope_key` and enforce withdrawal at runtime:
/// - All runtime-enforced categories (`xp_tracking`, `game_participation`, `qa_participation`,
///   `profile_data`, `census_data`) activate the corresponding `processing_restrictions` row
///   atomically so 730-day `privacy_consents` retention anonymization never silently lifts an
///   active withdrawal pause.
/// - `census_data` also clears saved `onboarding_census_responses` in `scope_key`.
/// - `profile_data` blocks profile edits, hides saved profiles, and skips birthday announcements.
///
/// Returns `true` if an active consent was revoked or runtime enforcement state changed.
pub async fn revoke_consent(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    consent_type: &str,
) -> PrivacyResult<bool> {
    revoke_consent_at(
        pool,
        super::MutationTarget::Explicit(scope_key),
        user_id,
        consent_type,
    )
    .await
}

/// Resolve and lock the network scope in the same transaction as the preference change.
pub async fn revoke_consent_for_guild(
    pool: &PgPool,
    guild_id: u64,
    user_id: u64,
    consent_type: &str,
) -> PrivacyResult<bool> {
    revoke_consent_at(
        pool,
        super::MutationTarget::Guild(guild_id),
        user_id,
        consent_type,
    )
    .await
}

async fn revoke_consent_at(
    pool: &PgPool,
    target: super::MutationTarget<'_>,
    user_id: u64,
    consent_type: &str,
) -> PrivacyResult<bool> {
    let valid_type = validate_consent_type(consent_type)?;
    let mut tx = pool.begin().await?;
    let scope = target.lock_and_resolve(&mut tx, user_id).await?;
    let scope_key = scope.as_str();

    let revoked_active = sqlx::query(
        r#"
        UPDATE privacy_consents
        SET revoked_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2 AND consent_type = $3 AND revoked_at IS NULL
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(valid_type)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0;

    let mut state_changed = revoked_active;

    if let Some(restriction_type) = enforced_restriction_for_consent(valid_type) {
        let added = sqlx::query(
            r#"
            INSERT INTO processing_restrictions (scope_key, user_id, restriction_type, reason)
            VALUES ($1, $2, $3, 'Consent revoked')
            ON CONFLICT (scope_key, user_id, restriction_type) WHERE lifted_at IS NULL
            DO NOTHING
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(restriction_type)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        state_changed = state_changed || added;
    }

    if valid_type == "census_data" {
        let cleared = clear_census_responses_for_scope_in_tx(&mut tx, scope_key, user_id).await?;
        if cleared > 0 {
            state_changed = true;
        }
    }

    if matches!(valid_type, "profile_data" | "census_data") && !revoked_active {
        // Also record an Art. 7 consent-withdrawal timeline entry if the member never previously
        // pressed "Grant Consent" (e.g., created a profile before explicit consent existed).
        // Runtime enforcement is anchored by the active `processing_restrictions` row above so
        // 730-day `privacy_consents` retention anonymization never lifts a live pause.
        let already_revoked: Option<(i64,)> = sqlx::query_as(
            r#"
            SELECT 1::bigint
            FROM privacy_consents
            WHERE scope_key = $1 AND user_id = $2 AND consent_type = $3 AND revoked_at IS NOT NULL
            LIMIT 1
            "#,
        )
        .bind(scope_key)
        .bind(user_id as i64)
        .bind(valid_type)
        .fetch_optional(&mut *tx)
        .await?;

        if already_revoked.is_none() {
            sqlx::query(
                r#"
                INSERT INTO privacy_consents (scope_key, user_id, consent_type, source, granted_at, revoked_at)
                VALUES ($1, $2, $3, 'api', utc_now_iso(), utc_now_iso())
                "#,
            )
            .bind(scope_key)
            .bind(user_id as i64)
            .bind(valid_type)
            .execute(&mut *tx)
            .await?;
            state_changed = true;
        }
    }

    tx.commit().await?;
    Ok(state_changed)
}

pub async fn list_active_consents(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
) -> PrivacyResult<Vec<PrivacyConsentRow>> {
    let rows: Vec<PrivacyConsentRow> = sqlx::query_as(
        r#"
        SELECT id, user_id, consent_type, source, granted_at, revoked_at
        FROM privacy_consents
        WHERE scope_key = $1 AND user_id = $2 AND revoked_at IS NULL
        ORDER BY granted_at DESC, id DESC
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}
