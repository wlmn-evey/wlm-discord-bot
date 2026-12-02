use sqlx::PgPool;

use crate::serde_snowflake::truncate_chars;

use super::{
    DSR_TYPE_METADATA, DsrArchiveRow, DsrRow, NOTES_MAX_LEN, PrivacyError, PrivacyResult,
    PrivacySettingsRow, USERNAME_MAX_LEN, sanitize_control_chars,
};

fn validate_dsr_type(raw: &str) -> PrivacyResult<&'static str> {
    let clean = raw.trim().to_ascii_lowercase();
    DSR_TYPE_METADATA
        .iter()
        .find(|(k, _, _)| *k == clean)
        .map(|(k, _, _)| *k)
        .ok_or_else(|| {
            PrivacyError::Validation(
                "Please choose one of the listed data request types.".to_string(),
            )
        })
}

fn validate_dsr_status(raw: &str) -> PrivacyResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pending" => Ok("pending"),
        "in_progress" => Ok("in_progress"),
        "completed" => Ok("completed"),
        "rejected" => Ok("rejected"),
        _ => Err(PrivacyError::Validation(
            "Invalid status. Expected pending, in_progress, completed, or rejected.".to_string(),
        )),
    }
}

/// Submit a Data Subject Request. Idempotent on `(discord_user_id, request_type)` for active
/// (`pending`/`in_progress`) requests so duplicate public submissions cannot probe existing users.
pub async fn submit_dsr(
    pool: &PgPool,
    guild_id: u64,
    discord_user_id: u64,
    discord_username: Option<&str>,
    request_type: &str,
    requester_notes: Option<&str>,
) -> PrivacyResult<(DsrRow, bool)> {
    let valid_type = validate_dsr_type(request_type)?;
    let clean_username = discord_username
        .map(sanitize_control_chars)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(&s, USERNAME_MAX_LEN));
    let clean_notes = requester_notes
        .map(sanitize_control_chars)
        .map(|s| truncate_chars(&s, NOTES_MAX_LEN))
        .unwrap_or_default();

    let inserted: Option<DsrRow> = sqlx::query_as(
        r#"
        INSERT INTO data_subject_requests (
            guild_id, discord_user_id, discord_username, request_type, requester_notes
        )
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (discord_user_id, request_type) WHERE status IN ('pending', 'in_progress')
        DO NOTHING
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(discord_user_id as i64)
    .bind(&clean_username)
    .bind(valid_type)
    .bind(&clean_notes)
    .fetch_optional(pool)
    .await?;

    if let Some(row) = inserted {
        return Ok((row, true));
    }

    let existing: DsrRow = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE discord_user_id = $1 AND request_type = $2 AND status IN ('pending', 'in_progress')
        ORDER BY id DESC
        LIMIT 1
        "#,
    )
    .bind(discord_user_id as i64)
    .bind(valid_type)
    .fetch_one(pool)
    .await?;

    Ok((existing, false))
}

pub async fn list_dsrs(
    pool: &PgPool,
    guild_id: u64,
    status: Option<&str>,
    limit: i64,
    offset: i64,
) -> PrivacyResult<(Vec<DsrRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);
    let clean_status = match status.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(validate_dsr_status(s)?),
        None => None,
    };

    let (total,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM data_subject_requests
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_status)
    .fetch_one(pool)
    .await?;

    let rows: Vec<DsrRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE guild_id = $1
          AND ($2::text IS NULL OR status = $2)
        ORDER BY
            CASE WHEN status IN ('pending', 'in_progress') THEN 0 ELSE 1 END ASC,
            created_at DESC,
            id DESC
        LIMIT $3 OFFSET $4
        "#,
    )
    .bind(guild_id as i64)
    .bind(clean_status)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    Ok((rows, total))
}

