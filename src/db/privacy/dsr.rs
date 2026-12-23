use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Postgres, Transaction};

use crate::db::admin_audit::{AuditCategory, AuditEntry, AuditSource, AuditTargetType};
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::erasure::{
    ErasureExecutionOptions, ErasureExecutionOutcome, ErasureSummary, PrivacyScope,
    execute_member_erasure_in_tx_with_options,
};
use super::{
    DSR_TYPE_METADATA, DsrArchiveRow, DsrRow, NOTES_MAX_LEN, PrivacyError, PrivacyResult,
    PrivacySettingsRow, USERNAME_MAX_LEN, sanitize_control_chars,
};

pub(super) async fn record_privacy_audit_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: u64,
    action: &str,
    target_user_id: Option<u64>,
    moderator_id: u64,
    reason: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"
        INSERT INTO moderation_logs (
            guild_id, action, target_user_id, channel_id, moderator_id, reason,
            track, severity_weight, duration_minutes
        )
        VALUES ($1, $2, $3, NULL, $4, $5, 'conduct', 0, NULL)
        "#,
    )
    .bind(guild_id as i64)
    .bind(action)
    .bind(target_user_id.map(|id| id as i64))
    .bind(moderator_id as i64)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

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

/// Submit a Data Subject Request. Idempotent on `(guild_id, discord_user_id, request_type)`
/// for active (`pending`/`in_progress`) requests so duplicate public submissions cannot probe
/// existing users and multi-guild requests remain strictly isolated.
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

    for _ in 0..2 {
        let inserted: Option<DsrRow> = sqlx::query_as(
            r#"
            INSERT INTO data_subject_requests (
                guild_id, discord_user_id, discord_username, request_type, requester_notes
            )
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (guild_id, discord_user_id, request_type) WHERE status IN ('pending', 'in_progress')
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

        let existing: Option<DsrRow> = sqlx::query_as(
            r#"
            SELECT
                id, guild_id, discord_user_id, discord_username, request_type, status,
                identity_verified, identity_verified_by, identity_verified_at,
                requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
            FROM data_subject_requests
            WHERE guild_id = $1
              AND discord_user_id = $2
              AND request_type = $3
              AND status IN ('pending', 'in_progress')
            ORDER BY id DESC
            LIMIT 1
            "#,
        )
        .bind(guild_id as i64)
        .bind(discord_user_id as i64)
        .bind(valid_type)
        .fetch_optional(pool)
        .await?;

        if let Some(row) = existing {
            return Ok((row, false));
        }
    }

    Err(PrivacyError::Conflict(
        "Request status changed concurrently; please resubmit.".to_string(),
    ))
}

/// Everyone who sends a request is promised an answer within this many days.
pub const DAYS_TO_ANSWER: i64 = 30;

/// The last moment to answer a request that was sent at this time.
pub fn answer_by(sent_at: DateTime<Utc>) -> DateTime<Utc> {
    sent_at + Duration::days(DAYS_TO_ANSWER)
}

/// Open requests come first, the ones that have to be answered soonest at the top.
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
            status IN ('pending', 'in_progress') DESC,
            CASE WHEN status IN ('pending', 'in_progress') THEN created_at END ASC,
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

