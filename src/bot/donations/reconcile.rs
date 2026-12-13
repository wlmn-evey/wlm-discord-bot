use std::collections::HashSet;
use std::time::{Duration, Instant};

use poise::serenity_prelude as serenity;
use serde_json::Value;
use serenity::{ChannelId, Color, CreateAllowedMentions};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use super::givebutter::parse_transaction_value;
use super::roles::{
    revoke_supporter_role_across_participating_guilds_checked, send_refund_revocation_dm,
};
use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::db::donations::{DonationReconciliationRunRow, UpsertDonationRecordInput};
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

const MAX_RATE_LIMIT_RETRIES: usize = 4;
const MAX_FETCH_PAGES_CEILING: usize = 500;
const LARGE_SCAN_PACING_START_PAGE: usize = 25;
const LARGE_SCAN_PACING_DELAY_MS: u64 = 125;

#[derive(Debug, Default)]
struct StreamedReconcileStats {
    pages_fetched: usize,
    provider_count: i64,
    records_upserted: i64,
    upsert_errors: i64,
    drift_count: i64,
    refunds_processed: i64,
    refunded_email_hashes: HashSet<String>,
    truncated: bool,
    stopped_on_duplicate_page: bool,
    last_page: Option<usize>,
    total_transactions: Option<u64>,
    cancelled: bool,
}

/// Compact 128-bit dedup fingerprint for Givebutter external transaction IDs so cross-page dedup
/// uses ~16 bytes/entry with zero per-ID heap `String` allocations across 25,000-row scans.
fn tx_id_fingerprint(tx_id: &str) -> [u8; 16] {
    let digest = Sha256::digest(tx_id.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out
}

fn read_meta_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    for &k in keys {
        if let Some(val) = obj.get(k) {
            if let Some(n) = val.as_u64() {
                return Some(n);
            }
            if let Some(s) = val.as_str()
                && let Ok(n) = s.trim().parse::<u64>()
            {
                return Some(n);
            }
        }
    }
    None
}

fn parse_retry_after_delay(
    header_val: Option<&reqwest::header::HeaderValue>,
    attempt: usize,
) -> Duration {
    if let Some(raw) = header_val.and_then(|v| v.to_str().ok()).map(str::trim) {
        if let Ok(secs) = raw.parse::<u64>() {
            return if secs == 0 {
                Duration::from_millis(20)
            } else {
                Duration::from_secs(secs.min(60))
            };
        }
        if let Ok(secs_f) = raw.parse::<f64>()
            && secs_f.is_finite()
            && secs_f >= 0.0
        {
            let ms = ((secs_f.min(60.0)) * 1000.0).round() as u64;
            return Duration::from_millis(ms.max(20));
        }
    }
    let backoff_secs = (1u64 << attempt.min(5)).min(30);
    Duration::from_secs(backoff_secs)
}