pub async fn get_dsr(pool: &PgPool, guild_id: u64, dsr_id: i64) -> PrivacyResult<Option<DsrRow>> {
    let row: Option<DsrRow> = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE guild_id = $1 AND id = $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

pub async fn verify_dsr_identity(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
) -> PrivacyResult<DsrRow> {
    let existing = get_dsr(pool, guild_id, dsr_id)
        .await?
        .ok_or_else(|| PrivacyError::NotFound("Data request not found.".to_string()))?;

    if matches!(existing.status.as_str(), "completed" | "rejected") {
        return Err(PrivacyError::Conflict(
            "Cannot modify a data request that is already finalized.".to_string(),
        ));
    }

    let updated: DsrRow = sqlx::query_as(
        r#"
        UPDATE data_subject_requests
        SET identity_verified = TRUE,
            identity_verified_by = $3,
            identity_verified_at = utc_now_iso(),
            status = CASE WHEN status = 'pending' THEN 'in_progress' ELSE status END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .bind(admin_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(updated)
}

/// Update admin notes and/or status for non-erasure DSR workflows (or reject any DSR).
/// Erasure DSRs cannot be marked `completed` via PATCH — they must execute via `execute_member_erasure`.
pub async fn update_dsr(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    new_status: Option<&str>,
    admin_notes: Option<&str>,
) -> PrivacyResult<DsrRow> {
    let existing = get_dsr(pool, guild_id, dsr_id)
        .await?
        .ok_or_else(|| PrivacyError::NotFound("Data request not found.".to_string()))?;

    let target_status = match new_status.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => validate_dsr_status(s)?,
        None => existing.status.as_str(),
    };

    if existing.request_type == "erasure" && target_status == "completed" {
        return Err(PrivacyError::Conflict(
            "Erasure requests must be completed using the Execute Erasure workflow, not a manual status change."
                .to_string(),
        ));
    }

    let merged_notes = match admin_notes {
        Some(raw) => truncate_chars(&sanitize_control_chars(raw), NOTES_MAX_LEN),
        None => existing.admin_notes.clone(),
    };

    if matches!(target_status, "completed" | "rejected") && merged_notes.trim().is_empty() {
        return Err(PrivacyError::Validation(
            "Admin notes are required when completing or rejecting a data request.".to_string(),
        ));
    }

    let finalizing = matches!(target_status, "completed" | "rejected");
    let updated: DsrRow = sqlx::query_as(
        r#"
        UPDATE data_subject_requests
        SET status = $3,
            admin_notes = $4,
            completed_by = CASE WHEN $5 THEN $6 ELSE completed_by END,
            completed_at = CASE WHEN $5 THEN COALESCE(completed_at, utc_now_iso()) ELSE completed_at END,
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .bind(target_status)
    .bind(&merged_notes)
    .bind(finalizing)
    .bind(admin_id as i64)
    .fetch_one(pool)
    .await?;

    Ok(updated)
}

pub async fn mark_erasure_dsr_completed(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    summary_note: &str,
) -> PrivacyResult<DsrRow> {
    let clean_note = truncate_chars(&sanitize_control_chars(summary_note), NOTES_MAX_LEN);
    let updated: DsrRow = sqlx::query_as(
        r#"
        UPDATE data_subject_requests
        SET status = 'completed',
            admin_notes = CASE
                WHEN admin_notes = '' THEN $4
                ELSE admin_notes || E'\n' || $4
            END,
            completed_by = $3,
            completed_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = $1 AND id = $2
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .bind(admin_id as i64)
    .bind(&clean_note)
    .fetch_one(pool)
    .await?;
    Ok(updated)
}

pub async fn list_dsr_archive(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> PrivacyResult<(Vec<DsrArchiveRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);
    let (total,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM dsr_compliance_archive")
        .fetch_one(pool)
        .await?;
    let rows: Vec<DsrArchiveRow> = sqlx::query_as(
        r#"
        SELECT
            id, original_dsr_id, user_id_hash, request_type, final_status,
            identity_verified, requested_at, completed_at, archived_at
        FROM dsr_compliance_archive
        ORDER BY archived_at DESC, id DESC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    Ok((rows, total))
}

#[derive(Debug, Clone)]
pub struct PrivacySettingsUpdate {
    pub public_dsr_url: Option<String>,
    pub retention_days: i64,
    pub dsr_archive_days: i64,
}

impl PrivacySettingsUpdate {
    pub fn validate(&self) -> PrivacyResult<()> {
        if !(30..=3650).contains(&self.retention_days) {
            return Err(PrivacyError::Validation(
                "Retention period must be between 30 and 3650 days.".to_string(),
            ));
        }
        if !(365..=3650).contains(&self.dsr_archive_days) {
            return Err(PrivacyError::Validation(
                "DSR archive retention must be between 365 and 3650 days.".to_string(),
            ));
        }
        if let Some(url) = self
            .public_dsr_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let parsed = url::Url::parse(url).map_err(|_| {
                PrivacyError::Validation("Public DSR URL must be a valid URL.".to_string())
            })?;
            if !matches!(parsed.scheme(), "https" | "http") {
                return Err(PrivacyError::Validation(
                    "Public DSR URL must use https:// (or http:// for local dev).".to_string(),
                ));
            }
        }
        Ok(())
    }
}

pub async fn get_privacy_settings(
    pool: &PgPool,
    guild_id: u64,
) -> PrivacyResult<PrivacySettingsRow> {
    let row: Option<PrivacySettingsRow> = sqlx::query_as(
        r#"
        SELECT guild_id, public_dsr_url, retention_days, dsr_archive_days, updated_at
        FROM privacy_settings
        WHERE guild_id = $1
        "#,
    )
    .bind(guild_id as i64)
    .fetch_optional(pool)
    .await?;
    Ok(row.unwrap_or_else(|| PrivacySettingsRow::defaults_for(guild_id)))
}

pub async fn upsert_privacy_settings(
    pool: &PgPool,
    guild_id: u64,
    update: &PrivacySettingsUpdate,
) -> PrivacyResult<PrivacySettingsRow> {
    update.validate()?;
    let clean_url = update
        .public_dsr_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    sqlx::query(
        r#"
        INSERT INTO privacy_settings (guild_id, public_dsr_url, retention_days, dsr_archive_days, updated_at)
        VALUES ($1, $2, $3, $4, utc_now_iso())
        ON CONFLICT (guild_id) DO UPDATE SET
            public_dsr_url = EXCLUDED.public_dsr_url,
            retention_days = EXCLUDED.retention_days,
            dsr_archive_days = EXCLUDED.dsr_archive_days,
            updated_at = utc_now_iso()
        "#,
    )
    .bind(guild_id as i64)
    .bind(&clean_url)
    .bind(update.retention_days)
    .bind(update.dsr_archive_days)
    .execute(pool)
    .await?;

    get_privacy_settings(pool, guild_id).await
}

/// Resolve the effective public DSR form URL from guild settings, falling back to `PUBLIC_DSR_FORM_URL`.
pub async fn resolve_effective_dsr_url(
    pool: &PgPool,
    guild_id: u64,
    env_fallback: Option<&str>,
) -> Option<String> {
    if let Ok(settings) = get_privacy_settings(pool, guild_id).await
        && let Some(url) = settings
            .public_dsr_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return Some(url.to_string());
    }
    env_fallback
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
