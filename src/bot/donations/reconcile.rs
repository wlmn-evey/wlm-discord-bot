use std::collections::HashSet;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, Color, CreateAllowedMentions};
use tracing::{error, info, warn};

use super::givebutter::fetch_givebutter_transactions_with_meta;
use super::roles::{
    revoke_supporter_role_across_participating_guilds_checked, send_refund_revocation_dm,
};
use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::db::donations::DonationReconciliationRunRow;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

const RECONCILE_INTERVAL_SECS: u64 = 3600;
const RECONCILE_STARTUP_DELAY_SECS: u64 = 45;
pub const RECONCILE_MAX_PAGES: usize = 250;
/// Maximum Givebutter pages fetched by a member-triggered claim freshness sync (newest 300 txns).
/// Older transactions and full refund sweeps are handled by the hourly scheduler and webhooks.
pub const CLAIM_REFRESH_MAX_PAGES: usize = 3;
/// Minimum guild-wide interval between member-triggered Givebutter freshness syncs (10 minutes).
pub const CLAIM_REFRESH_COOLDOWN_SECS: u64 = 600;
pub const TRUNCATION_ALERT_COOLDOWN_HOURS: i64 = 24;

fn is_member_claim_trigger(trigger: &str) -> bool {
    matches!(trigger, "claim_refresh" | "claim_sync")
}

/// Format a structured warning when Givebutter transaction pagination stops early (either because
/// it hit the configured page ceiling or aborted on a repeated duplicate page while more pages
/// remained), including total pages / total transactions whenever reported by Givebutter's `meta`.
pub fn format_truncation_warning(
    pages_fetched: usize,
    max_pages: usize,
    provider_count: i64,
    last_page: Option<usize>,
    total_transactions: Option<u64>,
    stopped_on_duplicate_page: bool,
) -> String {
    let scope = match (last_page, total_transactions) {
        (Some(lp), Some(total)) => {
            format!(
                "{pages_fetched} of {lp} pages, {provider_count} of {total} transactions fetched"
            )
        }
        (Some(lp), None) => {
            format!("{pages_fetched} of {lp} pages, {provider_count} transactions fetched")
        }
        (None, Some(total)) => {
            format!("{provider_count} of {total} transactions fetched")
        }
        (None, None) => {
            format!("{provider_count} transactions fetched")
        }
    };
    if stopped_on_duplicate_page {
        format!(
            "Pagination stopped early on page {pages_fetched} after receiving a repeated page with zero unseen transactions ({scope}); older Givebutter transactions or refunds may not have been scanned."
        )
    } else {
        format!(
            "Pagination reached the {max_pages}-page ceiling ({scope}); older Givebutter transactions or refunds may not have been scanned."
        )
    }
}

/// Decide whether a completed reconciliation run should post a Discord alert card to `#mod-log`.
///
/// - Member-triggered freshness syncs (`"claim_refresh"` / `"claim_sync"`) NEVER post
///   unprivileged failure or truncation alerts to `#mod-log` (preventing member-driven spam or
///   bypassing the 24h truncation alert cooldown); they only notify if a real refund or Supporter
///   role revocation occurred.
/// - For full admin/scheduled reconciliations:
///   - Always alerts when `status == "failed"`, `roles_revoked > 0`, or
///     `(status == "drift_detected" && refunds_processed > 0)`.
///   - When `truncated` is the only alertable condition (`roles_revoked == 0 && refunds_processed == 0`),
///     ONLY explicit admin `"manual"` triggers bypass the 24h cooldown; `"scheduler"` and any
///     other non-manual trigger suppress duplicate alerts when `recent_truncation_alert` is true.
pub fn should_notify_reconciliation_alert(
    trigger: &str,
    status: &str,
    truncated: bool,
    refunds_processed: i64,
    roles_revoked: i64,
    recent_truncation_alert: bool,
) -> bool {
    let member_claim = is_member_claim_trigger(trigger);
    if roles_revoked > 0 || (status == "drift_detected" && refunds_processed > 0) {
        return true;
    }
    if status == "failed" {
        return !member_claim;
    }
    if truncated {
        if member_claim {
            return false;
        }
        return trigger == "manual" || !recent_truncation_alert;
    }
    false
}

