use sqlx::PgPool;

use super::{PrivacyConsentRow, PrivacyError, PrivacyResult};

fn validate_consent_type(consent_type: &str) -> PrivacyResult<&'static str> {
    let clean = consent_type.trim().to_ascii_lowercase();
    super::CONSENT_TYPES
        .iter()
        .find(|(k, _)| *k == clean)
        .map(|(k, _)| *k)
        .ok_or_else(|| {
            let valid = super::CONSENT_TYPES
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

/// Atomically record an active consent grant in `scope_key` (idempotent via unique partial index).
pub async fn grant_consent(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    consent_type: &str,
    source: &str,
) -> PrivacyResult<(PrivacyConsentRow, bool)> {
    let valid_type = validate_consent_type(consent_type)?;
    let clean_source = normalize_source(source);

    for _ in 0..2 {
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
        .fetch_optional(pool)
        .await?;

        if let Some(row) = inserted {
            return Ok((row, true));
        }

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
        .fetch_optional(pool)
        .await?;

        if let Some(row) = existing {
            return Ok((row, false));
        }
    }

    Err(PrivacyError::Conflict(
        "Consent state changed concurrently; please try again.".to_string(),
    ))
}

/// Revoke an active consent grant in `scope_key`. Returns `true` if an active consent was revoked.
pub async fn revoke_consent(
    pool: &PgPool,
    scope_key: &str,
    user_id: u64,
    consent_type: &str,
) -> PrivacyResult<bool> {
    let valid_type = validate_consent_type(consent_type)?;
    let res = sqlx::query(
        r#"
        UPDATE privacy_consents
        SET revoked_at = utc_now_iso()
        WHERE scope_key = $1 AND user_id = $2 AND consent_type = $3 AND revoked_at IS NULL
        "#,
    )
    .bind(scope_key)
    .bind(user_id as i64)
    .bind(valid_type)
    .execute(pool)
    .await?;

    Ok(res.rows_affected() > 0)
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