async fn verify_dsr_identity_inner(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    audit_actor_name: Option<&str>,
) -> PrivacyResult<DsrRow> {
    let mut tx = pool.begin().await?;
    let existing: DsrRow = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .fetch_optional(&mut *tx)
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
        WHERE guild_id = $1 AND id = $2 AND status IN ('pending', 'in_progress')
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .bind(admin_id as i64)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        PrivacyError::Conflict(
            "Cannot modify a data request that is already finalized.".to_string(),
        )
    })?;

    if let Some(actor_name) = audit_actor_name {
        let target_uid = from_db_id(updated.discord_user_id).map(|n| n.get());
        record_privacy_audit_in_tx(
            &mut tx,
            guild_id,
            "privacy_dsr_verify_identity",
            target_uid,
            admin_id,
            &format!("Verified identity for DSR #{dsr_id}"),
        )
        .await?;
        let mut entry = AuditEntry::new(
            guild_id,
            AuditCategory::Privacy,
            "privacy.dsr_identity_verified",
            format!("Verified identity for DSR #{dsr_id}"),
        )
        .actor(Some(admin_id), actor_name)
        .target(AuditTargetType::Dsr, dsr_id, format!("DSR #{dsr_id}"))
        .details(serde_json::json!({
            "dsr_id": dsr_id,
            "request_type": updated.request_type,
            "status": updated.status,
        }))
        .source(AuditSource::Dashboard);
        if let Some(uid) = target_uid {
            entry = entry.target_user_ref(uid);
        }
        crate::db::admin_audit::record_in_tx(&mut tx, entry).await?;
    }

    tx.commit().await?;
    Ok(updated)
}

pub async fn verify_dsr_identity(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
) -> PrivacyResult<DsrRow> {
    verify_dsr_identity_inner(pool, guild_id, dsr_id, admin_id, None).await
}

/// Atomically verify DSR identity and write the GDPR `moderation_logs` + unified `admin_audit_logs`
/// rows in one transaction, snapshotting `actor_name` (`HYG-03`).
pub async fn verify_dsr_identity_with_audit_named(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    actor_name: &str,
) -> PrivacyResult<DsrRow> {
    verify_dsr_identity_inner(pool, guild_id, dsr_id, admin_id, Some(actor_name)).await
}

/// Atomically verify DSR identity and write the GDPR `moderation_logs` audit row in one transaction.
pub async fn verify_dsr_identity_with_audit(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
) -> PrivacyResult<DsrRow> {
    verify_dsr_identity_with_audit_named(pool, guild_id, dsr_id, admin_id, "").await
}