/// Bounded, single-flight Givebutter freshness sync for self-service member claim requests.
///
/// - Enforces a guild-wide shared cooldown (`CLAIM_REFRESH_COOLDOWN_SECS` = 600s) so unprivileged
///   members cannot abuse claim requests to exhaust Givebutter API quotas.
/// - Coalesces concurrent member claims behind `state.donation_reconcile_lock`: if another sync
///   is already in flight, concurrent callers wait for it to finish without issuing duplicate
///   Givebutter HTTP requests, then return `true` so they re-query the freshly updated ledger.
/// - Fetches at most `CLAIM_REFRESH_MAX_PAGES` (3) recent pages and never posts truncation or
///   failure alerts to `#mod-log` or pollutes full reconciliation history.
///
/// Returns `true` if the local ledger may have been freshly updated (either by this call or by
/// an in-flight sync it coalesced behind), or `false` if skipped due to cooldown or config.
pub async fn maybe_run_claim_freshness_sync(state: &AppState, guild_id: u64) -> bool {
    if state.config.givebutter_api_key.is_none()
        || state.config.valid_donation_hash_secret().is_none()
    {
        return false;
    }
    let cooldown = Duration::from_secs(CLAIM_REFRESH_COOLDOWN_SECS);

    let recent_elapsed = state
        .donation_live_sync_cooldowns
        .get(&guild_id)
        .map(|ts| ts.elapsed());
    if let Some(elapsed) = recent_elapsed
        && elapsed < cooldown
    {
        if let Ok(_probe) = state.donation_reconcile_lock.try_lock() {
            // If another sync literally just finished while this caller was running its initial
            // DB lookup, return `true` so the caller re-reads the freshly populated ledger
            // without issuing any Givebutter HTTP request.
            return elapsed < Duration::from_secs(5);
        }
        // A sync is currently holding the lock; wait for it to finish and re-check the ledger.
        let _waited = state.donation_reconcile_lock.lock().await;
        return true;
    }

    let _guard = state.donation_reconcile_lock.lock().await;
    let already_refreshed = state
        .donation_live_sync_cooldowns
        .get(&guild_id)
        .is_some_and(|ts| ts.elapsed() < cooldown);
    if already_refreshed {
        return true;
    }

    state
        .donation_live_sync_cooldowns
        .insert(guild_id, Instant::now());

    let res = run_claim_freshness_sync_locked(state, guild_id).await;
    state
        .donation_live_sync_cooldowns
        .insert(guild_id, Instant::now());

    res.is_ok()
}

async fn run_claim_freshness_sync_locked(state: &AppState, guild_id: u64) -> Result<i64, String> {
    let Some(api_key) = state.config.givebutter_api_key.as_deref() else {
        return Ok(0);
    };
    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        return Ok(0);
    };

    let fetch_result = fetch_givebutter_transactions_with_meta(
        &state.http_client,
        &state.config.givebutter_api_base_url,
        api_key,
        CLAIM_REFRESH_MAX_PAGES,
    )
    .await
    .map_err(|err| {
        warn!(
            guild_id,
            trigger = "claim_refresh",
            error = %err,
            "Givebutter claim freshness sync failed"
        );
        err
    })?;

    let pages_fetched = fetch_result.pages_fetched;
    let provider_count = fetch_result.transactions.len() as i64;
    let mut records_upserted = 0i64;

    for tx in fetch_result.transactions {
        let input = match tx.into_upsert_input(guild_id, "reconciliation", hash_secret) {
            Ok(inp) => inp,
            Err(err) => {
                warn!(
                    error = %err,
                    "Skipping Givebutter transaction due to hashing error during claim refresh"
                );
                continue;
            }
        };
        match db::donations::upsert_donation_record(&state.pool, &input).await {
            Ok(_) => records_upserted += 1,
            Err(err) => {
                warn!(
                    tx_id = %input.external_transaction_id,
                    error = %err,
                    "Failed to upsert Givebutter donation record during claim refresh"
                );
            }
        }
    }

    info!(
        guild_id,
        trigger = "claim_refresh",
        pages_fetched,
        max_pages = CLAIM_REFRESH_MAX_PAGES,
        provider_count,
        records_upserted,
        "Givebutter claim freshness sync finished"
    );

    Ok(records_upserted)
}

