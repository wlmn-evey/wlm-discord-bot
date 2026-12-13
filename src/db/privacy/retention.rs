use chrono::{Duration, Utc};
use serde::Serialize;
use sqlx::PgPool;
use tracing::warn;

use super::{DsrArchiveRow, DsrRow, PrivacyResult, dsr, hash_user_id_for_archive};

#[derive(Debug, Clone, Default, Serialize)]
pub struct RetentionRunReport {
    pub dsrs_archived: i64,
    pub dsrs_skipped_integrity: i64,
    pub dsr_archive_skipped_missing_secret: bool,
    pub abandoned_dsrs_scrubbed: i64,
    pub lifted_restrictions_anonymized: i64,
    pub revoked_consents_scrubbed: i64,
    pub stale_sessions_pruned: i64,
    pub rehearsal_events_pruned: i64,
    pub sam_history_pruned: i64,
    pub goose_arsenal_pruned: i64,
    pub goose_activity_pruned: i64,
    pub goose_records_anonymized: i64,
    pub donation_challenges_pruned: i64,
    pub donation_logs_pruned: i64,
    pub revoked_donor_links_pruned: i64,
    pub scheduled_messages_pruned: i64,
    pub birthday_logs_pruned: i64,
    pub xp_ledger_pruned: i64,
    pub checkin_dms_pruned: i64,
    pub welcome_queue_pruned: i64,
    pub flag_abuse_events_pruned: i64,
    pub admin_audit_logs_pruned: i64,
    pub self_erasure_logs_pseudonymized: i64,
}