async fn update_dsr_inner(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    new_status: Option<&str>,
    admin_notes: Option<&str>,
    audit_actor_name: Option<&str>,
) -> PrivacyResult<DsrRow> {
    let mut tx = pool.begin().await?;
    let existing: DsrRow = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| PrivacyError::NotFound("Data request not found.".to_string()))?;

    let requested_status = match new_status.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(validate_dsr_status(s)?),
        None => None,
    };

    let merged_notes = match admin_notes {
        Some(raw) => truncate_chars(&sanitize_control_chars(raw), NOTES_MAX_LEN),
        None => existing.admin_notes.clone(),
    };

    let updated: DsrRow = if matches!(existing.status.as_str(), "completed" | "rejected") {
        // Finalized DSRs cannot be reopened or flipped between statuses,
        // but admin-note-only updates remain permitted (including on completed erasure DSRs).
        if let Some(req_st) = requested_status
            && req_st != existing.status
        {
            return Err(PrivacyError::Conflict(
                "Cannot change the status of a data request that is already finalized.".to_string(),
            ));
        }
        if merged_notes.trim().is_empty() {
            return Err(PrivacyError::Validation(
                "Admin notes cannot be empty on a finalized data request.".to_string(),
            ));
        }
        sqlx::query_as(
            r#"
            UPDATE data_subject_requests
            SET admin_notes = $3,
                updated_at = utc_now_iso()
            WHERE guild_id = $1 AND id = $2 AND status = $4
            RETURNING
                id, guild_id, discord_user_id, discord_username, request_type, status,
                identity_verified, identity_verified_by, identity_verified_at,
                requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
            "#,
        )
        .bind(guild_id as i64)
        .bind(dsr_id)
        .bind(&merged_notes)
        .bind(&existing.status)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            PrivacyError::Conflict("Data request state changed concurrently.".to_string())
        })?
    } else {
        let target_status = requested_status.unwrap_or(existing.status.as_str());

        if existing.request_type == "erasure" && target_status == "completed" {
            return Err(PrivacyError::Conflict(
                "Erasure requests must be completed using the Execute Erasure workflow, not a manual status change."
                    .to_string(),
            ));
        }

        if matches!(target_status, "completed" | "rejected") && merged_notes.trim().is_empty() {
            return Err(PrivacyError::Validation(
                "Admin notes are required when completing or rejecting a data request.".to_string(),
            ));
        }

        let finalizing = matches!(target_status, "completed" | "rejected");
        sqlx::query_as(
            r#"
            UPDATE data_subject_requests
            SET status = $3,
                admin_notes = $4,
                completed_by = CASE WHEN $5 THEN $6 ELSE completed_by END,
                completed_at = CASE WHEN $5 THEN COALESCE(completed_at, utc_now_iso()) ELSE completed_at END,
                updated_at = utc_now_iso()
            WHERE guild_id = $1 AND id = $2 AND status IN ('pending', 'in_progress')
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
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            PrivacyError::Conflict(
                "Cannot modify a data request that is already finalized.".to_string(),
            )
        })?
    };

    if let Some(actor_name) = audit_actor_name {
        let target_uid = from_db_id(updated.discord_user_id).map(|n| n.get());
        record_privacy_audit_in_tx(
            &mut tx,
            guild_id,
            "privacy_dsr_updated",
            target_uid,
            admin_id,
            &format!("Updated DSR #{dsr_id} (status={})", updated.status),
        )
        .await?;
        let mut entry = AuditEntry::new(
            guild_id,
            AuditCategory::Privacy,
            "privacy.dsr_updated",
            format!("Updated DSR #{dsr_id} (status: {})", updated.status),
        )
        .actor(Some(admin_id), actor_name)
        .target(AuditTargetType::Dsr, dsr_id, format!("DSR #{dsr_id}"))
        .details(serde_json::json!({
            "dsr_id": dsr_id,
            "request_type": updated.request_type,
            "previous_status": existing.status,
            "status": updated.status,
            "has_notes": !updated.admin_notes.is_empty(),
        }))
        .source(AuditSource::Dashboard);
        if let Some(uid) = target_uid {
            entry = entry.target_user_ref(uid);
        }
        crate::db::admin_audit::record_in_tx(&mut tx, entry).await?;
    }

    tx.commit().await?;
    Ok(updated)
}

/// Update admin notes and/or status for non-erasure DSR workflows (or reject any DSR).
/// Erasure DSRs cannot be marked `completed` via PATCH — they must execute via `execute_member_erasure`.
/// Admin-note-only updates on already-finalized DSRs remain allowed without reopening them.
pub async fn update_dsr(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    new_status: Option<&str>,
    admin_notes: Option<&str>,
) -> PrivacyResult<DsrRow> {
    update_dsr_inner(
        pool,
        guild_id,
        dsr_id,
        admin_id,
        new_status,
        admin_notes,
        None,
    )
    .await
}

/// Atomically update a DSR and record the `moderation_logs` + unified `admin_audit_logs` rows
/// in one transaction, snapshotting `actor_name` (`HYG-03`).
pub async fn update_dsr_with_audit_named(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    actor_name: &str,
    new_status: Option<&str>,
    admin_notes: Option<&str>,
) -> PrivacyResult<DsrRow> {
    update_dsr_inner(
        pool,
        guild_id,
        dsr_id,
        admin_id,
        new_status,
        admin_notes,
        Some(actor_name),
    )
    .await
}

/// Atomically update a DSR and record the `moderation_logs` audit row in one transaction.
pub async fn update_dsr_with_audit(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    new_status: Option<&str>,
    admin_notes: Option<&str>,
) -> PrivacyResult<DsrRow> {
    update_dsr_with_audit_named(
        pool,
        guild_id,
        dsr_id,
        admin_id,
        "",
        new_status,
        admin_notes,
    )
    .await
}