/// Mark a started reconciliation run as `"failed"` so no error path after `create_reconciliation_run`
/// ever leaves an uncompleted row behind.
pub async fn finalize_failed_reconciliation_run(
    pool: &sqlx::PgPool,
    run_id: i64,
    initial_ledger_count: i64,
    error_message: &str,
) -> Result<DonationReconciliationRunRow, String> {
    let completed = db::donations::complete_reconciliation_run(
        pool,
        run_id,
        "failed",
        0,
        initial_ledger_count,
        0,
        0,
        0,
        0,
        Some(error_message),
    )
    .await
    .map_err(|e| format!("Failed to record failed reconciliation run: {e}"))?;
    let _ = db::jobs::record_run(
        pool,
        db::jobs::GLOBAL_JOB_GUILD_ID,
        "donation_reconciliation",
    )
    .await;
    Ok(completed)
}

/// Run a serialized Givebutter ledger reconciliation sweep against the Givebutter REST API v1.
pub async fn run_donation_reconciliation(
    state: &AppState,
    guild_id: u64,
    trigger: &str,
) -> Result<DonationReconciliationRunRow, String> {
    let _guard = state.donation_reconcile_lock.lock().await;

    let initial_ledger_count = db::donations::count_ledger_records(&state.pool, guild_id)
        .await
        .map_err(|e| format!("Failed to read donation ledger count: {e}"))?;

    let db_trigger = if trigger == "claim_refresh" {
        "claim_sync"
    } else {
        trigger
    };

    let run = db::donations::create_reconciliation_run(
        &state.pool,
        guild_id,
        db_trigger,
        initial_ledger_count,
    )
    .await
    .map_err(|e| format!("Failed to start reconciliation run: {e}"))?;

    let Some(api_key) = state.config.givebutter_api_key.as_deref() else {
        let completed = db::donations::complete_reconciliation_run(
            &state.pool,
            run.id,
            "skipped_unconfigured",
            0,
            initial_ledger_count,
            0,
            0,
            0,
            0,
            Some("GIVEBUTTER_API_KEY is not configured."),
        )
        .await
        .map_err(|e| format!("Failed to finalize skipped reconciliation run: {e}"))?;
        let _ = db::jobs::record_run(
            &state.pool,
            db::jobs::GLOBAL_JOB_GUILD_ID,
            "donation_reconciliation",
        )
        .await;
        return Ok(completed);
    };

    let Some(hash_secret) = state.config.valid_donation_hash_secret() else {
        let completed = db::donations::complete_reconciliation_run(
            &state.pool,
            run.id,
            "skipped_unconfigured",
            0,
            initial_ledger_count,
            0,
            0,
            0,
            0,
            Some("DONATION_CLAIM_HASH_SECRET (min 32 chars) is not configured."),
        )
        .await
        .map_err(|e| format!("Failed to finalize skipped reconciliation run: {e}"))?;
        let _ = db::jobs::record_run(
            &state.pool,
            db::jobs::GLOBAL_JOB_GUILD_ID,
            "donation_reconciliation",
        )
        .await;
        return Ok(completed);
    };

    let gcfg = state.guild_config(guild_id).await;
    let fallback_supporter_role = if gcfg.is_primary {
        state.config.supporter_role_id
    } else {
        None
    };
    let settings = match db::donations::get_settings(
        &state.pool,
        guild_id,
        &state.config.givebutter_donation_url,
        fallback_supporter_role,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            let err_msg = format!("Failed to load donation settings: {e}");
            error!(guild_id, trigger, error = %err_msg, "Givebutter reconciliation aborted loading settings");
            let _ = finalize_failed_reconciliation_run(
                &state.pool,
                run.id,
                initial_ledger_count,
                &err_msg,
            )
            .await;
            return Err(err_msg);
        }
    };

    let max_pages = if is_member_claim_trigger(trigger) {
        CLAIM_REFRESH_MAX_PAGES
    } else {
        RECONCILE_MAX_PAGES
    };

    let fetch_result = match fetch_givebutter_transactions_with_meta(
        &state.http_client,
        &state.config.givebutter_api_base_url,
        api_key,
        max_pages,
    )
    .await
    {
        Ok(res) => res,
        Err(err) => {
            error!(guild_id, trigger, error = %err, "Givebutter reconciliation fetch failed");
            let completed =
                finalize_failed_reconciliation_run(&state.pool, run.id, initial_ledger_count, &err)
                    .await?;
            if should_notify_reconciliation_alert(trigger, &completed.status, false, 0, 0, false) {
                let _ =
                    notify_reconciliation_alert(state, settings.alert_channel_id, &completed).await;
            }
            return Ok(completed);
        }
    };

    let truncated = fetch_result.truncated;
    let stopped_on_duplicate_page = fetch_result.stopped_on_duplicate_page;
    let pages_fetched = fetch_result.pages_fetched;
    let last_page = fetch_result.last_page;
    let total_transactions = fetch_result.total_transactions;
    let transactions = fetch_result.transactions;
    let provider_count = transactions.len() as i64;
    let mut records_upserted = 0i64;
    let mut drift_count = 0i64;
    let mut refunds_processed = 0i64;
    let mut roles_revoked = 0i64;
    let mut refunded_email_hashes: HashSet<String> = HashSet::new();

    for tx in transactions {
        let input = match tx.into_upsert_input(guild_id, "reconciliation", hash_secret) {
            Ok(inp) => inp,
            Err(err) => {
                warn!(error = %err, "Skipping Givebutter transaction due to hashing error");
                continue;
            }
        };
        match db::donations::upsert_donation_record(&state.pool, &input).await {
            Ok(outcome) => {
                records_upserted += 1;
                if outcome.changed {
                    drift_count += 1;
                }
                if outcome.record.is_fully_refunded() {
                    if outcome.transitioned_to_refunded {
                        refunds_processed += 1;
                    }
                    if let Some(hash) = outcome.record.donor_email_hash {
                        refunded_email_hashes.insert(hash);
                    }
                }
            }
            Err(err) => {
                warn!(
                    tx_id = %input.external_transaction_id,
                    error = %err,
                    "Failed to upsert Givebutter donation record during reconciliation"
                );
            }
        }
    }

    let mut participating_guilds =
        db::guilds::list_givebutter_participating_guild_ids(&state.pool, Some(guild_id))
            .await
            .unwrap_or_else(|err| {
                warn!(
                    guild_id,
                    error = %err,
                    "Failed to list Givebutter-participating guilds; falling back to primary guild"
                );
                vec![guild_id]
            });
    if !participating_guilds.contains(&guild_id) {
        participating_guilds.push(guild_id);
    }

    if settings.auto_revoke_on_refund {
        for email_hash in refunded_email_hashes {
            match db::donations::revoke_links_for_refunded_email_across_guilds(
                &state.pool,
                guild_id,
                &participating_guilds,
                &email_hash,
                "Automatically revoked after full Givebutter refund/chargeback",
            )
            .await
            {
                Ok(revoked) => {
                    for (link, still_has_other_verified) in revoked {
                        let _ = db::donations::append_claim_audit_event(
                            &state.pool,
                            link.guild_id as u64,
                            None,
                            from_db_id(link.member_id).map(|nz| nz.get()),
                            "donor_link.auto_revoked_refund",
                            Some(&link.donor_email_hash),
                            serde_json::json!({
                                "link_id": link.id,
                                "trigger": trigger,
                                "still_has_other_verified": still_has_other_verified,
                            }),
                        )
                        .await;
                    }
                }
                Err(err) => {
                    warn!(error = %err, "Failed checking refund auto-revocation for donor email hash");
                }
            }
        }
    }

    // Sweep ALL revoked links whose Discord Supporter role removal has not yet been confirmed
    // (including newly revoked links AND retries from earlier runs when Discord was offline or
    // rate-limited). Links stay pending retry until Discord confirms every participating guild.
    match db::donations::list_revoked_members_needing_role_cleanup(
        &state.pool,
        &participating_guilds,
    )
    .await
    {
        Ok(pending_cleanups) => {
            for pending in pending_cleanups {
                let outcome = revoke_supporter_role_across_participating_guilds_checked(
                    state,
                    pending.member_id,
                    "Auto-revoked after full Givebutter refund/chargeback",
                )
                .await;
                if outcome.removed_count > 0 {
                    roles_revoked += outcome.removed_count as i64;
                }
                if outcome.all_guilds_confirmed {
                    if let Err(err) = db::donations::mark_revoked_links_role_synced_for_member(
                        &state.pool,
                        &participating_guilds,
                        pending.member_id,
                    )
                    .await
                    {
                        warn!(
                            member_id = pending.member_id,
                            error = %err,
                            "Failed to mark revoked donor links role-synced after Discord cleanup"
                        );
                    }
                    if outcome.removed_count > 0
                        && pending.is_auto_refund
                        && settings.send_confirmation_dm
                    {
                        send_refund_revocation_dm(state, pending.member_id).await;
                    }
                } else {
                    warn!(
                        member_id = pending.member_id,
                        removed = outcome.removed_count,
                        "Discord Supporter role cleanup incomplete (offline or transient error); will retry on next reconciliation run"
                    );
                }
            }
        }
        Err(err) => {
            warn!(
                guild_id,
                error = %err,
                "Failed to query pending revoked donor role cleanups"
            );
        }
    }

    let final_ledger_count = db::donations::count_ledger_records(&state.pool, guild_id)
        .await
        .unwrap_or(initial_ledger_count);

    let truncation_warning = if truncated {
        Some(format_truncation_warning(
            pages_fetched,
            max_pages,
            provider_count,
            last_page,
            total_transactions,
            stopped_on_duplicate_page,
        ))
    } else {
        None
    };

    let status = if truncated || (drift_count > 0 && trigger == "scheduler") {
        "drift_detected"
    } else {
        "ok"
    };

    let completed = db::donations::complete_reconciliation_run(
        &state.pool,
        run.id,
        status,
        provider_count,
        final_ledger_count,
        records_upserted,
        refunds_processed,
        roles_revoked,
        drift_count,
        truncation_warning.as_deref(),
    )
    .await
    .map_err(|e| format!("Failed to finalize reconciliation run: {e}"))?;

    let _ = db::jobs::record_run(
        &state.pool,
        db::jobs::GLOBAL_JOB_GUILD_ID,
        "donation_reconciliation",
    )
    .await;

    info!(
        guild_id,
        trigger,
        status,
        pages_fetched,
        last_page = ?last_page,
        total_transactions = ?total_transactions,
        provider_count,
        final_ledger_count,
        drift_count,
        refunds_processed,
        roles_revoked,
        truncated,
        stopped_on_duplicate_page,
        "Givebutter donation reconciliation finished"
    );

    let recent_truncation_alert = if truncated
        && trigger != "manual"
        && !is_member_claim_trigger(trigger)
        && roles_revoked == 0
        && refunds_processed == 0
    {
        db::donations::has_recent_truncation_alert(
            &state.pool,
            guild_id,
            TRUNCATION_ALERT_COOLDOWN_HOURS,
        )
        .await
        .unwrap_or_else(|err| {
            warn!(
                guild_id,
                run_id = completed.id,
                error = %err,
                "Failed to check recent truncation alert watermark; defaulting to sending alert"
            );
            false
        })
    } else {
        false
    };

    if should_notify_reconciliation_alert(
        trigger,
        status,
        truncated,
        refunds_processed,
        roles_revoked,
        recent_truncation_alert,
    ) {
        let sent = notify_reconciliation_alert(state, settings.alert_channel_id, &completed).await;
        if sent
            && truncated
            && let Err(err) =
                db::donations::record_truncation_alert_sent(&state.pool, guild_id).await
        {
            warn!(
                guild_id,
                run_id = completed.id,
                error = %err,
                "Failed to record Givebutter truncation alert watermark"
            );
        }
    } else if truncated && trigger != "manual" && !is_member_claim_trigger(trigger) {
        info!(
            guild_id,
            run_id = completed.id,
            cooldown_hours = TRUNCATION_ALERT_COOLDOWN_HOURS,
            "Suppressing duplicate scheduled Givebutter truncation alert in Discord (already alerted within cooldown window)"
        );
    }

    Ok(completed)
}