async fn sleep_or_cancelled(delay: Duration, shutdown: &CancellationToken) -> bool {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

async fn upsert_page_records(
    pool: &sqlx::PgPool,
    inputs: &[UpsertDonationRecordInput],
    collect_refund_hashes: bool,
    shutdown: &CancellationToken,
    stats: &mut StreamedReconcileStats,
) {
    if inputs.is_empty() {
        return;
    }
    match db::donations::records::upsert_donation_records_batch(pool, inputs).await {
        Ok(batch) => {
            stats.records_upserted += batch.records_upserted;
            stats.drift_count += batch.drift_count;
            stats.refunds_processed += batch.refunds_processed;
            if collect_refund_hashes {
                for hash in batch.refunded_email_hashes {
                    stats.refunded_email_hashes.insert(hash);
                }
            }
        }
        Err(err) => {
            warn!(
                batch_size = inputs.len(),
                error = %err,
                "Batched Givebutter page upsert failed; falling back to per-row upserts for this page"
            );
            for input in inputs {
                if shutdown.is_cancelled() {
                    stats.cancelled = true;
                    break;
                }
                match db::donations::upsert_donation_record(pool, input).await {
                    Ok(outcome) => {
                        stats.records_upserted += 1;
                        if outcome.changed || outcome.requires_refund_review {
                            stats.drift_count += 1;
                        }
                        if !outcome.requires_refund_review && outcome.record.is_fully_refunded() {
                            if outcome.transitioned_to_refunded {
                                stats.refunds_processed += 1;
                            }
                            if collect_refund_hashes
                                && let Some(hash) = outcome.record.donor_email_hash
                            {
                                stats.refunded_email_hashes.insert(hash);
                            }
                        }
                    }
                    Err(row_err) => {
                        stats.upsert_errors += 1;
                        warn!(
                            tx_id = %input.external_transaction_id,
                            error = %row_err,
                            "Failed to upsert Givebutter donation record during fallback"
                        );
                    }
                }
            }
        }
    }
}

/// Stream Givebutter REST API v1 transaction pages one page at a time (`<= 100` rows per page),
/// batch-upserting each page into PostgreSQL immediately so peak RAM stays bounded to a single
/// page inside the 256 MB container, while checking `shutdown` between pages and during sleeps.
#[allow(clippy::too_many_arguments)]
async fn stream_and_upsert_givebutter_pages(
    pool: &sqlx::PgPool,
    client: &reqwest::Client,
    api_base_url: &str,
    api_key: &str,
    guild_id: u64,
    hash_secret: &str,
    max_pages: usize,
    collect_refund_hashes: bool,
    shutdown: &CancellationToken,
    stats: &mut StreamedReconcileStats,
) -> Result<(), String> {
    let base = api_base_url.trim_end_matches('/');
    let page_cap = max_pages.clamp(1, MAX_FETCH_PAGES_CEILING);
    let mut seen_ids: HashSet<[u8; 16]> = HashSet::new();

    for page in 1..=page_cap {
        if shutdown.is_cancelled() {
            stats.cancelled = true;
            return Ok(());
        }

        let url = format!("{base}/transactions?page={page}&per_page=100");
        let mut resp_opt = None;
        for attempt in 0..=MAX_RATE_LIMIT_RETRIES {
            let send_res = tokio::select! {
                biased;
                _ = shutdown.cancelled() => {
                    stats.cancelled = true;
                    return Ok(());
                }
                res = client
                    .get(&url)
                    .bearer_auth(api_key)
                    .header(reqwest::header::ACCEPT, "application/json")
                    .send() => res,
            };
            let resp = send_res.map_err(|e| format!("Failed to reach Givebutter API: {e}"))?;

            let status = resp.status();
            if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                if attempt >= MAX_RATE_LIMIT_RETRIES {
                    return Err(format!(
                        "Givebutter API returned HTTP 429 on page {page} after {MAX_RATE_LIMIT_RETRIES} retries."
                    ));
                }
                let delay = parse_retry_after_delay(
                    resp.headers().get(reqwest::header::RETRY_AFTER),
                    attempt,
                );
                warn!(
                    page,
                    attempt = attempt + 1,
                    delay_ms = delay.as_millis() as u64,
                    "Givebutter API rate-limited (HTTP 429); backing off before retry"
                );
                if sleep_or_cancelled(delay, shutdown).await {
                    stats.cancelled = true;
                    return Ok(());
                }
                continue;
            }
            if !status.is_success() {
                return Err(format!(
                    "Givebutter API returned HTTP {} on page {page}.",
                    status.as_u16()
                ));
            }
            resp_opt = Some(resp);
            break;
        }
        let resp = resp_opt
            .ok_or_else(|| format!("Givebutter API failed to return a response on page {page}."))?;

        let body_res = tokio::select! {
            biased;
            _ = shutdown.cancelled() => {
                stats.cancelled = true;
                return Ok(());
            }
            res = resp.json::<Value>() => res,
        };
        let body =
            body_res.map_err(|e| format!("Failed to parse Givebutter API response JSON: {e}"))?;

        stats.pages_fetched = page;

        let meta = body.get("meta");
        let page_last_page = meta
            .and_then(|m| read_meta_u64(m, &["last_page"]))
            .and_then(|lp| usize::try_from(lp).ok());
        if page_last_page.is_some() {
            stats.last_page = page_last_page;
        }
        if let Some(total) = meta.and_then(|m| read_meta_u64(m, &["total", "total_count"])) {
            stats.total_transactions = Some(total);
        }

        let items = body
            .get("data")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        if items.is_empty() {
            break;
        }

        let mut parsed_on_page = 0usize;
        let mut unseen_on_page = 0usize;
        let mut page_inputs: Vec<UpsertDonationRecordInput> = Vec::with_capacity(items.len());
        for item in items {
            if let Some(parsed) = parse_transaction_value(item, None) {
                parsed_on_page += 1;
                if seen_ids.insert(tx_id_fingerprint(&parsed.external_transaction_id)) {
                    unseen_on_page += 1;
                    match parsed.into_upsert_input(guild_id, "reconciliation", hash_secret) {
                        Ok(inp) => page_inputs.push(inp),
                        Err(err) => {
                            stats.upsert_errors += 1;
                            warn!(
                                error = %err,
                                "Skipping Givebutter transaction due to hashing error during reconciliation"
                            );
                        }
                    }
                }
            }
        }
        stats.provider_count += unseen_on_page as i64;

        let has_next_link = body
            .get("links")
            .and_then(|l| l.get("next"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());

        // When `meta.last_page` is present, treat it as authoritative so a malformed/stale
        // `links.next` cannot push pagination past the final page.
        let has_more_pages = match stats.last_page {
            Some(lp) => page < lp,
            None => has_next_link,
        };

        // Guard against misbehaving/looping pagination that keeps returning already-seen pages,
        // even when a page includes an unparseable item alongside duplicate transactions.
        if parsed_on_page > 0 && unseen_on_page == 0 {
            if has_more_pages {
                stats.truncated = true;
                stats.stopped_on_duplicate_page = true;
                warn!(
                    page,
                    item_count = items.len(),
                    parsed_on_page,
                    last_page = ?stats.last_page,
                    total_transactions = ?stats.total_transactions,
                    "Givebutter transaction pagination returned zero unseen transaction IDs while more pages remained; aborting loop as truncated"
                );
            } else {
                info!(
                    page,
                    item_count = items.len(),
                    parsed_on_page,
                    "Givebutter transaction pagination returned zero unseen transaction IDs on final page; finishing cleanly"
                );
            }
            break;
        }

        // Persist this page immediately in a single batched transaction and release page memory.
        upsert_page_records(pool, &page_inputs, collect_refund_hashes, shutdown, stats).await;
        drop(page_inputs);

        if stats.cancelled {
            return Ok(());
        }

        if !has_more_pages {
            break;
        }
        if page == page_cap {
            stats.truncated = true;
            warn!(
                page_cap,
                fetched = stats.provider_count,
                last_page = ?stats.last_page,
                total_transactions = ?stats.total_transactions,
                "Givebutter transaction pagination reached the {page_cap}-page ceiling; older transactions/refunds may be truncated"
            );
        } else if page >= LARGE_SCAN_PACING_START_PAGE
            && sleep_or_cancelled(Duration::from_millis(LARGE_SCAN_PACING_DELAY_MS), shutdown).await
        {
            stats.cancelled = true;
            return Ok(());
        }
    }

    Ok(())
}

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

    let mut stats = StreamedReconcileStats::default();
    stream_and_upsert_givebutter_pages(
        &state.pool,
        &state.http_client,
        &state.config.givebutter_api_base_url,
        api_key,
        guild_id,
        hash_secret,
        CLAIM_REFRESH_MAX_PAGES,
        false,
        &state.shutdown,
        &mut stats,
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

    info!(
        guild_id,
        trigger = "claim_refresh",
        pages_fetched = stats.pages_fetched,
        max_pages = CLAIM_REFRESH_MAX_PAGES,
        provider_count = stats.provider_count,
        records_upserted = stats.records_upserted,
        cancelled = stats.cancelled,
        "Givebutter claim freshness sync finished"
    );

    Ok(stats.records_upserted)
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

    let mut stats = StreamedReconcileStats::default();
    if let Err(err) = stream_and_upsert_givebutter_pages(
        &state.pool,
        &state.http_client,
        &state.config.givebutter_api_base_url,
        api_key,
        guild_id,
        hash_secret,
        max_pages,
        true,
        &state.shutdown,
        &mut stats,
    )
    .await
    {
        error!(guild_id, trigger, error = %err, "Givebutter reconciliation fetch failed");
        let completed = if stats.records_upserted == 0 && stats.provider_count == 0 {
            finalize_failed_reconciliation_run(&state.pool, run.id, initial_ledger_count, &err)
                .await?
        } else {
            let partial_ledger_count = db::donations::count_ledger_records(&state.pool, guild_id)
                .await
                .unwrap_or(initial_ledger_count);
            let completed = db::donations::complete_reconciliation_run(
                &state.pool,
                run.id,
                "failed",
                stats.provider_count,
                partial_ledger_count,
                stats.records_upserted,
                stats.refunds_processed,
                0,
                stats.drift_count,
                Some(&err),
            )
            .await
            .map_err(|e| format!("Failed to record failed reconciliation run: {e}"))?;
            let _ = db::jobs::record_run(
                &state.pool,
                db::jobs::GLOBAL_JOB_GUILD_ID,
                "donation_reconciliation",
            )
            .await;
            completed
        };
        if should_notify_reconciliation_alert(trigger, &completed.status, false, 0, 0, false) {
            let _ = notify_reconciliation_alert(state, settings.alert_channel_id, &completed).await;
        }
        return Ok(completed);
    }

    if stats.cancelled {
        let partial_ledger_count = db::donations::count_ledger_records(&state.pool, guild_id)
            .await
            .unwrap_or(initial_ledger_count);
        let completed = db::donations::complete_reconciliation_run(
            &state.pool,
            run.id,
            "failed",
            stats.provider_count,
            partial_ledger_count,
            stats.records_upserted,
            stats.refunds_processed,
            0,
            stats.drift_count,
            Some("Reconciliation interrupted by graceful shutdown."),
        )
        .await
        .map_err(|e| format!("Failed to finalize interrupted reconciliation run: {e}"))?;
        info!(
            guild_id,
            trigger,
            pages_fetched = stats.pages_fetched,
            provider_count = stats.provider_count,
            records_upserted = stats.records_upserted,
            "Givebutter donation reconciliation stopped early due to graceful shutdown"
        );
        return Ok(completed);
    }

    let truncated = stats.truncated;
    let stopped_on_duplicate_page = stats.stopped_on_duplicate_page;
    let pages_fetched = stats.pages_fetched;
    let last_page = stats.last_page;
    let total_transactions = stats.total_transactions;
    let provider_count = stats.provider_count;
    let records_upserted = stats.records_upserted;
    let upsert_errors = stats.upsert_errors;
    let drift_count = stats.drift_count;
    let refunds_processed = stats.refunds_processed;
    let refunded_email_hashes = stats.refunded_email_hashes;
    let mut roles_revoked = 0i64;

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
            if state.shutdown.is_cancelled() {
                break;
            }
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
    if !state.shutdown.is_cancelled() {
        match db::donations::list_revoked_members_needing_role_cleanup(
            &state.pool,
            &participating_guilds,
        )
        .await
        {
            Ok(pending_cleanups) => {
                for pending in pending_cleanups {
                    if state.shutdown.is_cancelled() {
                        break;
                    }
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
                            && !gcfg.rehearsal_mode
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
    }

    let final_ledger_count = db::donations::count_ledger_records(&state.pool, guild_id)
        .await
        .unwrap_or(initial_ledger_count);

    let mut warnings: Vec<String> = Vec::new();
    if truncated {
        warnings.push(format_truncation_warning(
            pages_fetched,
            max_pages,
            provider_count,
            last_page,
            total_transactions,
            stopped_on_duplicate_page,
        ));
    }
    if upsert_errors > 0 {
        warnings.push(format!(
            "{upsert_errors} Givebutter transaction record(s) failed to save during reconciliation; check server logs and retry sync."
        ));
    }
    let run_notes = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join(" "))
    };

    let status = if upsert_errors > 0 && records_upserted == 0 {
        "failed"
    } else if upsert_errors > 0 || truncated || (drift_count > 0 && trigger == "scheduler") {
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
        run_notes.as_deref(),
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
        upsert_errors,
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
    ) || (upsert_errors > 0 && !is_member_claim_trigger(trigger))
    {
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
/// accepted the message. In Rehearsal Mode, records a concise shadow event and returns `false`
/// without calling Discord HTTP or consuming alert watermarks.
pub async fn notify_reconciliation_alert(
    state: &AppState,
    alert_channel_id: Option<i64>,
    run: &DonationReconciliationRunRow,
) -> bool {
    let Some(cid_nz) = alert_channel_id.and_then(from_db_id) else {
        return false;
    };
    let run_guild_id = run.guild_id as u64;
    let gcfg = state.guild_config(run_guild_id).await;
    if gcfg.rehearsal_mode {
        let channel_label = state
            .discord_handle()
            .await
            .and_then(|h| {
                h.cache
                    .guild(serenity::GuildId::new(run_guild_id))
                    .and_then(|g| {
                        g.viewable_channels
                            .get(&ChannelId::new(cid_nz.get()))
                            .map(|ch| format!("#{}", ch.base.name))
                    })
            })
            .unwrap_or_else(|| format!("#{}", cid_nz.get()));
        let severity = if run.status == "failed" {
            crate::bot::rehearsal::SEVERITY_WARNING
        } else {
            crate::bot::rehearsal::SEVERITY_INFO
        };
        let payload = crate::bot::rehearsal::ShadowEventPayload::new(
            run_guild_id,
            crate::bot::rehearsal::EVENT_SUPPORTER_GRANT,
            severity,
            format!(
                "Would post Givebutter reconciliation alert ({}) to {channel_label}",
                run.status
            ),
        )
        .channel(Some(cid_nz.get()))
        .planned_actions(vec![format!(
            "Post Givebutter reconciliation alert card to {channel_label} (status: {}, trigger: {}, updated: {}, refunds: {})",
            run.status, run.trigger, run.drift_count, run.refunds_processed
        )])
        .blocked_reason("Rehearsal Mode active: zero Discord alert cards posted.");
        crate::bot::rehearsal::record_shadow_event_with_debounce(
            state,
            &payload,
            Duration::from_secs(crate::bot::rehearsal::DEFAULT_NOISY_DEBOUNCE_SECS),
        )
        .await;
        info!(
            guild_id = run_guild_id,
            channel_id = cid_nz.get(),
            run_id = run.id,
            status = %run.status,
            "Rehearsal Mode: suppressed Givebutter reconciliation alert card"
        );
        return false;
    }
    let Some(handle) = state.discord_handle().await else {
        return false;
    };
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
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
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