pub async fn mark_erasure_dsr_completed(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    summary_note: &str,
) -> PrivacyResult<DsrRow> {
    let clean_note = truncate_chars(&sanitize_control_chars(summary_note), NOTES_MAX_LEN);
    let updated: Option<DsrRow> = sqlx::query_as(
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
        WHERE guild_id = $1
          AND id = $2
          AND request_type = 'erasure'
          AND identity_verified = TRUE
          AND status IN ('pending', 'in_progress')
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
    .fetch_optional(pool)
    .await?;

    updated.ok_or_else(|| {
        PrivacyError::Conflict(
            "Erasure DSR must be active, verified, and of type `erasure` to complete.".to_string(),
        )
    })
}

/// Atomically validate, execute right-to-erasure, mark a DSR `completed`, and write the
/// `moderation_logs` + unified `admin_audit_logs` GDPR audit entries inside ONE PostgreSQL
/// transaction (snapshotting `actor_name` per `HYG-03`), returning the updated DSR row and full
/// [`ErasureExecutionOutcome`] (including closed Ask-a-Mod threads & donor guilds).
pub async fn execute_dsr_erasure_with_audit_outcome_named(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
    actor_name: &str,
) -> PrivacyResult<(DsrRow, ErasureExecutionOutcome)> {
    let mut tx = pool.begin().await?;

    let row: DsrRow = sqlx::query_as(
        r#"
        SELECT
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        FROM data_subject_requests
        WHERE guild_id = $1 AND id = $2
        FOR UPDATE
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| PrivacyError::NotFound("Data request not found.".to_string()))?;

    if row.request_type != "erasure" {
        return Err(PrivacyError::Conflict(
            "Only erasure requests can be executed through the erasure workflow.".to_string(),
        ));
    }
    if matches!(row.status.as_str(), "completed" | "rejected") {
        return Err(PrivacyError::Conflict(
            "This erasure request has already been finalized.".to_string(),
        ));
    }
    if !row.identity_verified {
        return Err(PrivacyError::Conflict(
            "Verify the requester's identity before previewing or executing erasure.".to_string(),
        ));
    }

    let uid = from_db_id(row.discord_user_id)
        .ok_or_else(|| PrivacyError::Validation("Invalid subject Discord user ID.".to_string()))?
        .get();

    // Enforce strict guild-scoped erasure for Guild Admin DSRs so one server cannot erase
    // a member's data from another server (resolved on `&mut tx` to avoid nested pool checkout).
    let scope = PrivacyScope::for_guild_in_tx(&mut tx, guild_id).await?;
    let outcome = execute_member_erasure_in_tx_with_options(
        &mut tx,
        uid,
        &scope,
        ErasureExecutionOptions::default(),
    )
    .await?;
    let summary = &outcome.summary;

    let summary_note = truncate_chars(
        &sanitize_control_chars(&format!(
            "Executed {} erasure (deleted={}, anonymized={}, exempt={}, retained_shared={}).",
            summary.scope,
            summary.total_deleted,
            summary.total_anonymized,
            summary.total_exempt,
            summary.total_retained_shared
        )),
        NOTES_MAX_LEN,
    );

    let updated: DsrRow = sqlx::query_as(
        r#"
        UPDATE data_subject_requests
        SET status = 'completed',
            discord_username = NULL,
            requester_notes = CASE WHEN requester_notes <> '' THEN '[redacted]' ELSE '' END,
            admin_notes = CASE
                WHEN admin_notes = '' THEN $4
                ELSE admin_notes || E'\n' || $4
            END,
            completed_by = $3,
            completed_at = utc_now_iso(),
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND id = $2
          AND request_type = 'erasure'
          AND identity_verified = TRUE
          AND status IN ('pending', 'in_progress')
        RETURNING
            id, guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, identity_verified_at,
            requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
        "#,
    )
    .bind(guild_id as i64)
    .bind(dsr_id)
    .bind(admin_id as i64)
    .bind(&summary_note)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        PrivacyError::Conflict("This erasure request has already been finalized.".to_string())
    })?;

    record_privacy_audit_in_tx(
        &mut tx,
        guild_id,
        "privacy_dsr_erasure_executed",
        Some(uid),
        admin_id,
        &format!("DSR #{dsr_id}: {summary_note}"),
    )
    .await?;
    crate::db::admin_audit::record_in_tx(
        &mut tx,
        AuditEntry::new(
            guild_id,
            AuditCategory::Privacy,
            "privacy.dsr_erasure_executed",
            format!("Executed {} erasure for DSR #{dsr_id}", summary.scope),
        )
        .actor(Some(admin_id), actor_name)
        .target(AuditTargetType::Dsr, dsr_id, format!("DSR #{dsr_id}"))
        .target_user_ref(uid)
        .details(serde_json::json!({
            "dsr_id": dsr_id,
            "scope": summary.scope,
            "deleted": summary.total_deleted,
            "anonymized": summary.total_anonymized,
            "exempt": summary.total_exempt,
            "retained_shared": summary.total_retained_shared,
        }))
        .source(AuditSource::Dashboard),
    )
    .await?;

    tx.commit().await?;
    Ok((updated, outcome))
}