/// Post a reconciliation alert card to `#mod-log`. Returns `true` only when Discord actually
/// accepted the message.
async fn notify_reconciliation_alert(
    state: &AppState,
    alert_channel_id: Option<i64>,
    run: &DonationReconciliationRunRow,
) -> bool {
    let Some(cid_nz) = alert_channel_id.and_then(from_db_id) else {
        return false;
    };
    let Some(handle) = state.discord_handle().await else {
        return false;
    };
    let run_guild_id = run.guild_id as u64;
    if !crate::bot::verify_channel_belongs_to_guild(
        &handle.http,
        Some(&handle.cache),
        run_guild_id,
        cid_nz.get(),
    )
    .await
    {
        warn!(
            guild_id = run_guild_id,
            channel_id = cid_nz.get(),
            "Refusing to post Givebutter reconciliation alert to channel outside guild"
        );
        return false;
    }

    let (accent, heading) = if run.status == "failed" {
        (
            Color::RED,
            "### ⚠️ Givebutter Reconciliation Failed".to_string(),
        )
    } else {
        (Color::GOLD, "### 💛 Givebutter Sync Notice".to_string())
    };

    let mut lines = vec![
        format!(
            "**Status:** `{}` · **Trigger:** `{}`",
            run.status, run.trigger
        ),
        format!(
            "**Transactions:** {} fetched · {} in ledger · {} updated",
            run.provider_count, run.ledger_count, run.drift_count
        ),
    ];
    if run.refunds_processed > 0 || run.roles_revoked > 0 {
        lines.push(format!(
            "**Refunds:** {} new full refund(s) · {} Supporter role(s) revoked",
            run.refunds_processed, run.roles_revoked
        ));
    }
    if let Some(err) = run.error_message.as_deref() {
        let label = if run.status == "failed" {
            "Error"
        } else {
            "Warning"
        };
        lines.push(format!("**{label}:** {}", safe_v2_text(err, 1_500)));
    }

    let card = container(
        accent,
        vec![
            text(heading),
            divider(),
            text(safe_v2_text(&lines.join("\n"), 3_500)),
        ],
    );
    let ch = ChannelId::new(cid_nz.get()).widen();
    match ch
        .send_message(
            &handle.http,
            v2_channel_message(vec![card], CreateAllowedMentions::new()),
        )
        .await
    {
        Ok(_) => true,
        Err(err) => {
            warn!(
                channel_id = cid_nz.get(),
                error = %err,
                "Failed to post Givebutter reconciliation alert card"
            );
            false
        }
    }
}