/// Daily GDPR data-retention sweep:
/// 1. Archives finalized DSRs past `dsr_archive_days` into `dsr_compliance_archive` with RFC 2104
///    HMAC-SHA256 user-ID hashes (requiring a >=32-char dedicated secret), verifying byte-for-byte
///    archive integrity BEFORE deleting live rows (fail-closed). If `PRIVACY_ARCHIVE_HASH_SECRET`
///    is missing or shorter than 32 chars, Step 1 is skipped with
///    `report.dsr_archive_skipped_missing_secret = true`, while Steps 2–12 still execute daily.
///    Also closes & scrubs abandoned unclosed DSRs older than 90 days.
/// 2. Anonymizes `lifted_by` on lifted `processing_restrictions` older than 365 days.
/// 3. Prunes expired/revoked `sessions`.
/// 4. Scrubs old revoked consent rows older than 730 days (`user_id = 0` to preserve Art. 7 evidence).
/// 5. Prunes aged guild-scoped SAM runs (cascading history), Goose arsenal/activity/credits, and
///    donation challenges/webhooks/reconciliation runs/claim audit events.
pub async fn run_retention_cleanup<'a>(
    pool: &PgPool,
    guild_id: u64,
    archive_hash_secret: impl Into<Option<&'a str>>,
) -> PrivacyResult<RetentionRunReport> {
    let settings = dsr::get_privacy_settings(pool, guild_id).await?;
    let mut report = RetentionRunReport::default();
    crate::db::ask_mod::prune_reply_requests(pool, guild_id).await?;

    // 1a. Scrub and close abandoned unclosed DSRs (>90 days without activity) so plaintext
    //     requester PII (`discord_username`, `requester_notes`) cannot linger indefinitely.
    let abandoned_dsr_cutoff = (Utc::now() - Duration::days(90))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.abandoned_dsrs_scrubbed = sqlx::query(
        r#"
        UPDATE data_subject_requests
        SET status = 'rejected',
            discord_username = NULL,
            requester_notes = CASE WHEN requester_notes = '' THEN '' ELSE '[redacted]' END,
            admin_notes = CASE
                WHEN admin_notes = '' THEN 'Auto-closed after 90 days of inactivity (GDPR storage limitation).'
                ELSE admin_notes || E'\nAuto-closed after 90 days of inactivity (GDPR storage limitation).'
            END,
            completed_at = COALESCE(completed_at, utc_now_iso()),
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND status IN ('pending', 'in_progress')
          AND updated_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&abandoned_dsr_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    // 1b. Archive finalized DSRs past `dsr_archive_days` when a valid >=32-char secret is set.
    let valid_secret = archive_hash_secret
        .into()
        .map(str::trim)
        .filter(|s| hash_user_id_for_archive(0, s).is_ok());

    if let Some(secret) = valid_secret {
        let dsr_cutoff = (Utc::now() - Duration::days(settings.dsr_archive_days))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();

        let old_dsrs: Vec<DsrRow> = sqlx::query_as(
            r#"
            SELECT
                id, guild_id, discord_user_id, discord_username, request_type, status,
                identity_verified, identity_verified_by, identity_verified_at,
                requester_notes, admin_notes, completed_by, completed_at, created_at, updated_at
            FROM data_subject_requests
            WHERE guild_id = $1
              AND status IN ('completed', 'rejected')
              AND COALESCE(completed_at, updated_at) < $2
            ORDER BY id ASC
            LIMIT 500
            "#,
        )
        .bind(guild_id as i64)
        .bind(&dsr_cutoff)
        .fetch_all(pool)
        .await?;

        for row in old_dsrs {
            let user_hash = hash_user_id_for_archive(row.discord_user_id, secret)?;
            let mut tx = pool.begin().await?;

            let inserted: Option<(i64,)> = sqlx::query_as(
                r#"
                INSERT INTO dsr_compliance_archive (
                    guild_id, original_dsr_id, user_id_hash, request_type, final_status,
                    identity_verified, requested_at, completed_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                ON CONFLICT (original_dsr_id) DO NOTHING
                RETURNING id
                "#,
            )
            .bind(row.guild_id)
            .bind(row.id)
            .bind(&user_hash)
            .bind(&row.request_type)
            .bind(&row.status)
            .bind(row.identity_verified)
            .bind(&row.created_at)
            .bind(&row.completed_at)
            .fetch_optional(&mut *tx)
            .await?;

            let verified_archive = if inserted.is_some() {
                true
            } else {
                // Archive row already exists — verify every integrity field before deleting live row (fail-closed!)
                let existing: Option<DsrArchiveRow> = sqlx::query_as(
                    r#"
                    SELECT
                        id, original_dsr_id, user_id_hash, request_type, final_status,
                        identity_verified, requested_at, completed_at, archived_at
                    FROM dsr_compliance_archive
                    WHERE original_dsr_id = $1
                    "#,
                )
                .bind(row.id)
                .fetch_optional(&mut *tx)
                .await?;

                match existing {
                    Some(arch) => {
                        arch.user_id_hash == user_hash
                            && arch.request_type == row.request_type
                            && arch.final_status == row.status
                            && arch.identity_verified == row.identity_verified
                            && arch.requested_at == row.created_at
                            && arch.completed_at == row.completed_at
                    }
                    None => false,
                }
            };

            if !verified_archive {
                warn!(
                    dsr_id = row.id,
                    "DSR compliance archive integrity mismatch; retaining live row for manual inspection"
                );
                tx.rollback().await?;
                report.dsrs_skipped_integrity += 1;
                continue;
            }

            sqlx::query("DELETE FROM data_subject_requests WHERE id = $1")
                .bind(row.id)
                .execute(&mut *tx)
                .await?;

            tx.commit().await?;
            report.dsrs_archived += 1;
        }
    } else {
        report.dsr_archive_skipped_missing_secret = true;
        warn!(
            guild_id,
            "Skipping DSR compliance archiving (Step 1): PRIVACY_ARCHIVE_HASH_SECRET (min 32 chars) is not configured; continuing with retention Steps 2–12"
        );
    }

    // 2. Anonymize lifted_by on lifted restrictions older than 365 days, and scrub `user_id` +
    //    free-text `reason` on lifted restrictions older than 730 days (`PRIV-14`), matching
    //    `privacy_consents` retention while never touching active (`lifted_at IS NULL`) rows.
    let privacy_scope = crate::db::networks::resolve_privacy_scope_key(pool, guild_id).await?;
    let restriction_cutoff = (Utc::now() - Duration::days(365))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let scrubbed_365d = sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET lifted_by = NULL
        WHERE scope_key = $2 AND lifted_at IS NOT NULL AND lifted_at < $1 AND lifted_by IS NOT NULL
        "#,
    )
    .bind(&restriction_cutoff)
    .bind(&privacy_scope)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    let consent_cutoff = (Utc::now() - Duration::days(730))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let scrubbed_730d = sqlx::query(
        r#"
        UPDATE processing_restrictions
        SET user_id = 0,
            reason = NULL,
            lifted_by = NULL
        WHERE scope_key = $2
          AND lifted_at IS NOT NULL
          AND lifted_at < $1
          AND (user_id <> 0 OR reason IS NOT NULL OR lifted_by IS NOT NULL)
        "#,
    )
    .bind(&consent_cutoff)
    .bind(&privacy_scope)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    report.lifted_restrictions_anonymized = scrubbed_365d + scrubbed_730d;

    // 3. Anonymize revoked consent rows older than 730 days (retains Art. 7 grant/revoke timeline)
    report.revoked_consents_scrubbed = sqlx::query(
        r#"
        UPDATE privacy_consents
        SET user_id = 0
        WHERE scope_key = $2 AND revoked_at IS NOT NULL AND revoked_at < $1 AND user_id <> 0
        "#,
    )
    .bind(&consent_cutoff)
    .bind(&privacy_scope)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    // 4. Prune guild-scoped stale sessions (avoids returning cross-guild counts to a guild admin)
    report.stale_sessions_pruned = match crate::db::sessions::prune_stale_sessions_for_guild(
        pool, guild_id,
    )
    .await
    {
        Ok(n) => n as i64,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to prune stale sessions during retention sweep");
            0
        }
    };

    // Rehearsal can end before the next event. Always prune this guild on the daily sweep.
    report.rehearsal_events_pruned =
        crate::db::rehearsal::prune_shadow_events_for_guild(pool, guild_id).await? as i64;

    // 5. Prune guild-scoped SAM appraisal runs older than max(180, retention_days)
    //    (cascades cleanly to sam_report_history without affecting other guilds or leaving orphan headers)
    let sam_days = settings.retention_days.max(180);
    let sam_cutoff = (Utc::now() - Duration::days(sam_days))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut sam_tx = pool.begin().await?;
    let (cascaded_history,): (i64,) = sqlx::query_as(
        r#"
        SELECT COUNT(*)
        FROM sam_report_history
        WHERE run_id IN (
            SELECT id FROM sam_appraisal_runs WHERE guild_id = $1 AND created_at < $2
        )
        "#,
    )
    .bind(guild_id as i64)
    .bind(&sam_cutoff)
    .fetch_one(&mut *sam_tx)
    .await?;
    let deleted_runs =
        sqlx::query("DELETE FROM sam_appraisal_runs WHERE guild_id = $1 AND created_at < $2")
            .bind(guild_id as i64)
            .bind(&sam_cutoff)
            .execute(&mut *sam_tx)
            .await?
            .rows_affected() as i64;
    sam_tx.commit().await?;
    report.sam_history_pruned = cascaded_history.max(deleted_runs);

    // 6. Prune expired guild-scoped Goose arsenal rows, stale goose_activity, and anonymize aged Goose event IDs
    report.goose_arsenal_pruned = match crate::db::goose::cleanup_expired_arsenal_for_guild(
        pool,
        guild_id,
        Utc::now(),
    )
    .await
    {
        Ok(n) => n as i64,
        Err(err) => {
            warn!(guild_id, error = %err, "Failed to prune expired Goose arsenal during retention sweep");
            0
        }
    };

    let goose_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(30)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.goose_activity_pruned = sqlx::query(
        r#"
        DELETE FROM goose_activity
        WHERE guild_id = $1
          AND last_active_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&goose_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    let anon_rampages = sqlx::query(
        r#"
        UPDATE goose_rampages
        SET harvester_id = 0,
            nemesis_id = NULL,
            champion_id = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND ended_at IS NOT NULL
          AND ended_at < $2
          AND (harvester_id <> 0 OR nemesis_id IS NOT NULL OR champion_id IS NOT NULL)
        "#,
    )
    .bind(guild_id as i64)
    .bind(&goose_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    let anon_actions = sqlx::query(
        r#"
        UPDATE goose_actions
        SET actor_id = NULL,
            target_id = NULL
        WHERE guild_id = $1
          AND created_at < $2
          AND (actor_id IS NOT NULL OR target_id IS NOT NULL)
        "#,
    )
    .bind(guild_id as i64)
    .bind(&goose_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    report.goose_records_anonymized = anon_rampages + anon_actions;

    // 7. Prune expired/completed donation claim challenges older than 90 days and aged webhook/reconciliation/audit logs
    let challenge_cutoff = (Utc::now() - Duration::days(90))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.donation_challenges_pruned = sqlx::query(
        r#"
        DELETE FROM donation_claim_challenges
        WHERE guild_id = $1
          AND created_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&challenge_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    let donation_log_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(90)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let pruned_webhooks = sqlx::query(
        r#"
        DELETE FROM donation_webhook_events
        WHERE guild_id = $1
          AND received_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&donation_log_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    let pruned_runs = sqlx::query(
        r#"
        DELETE FROM donation_reconciliation_runs
        WHERE guild_id = $1
          AND started_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&donation_log_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    let pruned_claim_audits = sqlx::query(
        r#"
        DELETE FROM donation_claim_audit_events
        WHERE guild_id = $1
          AND created_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&donation_log_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    report.donation_logs_pruned = pruned_webhooks + pruned_runs + pruned_claim_audits;

    // 7b. Prune synced revoked or expired donor links older than max(retention_days, 180) days (`PRIV-14`).
    //     Never prune revoked links whose Discord Supporter role cleanup has not yet been confirmed
    //     (`role_synced_at IS NULL`) so hourly reconciliation can still remove stranded roles.
    let revoked_link_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(180)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.revoked_donor_links_pruned = sqlx::query(
        r#"
        DELETE FROM donor_member_links
        WHERE guild_id = $1
          AND status IN ('revoked', 'expired')
          AND COALESCE(revoked_at, updated_at) < $2
          AND (status = 'expired' OR role_synced_at IS NOT NULL)
        "#,
    )
    .bind(guild_id as i64)
    .bind(&revoked_link_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    // 8. Prune old posted & permanently-failed scheduled announcements and aged birthday logs
    let sched_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(30)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.scheduled_messages_pruned = sqlx::query(
        r#"
        DELETE FROM scheduled_messages
        WHERE guild_id = $1
          AND (
              (posted_at IS NOT NULL AND posted_at < $2)
              OR (failed_at IS NOT NULL AND failed_at < $2)
          )
        "#,
    )
    .bind(guild_id as i64)
    .bind(&sched_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    let bday_log_cutoff = (Utc::now() - Duration::days(400))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.birthday_logs_pruned = sqlx::query(
        r#"
        DELETE FROM birthday_announcement_log
        WHERE guild_id = $1
          AND announced_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&bday_log_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    // 9. Prune guild-scoped xp_ledger rows older than max(retention_days, 90) days
    //    (preserves cumulative users.xp totals while enforcing storage limitation) and expired reset tokens.
    let xp_ledger_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(90)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut xp_tx = pool.begin().await?;
    sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'on'")
        .execute(&mut *xp_tx)
        .await?;
    report.xp_ledger_pruned = sqlx::query(
        r#"
        DELETE FROM xp_ledger
        WHERE guild_id = $1
          AND created_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&xp_ledger_cutoff)
    .execute(&mut *xp_tx)
    .await?
    .rows_affected() as i64;
    xp_tx.commit().await?;

    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let _ = sqlx::query(
        "DELETE FROM xp_guild_reset_tokens WHERE guild_id = $1 AND (used_at IS NOT NULL OR expires_at < $2)",
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .execute(pool)
    .await;

    let _ = sqlx::query(
        "DELETE FROM step_up_confirmation_tokens WHERE guild_id = $1 AND (used_at IS NOT NULL OR expires_at < $2)",
    )
    .bind(guild_id as i64)
    .bind(&now_iso)
    .execute(pool)
    .await;

    // 10. Prune terminal onboarding check-in DMs and graduated/departed welcome queue entries
    let onboarding_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(30)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.checkin_dms_pruned = sqlx::query(
        r#"
        DELETE FROM onboarding_checkin_dms
        WHERE guild_id = $1
          AND status <> 'pending'
          AND COALESCE(responded_at, sent_at, scheduled_for) < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&onboarding_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    report.welcome_queue_pruned = sqlx::query(
        r#"
        DELETE FROM welcome_queue_items
        WHERE guild_id = $1
          AND status IN ('graduated', 'departed')
          AND updated_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&onboarding_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    // 11. Prune aged safety flag abuse telemetry events older than max(retention_days, 90) days
    //     and scrub lifted_by on lifted safety_flag_restrictions older than 365 days.
    let flag_abuse_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(90)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    report.flag_abuse_events_pruned = sqlx::query(
        r#"
        DELETE FROM safety_flag_abuse_events
        WHERE guild_id = $1
          AND created_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&flag_abuse_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    let scrubbed_flag_restrictions = sqlx::query(
        r#"
        UPDATE safety_flag_restrictions
        SET lifted_by = NULL,
            updated_at = utc_now_iso()
        WHERE guild_id = $1
          AND lifted_at IS NOT NULL
          AND lifted_at < $2
          AND lifted_by IS NOT NULL
        "#,
    )
    .bind(guild_id as i64)
    .bind(&restriction_cutoff)
    .execute(pool)
    .await?
    .rows_affected() as i64;
    report.lifted_restrictions_anonymized += scrubbed_flag_restrictions;

    // 12. Prune guild-scoped admin_audit_logs older than max(retention_days, 365) days
    //     (enforces a 1-year minimum compliance accountability floor).
    let admin_audit_cutoff = (Utc::now() - Duration::days(settings.retention_days.max(365)))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut audit_tx = pool.begin().await?;
    sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
        .execute(&mut *audit_tx)
        .await?;
    report.admin_audit_logs_pruned = sqlx::query(
        r#"
        DELETE FROM admin_audit_logs
        WHERE guild_id = $1
          AND created_at < $2
        "#,
    )
    .bind(guild_id as i64)
    .bind(&admin_audit_cutoff)
    .execute(&mut *audit_tx)
    .await?
    .rows_affected() as i64;
    audit_tx.commit().await?;

    // 13. Pseudonymize any legacy post-erasure `privacy_self_erasure` rows in `moderation_logs`
    //     that still contain plaintext Discord user IDs (`PRIV-14`).
    report.self_erasure_logs_pseudonymized = sqlx::query(
        r#"
        UPDATE moderation_logs
        SET target_user_id = NULL,
            moderator_id = 0
        WHERE guild_id = $1
          AND action = 'privacy_self_erasure'
          AND (target_user_id IS NOT NULL OR moderator_id <> 0)
        "#,
    )
    .bind(guild_id as i64)
    .execute(pool)
    .await?
    .rows_affected() as i64;

    Ok(report)
}

/// Prune platform-global (`guild_id = 0`) `admin_audit_logs` rows older than 365 days.
/// Invoked solely by the background daily retention task (never by a single-guild admin click).
pub async fn prune_global_admin_audit_logs(pool: &PgPool) -> PrivacyResult<i64> {
    let cutoff = (Utc::now() - Duration::days(365))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
        .execute(&mut *tx)
        .await?;
    let pruned = sqlx::query(
        r#"
        DELETE FROM admin_audit_logs
        WHERE guild_id = 0
          AND created_at < $1
        "#,
    )
    .bind(&cutoff)
    .execute(&mut *tx)
    .await?
    .rows_affected() as i64;
    tx.commit().await?;
    Ok(pruned)
}

/// Sweep historical records regardless of current network membership. This runs
/// globally, never from the guild-scoped manual retention endpoint. Bounded
/// updates leave active grants alone and avoid long locks on topology changes.
pub async fn scrub_historical_preferences(pool: &PgPool) -> sqlx::Result<u64> {
    let actor_cutoff = (Utc::now() - Duration::days(365))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let subject_cutoff = (Utc::now() - Duration::days(730))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let mut total = 0;
    loop {
        let restrictions = sqlx::query(
            "UPDATE processing_restrictions
                SET lifted_by = NULL,
                    user_id = CASE WHEN lifted_at < $2 THEN 0 ELSE user_id END,
                    reason = CASE WHEN lifted_at < $2 THEN NULL ELSE reason END
              WHERE id IN (
                SELECT id FROM processing_restrictions WHERE lifted_at IS NOT NULL
                  AND ((lifted_at < $1 AND lifted_by IS NOT NULL) OR
                       (lifted_at < $2 AND (user_id <> 0 OR reason IS NOT NULL)))
                ORDER BY id LIMIT 500 FOR UPDATE SKIP LOCKED
              )",
        )
        .bind(&actor_cutoff)
        .bind(&subject_cutoff)
        .execute(pool)
        .await?
        .rows_affected();
        let consents = sqlx::query(
            "UPDATE privacy_consents SET user_id = 0
             WHERE id IN (
                SELECT id FROM privacy_consents WHERE revoked_at IS NOT NULL
                  AND revoked_at < $1 AND user_id <> 0
                ORDER BY id LIMIT 500 FOR UPDATE SKIP LOCKED
             )",
        )
        .bind(&subject_cutoff)
        .execute(pool)
        .await?
        .rows_affected();
        total += restrictions + consents;
        if restrictions < 500 && consents < 500 {
            return Ok(total);
        }
    }
}