/// Atomically validate, execute right-to-erasure, mark a DSR `completed`, and write the
/// `moderation_logs` GDPR audit entry inside ONE PostgreSQL transaction, returning the updated
/// DSR row and full [`ErasureExecutionOutcome`].
pub async fn execute_dsr_erasure_with_audit_outcome(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
) -> PrivacyResult<(DsrRow, ErasureExecutionOutcome)> {
    execute_dsr_erasure_with_audit_outcome_named(pool, guild_id, dsr_id, admin_id, "").await
}

/// Atomically validate, execute right-to-erasure, mark a DSR `completed`, and write the
/// `moderation_logs` GDPR audit entry inside ONE PostgreSQL transaction.
pub async fn execute_dsr_erasure_with_audit(
    pool: &PgPool,
    guild_id: u64,
    dsr_id: i64,
    admin_id: u64,
) -> PrivacyResult<(DsrRow, ErasureSummary, Vec<u64>)> {
    let (updated, outcome) =
        execute_dsr_erasure_with_audit_outcome(pool, guild_id, dsr_id, admin_id).await?;
    Ok((updated, outcome.summary, outcome.verified_donor_guilds))
}

pub async fn list_dsr_archive(
    pool: &PgPool,
    limit: i64,
    offset: i64,
) -> PrivacyResult<(Vec<DsrArchiveRow>, i64)> {
    list_dsr_archive_scoped(pool, None, limit, offset).await
}

pub async fn list_dsr_archive_for_guild(
    pool: &PgPool,
    guild_id: u64,
    limit: i64,
    offset: i64,
) -> PrivacyResult<(Vec<DsrArchiveRow>, i64)> {
    list_dsr_archive_scoped(pool, Some(guild_id), limit, offset).await
}

async fn list_dsr_archive_scoped(
    pool: &PgPool,
    guild_id: Option<u64>,
    limit: i64,
    offset: i64,
) -> PrivacyResult<(Vec<DsrArchiveRow>, i64)> {
    let limit = limit.clamp(1, 100);
    let offset = offset.max(0);
    let (total, rows): (i64, Vec<DsrArchiveRow>) = match guild_id {
        Some(gid) => {
            let (total,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM dsr_compliance_archive WHERE guild_id = $1")
                    .bind(gid as i64)
                    .fetch_one(pool)
                    .await?;
            let rows: Vec<DsrArchiveRow> = sqlx::query_as(
                r#"
                SELECT
                    id, original_dsr_id, user_id_hash, request_type, final_status,
                    identity_verified, requested_at, completed_at, archived_at
                FROM dsr_compliance_archive
                WHERE guild_id = $1
                ORDER BY archived_at DESC, id DESC
                LIMIT $2 OFFSET $3
                "#,
            )
            .bind(gid as i64)
            .bind(limit)
            .bind(offset)
            .fetch_all(pool)
            .await?;
            (total, rows)
        }
        None => {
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
            (total, rows)
        }
    };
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