/// Spawn the hourly Givebutter donation reconciliation background task (runs against the primary
/// guild ledger and fans out refund revocations across all participating networked guilds).
pub fn spawn_donation_reconciliation_task(state: AppState) {
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(RECONCILE_STARTUP_DELAY_SECS)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(RECONCILE_INTERVAL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let Some(guild_id) = state.primary_guild_id().await else {
                        continue;
                    };
                    if let Err(err) = run_donation_reconciliation(&state, guild_id, "scheduler").await {
                        warn!(guild_id, error = %err, "Scheduled donation reconciliation error");
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_warning_formats_known_and_unknown_scope() {
        let both = format_truncation_warning(250, 250, 25_000, Some(312), Some(31_140), false);
        assert!(both.starts_with("Pagination reached the 250-page ceiling ("));
        assert!(both.contains("250 of 312 pages"));
        assert!(both.contains("25000 of 31140 transactions fetched"));

        let pages_only = format_truncation_warning(250, 250, 25_000, Some(312), None, false);
        assert!(pages_only.starts_with("Pagination reached the 250-page ceiling ("));
        assert!(pages_only.contains("250 of 312 pages, 25000 transactions fetched"));

        let total_only = format_truncation_warning(250, 250, 25_000, None, Some(31_140), false);
        assert!(total_only.starts_with("Pagination reached the 250-page ceiling ("));
        assert!(total_only.contains("25000 of 31140 transactions fetched"));

        let neither = format_truncation_warning(250, 250, 25_000, None, None, false);
        assert!(neither.starts_with("Pagination reached the 250-page ceiling ("));
        assert!(neither.contains("(25000 transactions fetched)"));

        let dup_loop = format_truncation_warning(3, 250, 200, Some(10), Some(1_000), true);
        assert!(dup_loop.contains("Pagination stopped early on page 3"));
        assert!(dup_loop.contains("repeated page with zero unseen transactions"));
        assert!(dup_loop.contains("3 of 10 pages, 200 of 1000 transactions fetched"));
        assert!(!dup_loop.contains("250-page ceiling"));
    }

    #[test]
    fn should_notify_reconciliation_alert_enforces_cooldown_and_priority_rules() {
        // Failures, role revocations, and drift_detected + refunds ALWAYS notify regardless of
        // trigger or truncation cooldown state.
        assert!(should_notify_reconciliation_alert(
            "scheduler",
            "failed",
            false,
            0,
            0,
            true
        ));
        assert!(should_notify_reconciliation_alert(
            "scheduler",
            "ok",
            false,
            0,
            1,
            true
        ));
        assert!(should_notify_reconciliation_alert(
            "scheduler",
            "drift_detected",
            true,
            0,
            1,
            true
        ));
        assert!(should_notify_reconciliation_alert(
            "scheduler",
            "drift_detected",
            true,
            1,
            0,
            true
        ));

        // Truncation-only (`roles_revoked == 0 && refunds_processed == 0`):
        // - Scheduler alerts on first occurrence, suppresses duplicates within cooldown window.
        assert!(should_notify_reconciliation_alert(
            "scheduler",
            "drift_detected",
            true,
            0,
            0,
            false
        ));
        assert!(!should_notify_reconciliation_alert(
            "scheduler",
            "drift_detected",
            true,
            0,
            0,
            true
        ));

        // - ONLY explicit admin "manual" triggers bypass truncation cooldown.
        assert!(should_notify_reconciliation_alert(
            "manual",
            "drift_detected",
            true,
            0,
            0,
            true
        ));
        // - Member-triggered claim syncs NEVER spam #mod-log on truncation or failure
        //   (whether or not a recent truncation alert exists), though real refund/revocations alert.
        for claim_trigger in ["claim_refresh", "claim_sync"] {
            assert!(!should_notify_reconciliation_alert(
                claim_trigger,
                "drift_detected",
                true,
                0,
                0,
                false
            ));
            assert!(!should_notify_reconciliation_alert(
                claim_trigger,
                "drift_detected",
                true,
                0,
                0,
                true
            ));
            assert!(!should_notify_reconciliation_alert(
                claim_trigger,
                "failed",
                false,
                0,
                0,
                false
            ));
            assert!(should_notify_reconciliation_alert(
                claim_trigger,
                "drift_detected",
                true,
                1,
                0,
                true
            ));
            assert!(should_notify_reconciliation_alert(
                claim_trigger,
                "ok",
                false,
                0,
                1,
                true
            ));
        }
        // - Unknown/non-manual automated triggers respect the 24h truncation cooldown.
        assert!(!should_notify_reconciliation_alert(
            "background_catchup",
            "drift_detected",
            true,
            0,
            0,
            true
        ));
        assert!(should_notify_reconciliation_alert(
            "background_catchup",
            "drift_detected",
            true,
            0,
            0,
            false
        ));

        // Non-truncated runs without refunds/revocations/failure do not notify.
        assert!(!should_notify_reconciliation_alert(
            "scheduler",
            "drift_detected",
            false,
            0,
            0,
            false
        ));
        assert!(!should_notify_reconciliation_alert(
            "scheduler",
            "ok",
            false,
            0,
            0,
            false
        ));
        assert!(!should_notify_reconciliation_alert(
            "manual", "ok", false, 0, 0, false
        ));
    }
}
