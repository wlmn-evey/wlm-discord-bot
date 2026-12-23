mod profile_cmd;

use std::time::Duration;

use chrono::{Datelike, Utc};
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serde::Serialize;
use serenity::{ChannelId, Color, CreateAllowedMentions, CreateMessage, GuildId, UserId};
use tracing::{error, info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::db::announcements::{
    DEFAULT_BIRTHDAY_TEMPLATE, ScheduledMessageRow, ScheduledRetryOutcome,
};
use crate::serde_snowflake::from_db_id;
use crate::state::{AppState, DiscordHandle};

pub use profile_cmd::profile;
pub(crate) use profile_cmd::{submit_profile_clear, submit_profile_edit};

pub const JOB_SCHEDULED_MESSAGES: &str = "scheduled_messages";
pub const JOB_BIRTHDAY_ANNOUNCEMENTS: &str = "birthday_announcements";

const ADVISORY_LOCK_TAG_BIRTHDAYS: u64 = 0x574C_4D42_4441_5953;
const ANNOUNCEMENT_GUILD_CONCURRENCY: usize = 4;
const STALE_CLAIM_TIMEOUT_MINS: i64 = 10;
/// Cap celebrant mentions per birthday card well below Discord's 100 `allowed_mentions.users`
/// hard limit and 4,000-char Components V2 ceiling (prevents HTTP 400 and mid-mention truncation).
const MAX_BIRTHDAY_MENTIONS_PER_CARD: usize = 50;
const MAX_BIRTHDAY_BODY_CHARS: usize = 3_400;

fn render_birthday_body(template: &str, mentions_str: &str) -> String {
    if template.contains("{mentions}") {
        template.replace("{mentions}", mentions_str)
    } else {
        format!("{template}\n\n{mentions_str}")
    }
}

/// Partition celebrant IDs into batches that never exceed `MAX_BIRTHDAY_MENTIONS_PER_CARD`
/// (well under Discord's 100 `allowed_mentions.users` cap) and fit within `MAX_BIRTHDAY_BODY_CHARS`
/// so `safe_v2_text` never slices mid-`<@uid>` mention even with long custom templates.
fn chunk_birthday_celebrants(template: &str, celebrants: &[u64]) -> Vec<Vec<u64>> {
    let mut batches: Vec<Vec<u64>> = Vec::new();
    let mut current: Vec<u64> = Vec::new();
    let mut current_mentions = String::new();

    for &uid in celebrants {
        let mention = format!("<@{uid}>");
        let candidate_mentions = if current_mentions.is_empty() {
            mention.clone()
        } else {
            format!("{current_mentions}, {mention}")
        };
        let exceeds_count = current.len() >= MAX_BIRTHDAY_MENTIONS_PER_CARD;
        let exceeds_chars = !current.is_empty()
            && render_birthday_body(template, &candidate_mentions)
                .chars()
                .count()
                > MAX_BIRTHDAY_BODY_CHARS;
        if exceeds_count || exceeds_chars {
            batches.push(std::mem::take(&mut current));
            current_mentions = mention;
            current.push(uid);
        } else {
            current_mentions = candidate_mentions;
            current.push(uid);
        }
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

fn guild_advisory_lock_key(tag: u64, guild_id: u64) -> i64 {
    let mut x = guild_id.wrapping_add(tag);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (x ^ (x >> 31)) as i64
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScheduledSweepSummary {
    pub checked: u64,
    pub posted: u64,
    pub failed: u64,
    pub transient_errors: u64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BirthdaySweepSummary {
    pub local_date: String,
    pub timezone: String,
    pub eligible_count: usize,
    pub announced_count: usize,
    pub skipped_reason: Option<String>,
}

fn allowed_mentions_for_mode(mode: &str) -> CreateAllowedMentions<'static> {
    match mode {
        "users_roles" => CreateAllowedMentions::new()
            .all_users(true)
            .all_roles(true)
            .everyone(false),
        "everyone" => CreateAllowedMentions::new()
            .all_users(true)
            .all_roles(true)
            .everyone(true),
        _ => CreateAllowedMentions::new(),
    }
}

/// Pure classifier mapping Discord HTTP status + JSON error code to `Some(permanent_reason)`
/// for all non-retryable client errors (`4xx` except `429 Too Many Requests` and
/// `408 Request Timeout`), or `None` for transient errors (`429`, `408`, `5xx`).
pub fn classify_discord_http_error(
    status_code: u16,
    discord_code: i64,
    message: &str,
) -> Option<String> {
    match discord_code {
        10003 => return Some("Channel not found (Discord error 10003)".to_string()),
        50001 => return Some("Missing access to channel (Discord error 50001)".to_string()),
        50013 => return Some("Missing Send Messages permission (Discord error 50013)".to_string()),
        50006 => return Some("Cannot send an empty message (Discord error 50006)".to_string()),
        50008 => {
            return Some(
                "Cannot send messages in a non-text channel (Discord error 50008)".to_string(),
            );
        }
        50024 => {
            return Some(
                "Cannot post announcements in this channel type (Discord error 50024)".to_string(),
            );
        }
        50035 => {
            return Some(format!(
                "Invalid message payload (Discord error 50035): {message}"
            ));
        }
        50083 | 160004 => {
            return Some(format!(
                "Target thread is archived or locked (Discord error {discord_code})"
            ));
        }
        40005 => {
            return Some("Announcement payload exceeds Discord size limits (40005)".to_string());
        }
        200000 => {
            return Some(
                "Announcement blocked by Discord AutoMod (Discord error 200000)".to_string(),
            );
        }
        _ => {}
    }

    if status_code == 404 {
        return Some(format!("Channel not found (HTTP 404, code {discord_code})"));
    }
    if status_code == 403 {
        return Some(format!(
            "Missing permissions (HTTP 403, code {discord_code})"
        ));
    }
    // Classify ALL remaining HTTP 4xx client errors as permanent EXCEPT 429 (rate limit) and
    // 408 (request timeout) so invalid payloads/channels never enter an infinite retry loop.
    if (400..500).contains(&status_code) && status_code != 429 && status_code != 408 {
        let suffix = if message.trim().is_empty() {
            String::new()
        } else {
            format!(": {}", message.trim())
        };
        return Some(format!(
            "Discord rejected announcement (HTTP {status_code}, code {discord_code}){suffix}"
        ));
    }
    None
}

/// Classify a Discord send error: returns `Some(permanent_reason)` if retrying cannot succeed
/// (any HTTP `4xx` except `429` / `408`), or `None` if transient (`429`, `408`, `5xx`, network).
fn classify_permanent_discord_error(err: &serenity::Error) -> Option<String> {
    if let serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) = err {
        return classify_discord_http_error(
            resp.status_code.as_u16(),
            resp.error.code.0 as i64,
            &resp.error.message,
        );
    }
    None
}

/// Returns `true` when it is safe to unclaim a birthday announcement batch after an unsent
/// delivery attempt: ONLY when Discord explicitly rejected the request pre-delivery (or no
/// request was sent yet due to shutdown), NEVER on uncertain network/TCP timeouts where Discord
/// may have already posted the card.
pub fn should_unclaim_birthday_batch(
    explicit_discord_rejection: bool,
    uncertain_delivery: bool,
    sent_any_attempt: bool,
) -> bool {
    !uncertain_delivery && (explicit_discord_rejection || !sent_any_attempt)
}

/// Returns `true` when Discord explicitly rejected the HTTP request with a non-2xx transient error
/// (e.g. 429 rate limit or 502/503), proving no message was posted and releasing the claim is safe.
fn is_explicit_discord_rejection(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(_))
    )
}

fn channel_label(cache: &serenity::Cache, guild_id: GuildId, channel_id: u64) -> String {
    cache
        .guild(guild_id)
        .and_then(|g| {
            g.viewable_channels
                .get(&ChannelId::new(channel_id))
                .map(|ch| format!("#{}", ch.base.name))
        })
        .unwrap_or_else(|| format!("#{channel_id}"))
}

/// Process all due pending scheduled messages for `guild_id`.
/// Cross-replica coordination is handled atomically at the row level by
/// `claim_due_scheduled_messages` (`FOR UPDATE SKIP LOCKED`), so no `PgPool` connection or
/// advisory lock is ever held across Discord HTTP I/O or nested pool queries.
pub async fn run_scheduled_messages_sweep(
    state: &AppState,
    guild_id: u64,
) -> ScheduledSweepSummary {
    let mut summary = ScheduledSweepSummary::default();
    let gid = guild_id;
    if !state.is_guild_allowed(gid) {
        return summary;
    }
    let Some(handle) = state.discord_handle().await else {
        return summary;
    };

    let lock = state.scheduled_messages_lock_for(gid);
    let _guard = lock.lock().await;

    let settings = match db::announcements::get_settings(&state.pool, gid).await {
        Ok(s) => s,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to load announcement settings");
            return summary;
        }
    };
    if !settings.scheduled_announcements_enabled {
        return summary;
    }

    let gcfg = match db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid).await {
        Ok(config) => config,
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Could not verify rehearsal settings, deferring scheduled messages");
            summary.transient_errors += 1;
            return summary;
        }
    };
    if gcfg.rehearsal_mode {
        match db::announcements::find_pending_due(&state.pool, gid, Utc::now(), 25).await {
            Ok(due) => {
                summary.checked = due.len() as u64;
                if !due.is_empty() {
                    let guild_id_obj = GuildId::new(gid);
                    let first_channel = due
                        .first()
                        .and_then(|r| from_db_id(r.channel_id).map(|nz| nz.get()));
                    let planned: Vec<String> = due
                        .iter()
                        .take(crate::bot::rehearsal::MAX_SWEEP_SAMPLE_EVENTS)
                        .map(|r| {
                            let ch = from_db_id(r.channel_id)
                                .map(|nz| channel_label(&handle.cache, guild_id_obj, nz.get()))
                                .unwrap_or_else(|| "configured channel".to_string());
                            format!("Post scheduled announcement #{} to {ch}", r.id)
                        })
                        .collect();
                    let word = if due.len() == 1 {
                        "scheduled announcement"
                    } else {
                        "scheduled announcements"
                    };
                    let payload = crate::bot::rehearsal::ShadowEventPayload::new(
                        gid,
                        "scheduled_announcement",
                        crate::bot::rehearsal::SEVERITY_ACTION,
                        format!("Would post {} due {word}", due.len()),
                    )
                    .channel(first_channel)
                    .planned_actions(planned)
                    .blocked_reason(
                        "Rehearsal Mode active: zero Discord messages posted; scheduled rows left unclaimed.",
                    );
                    crate::bot::rehearsal::record_shadow_event_with_debounce(
                        state,
                        &payload,
                        Duration::from_secs(1_800),
                    )
                    .await;
                    info!(
                        guild_id = gid,
                        due_count = due.len(),
                        "Rehearsal Mode: suppressed scheduled announcements delivery (zero rows claimed)"
                    );
                }
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    error = %err,
                    "Rehearsal Mode: failed reading due scheduled announcements"
                );
            }
        }
        return summary;
    }

    // Fail any stale in-flight claims (>10m old) rather than auto-retrying (at-most-once).
    let stale_before = Utc::now() - chrono::Duration::minutes(STALE_CLAIM_TIMEOUT_MINS);
    match db::announcements::fail_stale_claimed_scheduled_messages(&state.pool, gid, stale_before)
        .await
    {
        Ok(count) if count > 0 => {
            warn!(
                guild_id = gid,
                stale_failed = count,
                "Marked stale claimed scheduled announcements as failed to prevent duplicate posts"
            );
            summary.failed += count;
        }
        Ok(_) => {}
        Err(err) => {
            warn!(guild_id = gid, error = %err, "Failed to sweep stale claimed scheduled messages");
        }
    }

    // Atomically claim due pending rows before calling Discord so transient DB errors after
    // Discord accepts a post can never cause duplicate 60s re-posts (including `@everyone`).
    let due =
        match db::announcements::claim_due_scheduled_messages(&state.pool, gid, Utc::now(), 25)
            .await
        {
            Ok(rows) => rows,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to claim due scheduled messages");
                return summary;
            }
        };
    summary.checked = due.len() as u64;

    for row in due {
        if state.shutdown.is_cancelled() {
            // Release unclaimed work that has not been sent to Discord yet.
            let _ = db::announcements::release_scheduled_message_claim(&state.pool, row.id).await;
            continue;
        }
        deliver_single_scheduled_message(state, &handle, gid, &row, &mut summary).await;
    }

    let _ = db::jobs::record_run(&state.pool, gid, JOB_SCHEDULED_MESSAGES).await;
    summary
}

async fn mark_posted_with_retry(pool: &sqlx::PgPool, row_id: i64, posted_message_id: u64) -> bool {
    for attempt in 1..=3u8 {
        match db::announcements::mark_posted(pool, row_id, Some(posted_message_id)).await {
            Ok(_) => return true,
            Err(err) => {
                warn!(
                    scheduled_id = row_id,
                    message_id = posted_message_id,
                    attempt,
                    error = %err,
                    "Posted scheduled message to Discord, but failed to record posted_at"
                );
                if attempt < 3 {
                    tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                }
            }
        }
    }
    false
}

async fn deliver_single_scheduled_message(
    state: &AppState,
    handle: &DiscordHandle,
    guild_id: u64,
    row: &ScheduledMessageRow,
    summary: &mut ScheduledSweepSummary,
) {
    let Some(channel_nz) = from_db_id(row.channel_id) else {
        let _ = db::announcements::mark_failed(&state.pool, row.id, "Invalid channel ID").await;
        summary.failed += 1;
        return;
    };

    // Defense-in-depth guild channel ownership verification before calling Discord HTTP.
    if handle.cache.guild(GuildId::new(guild_id)).is_none() {
        warn!(
            guild_id,
            scheduled_id = row.id,
            channel_id = channel_nz.get(),
            "Guild cache not ready for scheduled announcement; releasing claim to retry next tick"
        );
        let _ = db::announcements::release_scheduled_message_claim(&state.pool, row.id).await;
        summary.transient_errors += 1;
        return;
    }
    if !crate::bot::channel_belongs_to_guild(&handle.cache, guild_id, channel_nz.get()) {
        warn!(
            guild_id,
            scheduled_id = row.id,
            channel_id = channel_nz.get(),
            "Refusing to post scheduled announcement: target channel does not belong to guild"
        );
        let _ = db::announcements::mark_failed(
            &state.pool,
            row.id,
            "Target channel does not belong to this server",
        )
        .await;
        summary.failed += 1;
        return;
    }

    let msg = CreateMessage::new()
        .content(row.content.clone())
        .allowed_mentions(allowed_mentions_for_mode(&row.mention_mode));

    match ChannelId::new(channel_nz.get())
        .widen()
        .send_message(&handle.http, msg)
        .await
    {
        Ok(sent) => {
            if mark_posted_with_retry(&state.pool, row.id, sent.id.get()).await {
                info!(
                    guild_id,
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    message_id = sent.id.get(),
                    "Delivered scheduled announcement"
                );
            } else {
                error!(
                    guild_id,
                    scheduled_id = row.id,
                    message_id = sent.id.get(),
                    "Scheduled announcement posted to Discord but mark_posted failed after retries; keeping claim locked to prevent duplicate delivery"
                );
            }
            summary.posted += 1;
        }
        Err(err) => {
            if let Some(perm_reason) = classify_permanent_discord_error(&err) {
                warn!(
                    guild_id,
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    reason = %perm_reason,
                    "Permanent failure delivering scheduled announcement; marking failed"
                );
                let _ = db::announcements::mark_failed(&state.pool, row.id, &perm_reason).await;
                summary.failed += 1;
            } else if is_explicit_discord_rejection(&err) {
                match db::announcements::schedule_transient_retry_or_fail(
                    &state.pool,
                    row.id,
                    &err.to_string(),
                    Utc::now(),
                )
                .await
                {
                    Ok(ScheduledRetryOutcome::ExhaustedAndFailed) => {
                        warn!(
                            guild_id,
                            scheduled_id = row.id,
                            channel_id = channel_nz.get(),
                            error = %err,
                            "Scheduled announcement exhausted transient retry cap; marked permanently failed"
                        );
                        summary.failed += 1;
                    }
                    Ok(ScheduledRetryOutcome::ScheduledRetry {
                        retry_count,
                        next_retry_at,
                    }) => {
                        warn!(
                            guild_id,
                            scheduled_id = row.id,
                            channel_id = channel_nz.get(),
                            retry_count,
                            next_retry_at = %next_retry_at,
                            error = %err,
                            "Transient Discord rejection delivering scheduled announcement; scheduled backoff retry"
                        );
                        summary.transient_errors += 1;
                    }
                    Ok(ScheduledRetryOutcome::NotPending) => {}
                    Err(db_err) => {
                        warn!(
                            guild_id,
                            scheduled_id = row.id,
                            error = %db_err,
                            "Failed updating scheduled announcement retry state"
                        );
                        summary.transient_errors += 1;
                    }
                }
            } else {
                warn!(
                    guild_id,
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    error = %err,
                    "Uncertain network/timeout failure delivering scheduled announcement; keeping claim locked to prevent duplicate posts"
                );
                summary.transient_errors += 1;
            }
        }
    }
}

/// 1-minute background worker that delivers due scheduled announcements.
pub fn spawn_scheduled_messages_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping scheduled messages delivery task");
                    break;
                }
                _ = interval.tick() => {}
            }
            if state.discord_handle().await.is_none() {
                continue;
            }
            let gids = state.active_guild_ids().await;
            let state_ref = &state;
            stream::iter(gids)
                .for_each_concurrent(ANNOUNCEMENT_GUILD_CONCURRENCY, |gid| async move {
                    if state_ref.shutdown.is_cancelled() {
                        return;
                    }
                    let summary = run_scheduled_messages_sweep(state_ref, gid).await;
                    if summary.posted > 0 || summary.failed > 0 {
                        info!(
                            guild_id = gid,
                            posted = summary.posted,
                            failed = summary.failed,
                            transient = summary.transient_errors,
                            "Completed scheduled messages delivery sweep"
                        );
                    }
                })
                .await;
        }
    });
}

async fn unclaim_birthdays_with_retry(
    pool: &sqlx::PgPool,
    guild_id: u64,
    batch: &[u64],
    local_date: chrono::NaiveDate,
) -> bool {
    for attempt in 1..=3u8 {
        match db::profiles::unclaim_birthdays_for_announcement(pool, guild_id, batch, local_date)
            .await
        {
            Ok(_) => return true,
            Err(err) => {
                warn!(
                    guild_id,
                    count = batch.len(),
                    attempt,
                    error = %err,
                    "Failed to roll back unsent birthday announcement claims in PostgreSQL"
                );
                if attempt < 3 {
                    tokio::time::sleep(Duration::from_millis(250 * u64::from(attempt))).await;
                }
            }
        }
    }
    false
}

/// Atomically claim a batch of celebrants for `local_date` inside a brief DB-only transaction
/// serialized per guild via transaction-scoped `pg_advisory_xact_lock`.
/// Both the lock and the `PgPool` connection are released immediately on commit — strictly
/// BEFORE any Discord HTTP I/O — avoiding pool starvation, lock leaks, and PgBouncer breakage.
pub async fn claim_birthdays_batch_atomic(
    pool: &sqlx::PgPool,
    guild_id: u64,
    batch: &[u64],
    local_date: chrono::NaiveDate,
    settings: &db::announcements::ProfileBirthdaySettingsRow,
    force_now: bool,
) -> Result<Vec<u64>, sqlx::Error> {
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    let date_key = local_date.format("%Y-%m-%d").to_string();
    let ids_i64: Vec<i64> = batch.iter().map(|&id| id as i64).collect();
    let lock_key = guild_advisory_lock_key(ADVISORY_LOCK_TAG_BIRTHDAYS, guild_id);

    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key)
        .execute(&mut *tx)
        .await?;

    db::privacy::erasure::lock_member_privacy_batch(&mut tx, &ids_i64).await?;
    let scope = db::networks::resolve_privacy_scope_key_in_tx(&mut tx, guild_id).await?;

    // Do not deliver with the previous channel, template or clock if staff
    // changed the settings during the Discord membership checks.
    let still_enabled: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM profile_birthday_settings p
             WHERE p.guild_id = $1 AND p.birthday_announcements_enabled
               AND p.birthday_channel_id = $2 AND p.guild_timezone = $3
               AND p.birthday_announce_hour = $4 AND p.birthday_message_template = $5
               AND ($6 OR NOT EXISTS (
                   SELECT 1 FROM guild_settings WHERE guild_id = $1 AND rehearsal_mode
               ))
         )",
    )
    .bind(guild_id as i64)
    .bind(settings.birthday_channel_id)
    .bind(&settings.guild_timezone)
    .bind(settings.birthday_announce_hour)
    .bind(&settings.birthday_message_template)
    .bind(force_now)
    .fetch_one(&mut *tx)
    .await?;
    if !still_enabled {
        return Ok(Vec::new());
    }
    let eligible =
        db::profiles::birthday_candidates(&mut *tx, guild_id, &scope, local_date, Some(&ids_i64))
            .await?;
    let eligible_ids: Vec<i64> = eligible
        .into_iter()
        .map(|profile| profile.user_id)
        .collect();

    let inserted_ids: Vec<i64> = sqlx::query_scalar(
        r#"
        INSERT INTO birthday_announcement_log (guild_id, user_id, announced_date)
        SELECT $1, u.uid, $2
        FROM UNNEST($3::bigint[]) WITH ORDINALITY AS u(uid, ord)
        ORDER BY u.ord
        ON CONFLICT (guild_id, user_id, announced_date) DO NOTHING
        RETURNING user_id
        "#,
    )
    .bind(guild_id as i64)
    .bind(&date_key)
    .bind(&eligible_ids)
    .fetch_all(&mut *tx)
    .await?;

    tx.commit().await?;

    let mut inserted_set: std::collections::HashSet<u64> = inserted_ids
        .into_iter()
        .filter_map(|id| from_db_id(id).map(|nz| nz.get()))
        .collect();
    Ok(batch
        .iter()
        .copied()
        .filter(|uid| inserted_set.remove(uid))
        .collect())
}

/// Run the timezone-aware birthday announcement check for today in `guild_id`.
/// When `force_now` is `false`, respects `birthday_announce_hour` in the guild's configured timezone.
/// Cross-replica coordination happens strictly inside a brief DB-only claim transaction
/// (`pg_advisory_xact_lock` + `INSERT ... ON CONFLICT DO NOTHING`), releasing both the lock and
/// `PgPool` connection before any Discord HTTP I/O.
pub async fn run_birthday_announcements_sweep(
    state: &AppState,
    guild_id: u64,
    force_now: bool,
) -> Result<BirthdaySweepSummary, String> {
    let gid = guild_id;
    if !state.is_guild_allowed(gid) {
        return Ok(BirthdaySweepSummary {
            skipped_reason: Some("Server is not enabled for this bot.".to_string()),
            ..Default::default()
        });
    }
    let Some(handle) = state.discord_handle().await else {
        return Err("Discord bot is currently offline.".to_string());
    };

    let lock = state.birthday_announce_lock_for(gid);
    let _guard = lock.lock().await;

    let settings = db::announcements::get_settings(&state.pool, gid)
        .await
        .map_err(|e| e.to_string())?;
    let local_clock = db::announcements::resolve_local_wall_clock(
        &state.pool,
        &settings.guild_timezone,
        Utc::now(),
    )
    .await
    .map_err(|e| format!("Failed to resolve guild timezone clock: {e}"))?;
    let local_date = local_clock.date;
    let local_date_str = local_date.format("%Y-%m-%d").to_string();

    let mut summary = BirthdaySweepSummary {
        local_date: local_date_str,
        timezone: local_clock.timezone.clone(),
        eligible_count: 0,
        announced_count: 0,
        skipped_reason: None,
    };

    if !settings.birthday_announcements_enabled {
        summary.skipped_reason = Some("Birthday announcements are disabled.".to_string());
        return Ok(summary);
    }

    let Some(channel_id) = settings.birthday_channel_id.and_then(from_db_id) else {
        summary.skipped_reason =
            Some("No birthday announcement channel is configured.".to_string());
        return Ok(summary);
    };

    if !force_now && i64::from(local_clock.hour) < settings.birthday_announce_hour {
        summary.skipped_reason = Some(format!(
            "Waiting until {:02}:00 {} (currently {:02}:{:02}).",
            settings.birthday_announce_hour,
            local_clock.timezone,
            local_clock.hour,
            local_clock.minute
        ));
        return Ok(summary);
    }

    // Read cached member snapshot. If member cache has drifted >5 below `member_count`
    // (or is still syncing), log a warning and verify the handful of today's unannounced
    // birthday candidates via targeted Discord REST `guild_id.member(...)` lookups instead
    // of silently skipping the guild all day.
    let bot_user_id = handle.cache.current_user().id;
    let Some((guild_member_ids, cached_total, reported_total, bot_cached)) =
        handle.cache.guild(GuildId::new(gid)).map(|g| {
            let ids: std::collections::HashSet<u64> = g
                .members
                .iter()
                .filter(|m| !m.user.bot())
                .map(|m| m.user.id.get())
                .collect();
            (
                ids,
                g.members.len() as u64,
                u64::from(g.member_count.get()),
                g.members.contains_key(&bot_user_id),
            )
        })
    else {
        summary.skipped_reason =
            Some("Waiting for Discord server cache to finish loading.".to_string());
        return Ok(summary);
    };

    // Defense-in-depth guild channel ownership verification before posting.
    if !crate::bot::channel_belongs_to_guild(&handle.cache, gid, channel_id.get()) {
        warn!(
            guild_id = gid,
            channel_id = channel_id.get(),
            "Refusing to post birthday announcement: channel does not belong to guild"
        );
        return Err("Configured birthday channel does not belong to this server.".to_string());
    }

    // `find_unannounced_birthdays_for_date` already filters out `birthday_announcements`
    // processing restrictions in SQL for `gcfg.privacy_scope_key`.
    let gcfg = db::guilds::load_resolved_guild_config(&state.pool, &state.config, gid)
        .await
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Could not verify birthday privacy scope");
            "Could not verify this server's privacy settings. Please try again.".to_owned()
        })?;
    let candidates = db::profiles::find_unannounced_birthdays_for_date(
        &state.pool,
        gid,
        &gcfg.privacy_scope_key,
        local_date,
    )
    .await
    .map_err(|e| e.to_string())?;

    if gcfg.rehearsal_mode && !force_now {
        let celebrants: Vec<u64> = candidates
            .into_iter()
            .filter_map(|p| from_db_id(p.user_id).map(|nz| nz.get()))
            .filter(|uid| guild_member_ids.contains(uid))
            .collect();
        summary.eligible_count = celebrants.len();
        summary.skipped_reason =
            Some("Rehearsal Mode is active (automatic birthday announcements paused).".to_string());
        if !celebrants.is_empty() {
            let ch = channel_label(&handle.cache, GuildId::new(gid), channel_id.get());
            let word = if celebrants.len() == 1 {
                "birthday"
            } else {
                "birthdays"
            };
            let payload = crate::bot::rehearsal::ShadowEventPayload::new(
                gid,
                "birthday_announcement",
                crate::bot::rehearsal::SEVERITY_ACTION,
                format!(
                    "Would announce {} community {word} in {ch}",
                    celebrants.len()
                ),
            )
            .channel(Some(channel_id.get()))
            .planned_actions(vec![format!(
                "Post daily birthday card for {} celebrant(s) in {ch}",
                celebrants.len()
            )])
            .blocked_reason(
                "Rehearsal Mode active: zero Discord messages posted; birthday claims not burned.",
            );
            crate::bot::rehearsal::record_shadow_event_with_debounce(
                state,
                &payload,
                Duration::from_secs(1_800),
            )
            .await;
            info!(
                guild_id = gid,
                eligible = celebrants.len(),
                "Rehearsal Mode: suppressed automatic daily birthday announcement (zero rows claimed)"
            );
        }
        return Ok(summary);
    }

    let cache_drifted = guild_member_ids.is_empty()
        || !bot_cached
        || cached_total.saturating_add(5) < reported_total;
    if cache_drifted {
        warn!(
            guild_id = gid,
            cached_total,
            reported_total,
            bot_cached,
            candidates = candidates.len(),
            "Discord member cache drifted below reported member_count during birthday sweep; using targeted REST verification for uncached birthday candidates"
        );
    }

    let mut celebrants: Vec<u64> = Vec::new();
    let mut had_transient_member_lookup_err = false;
    for p in candidates {
        let Some(uid) = from_db_id(p.user_id).map(|nz| nz.get()) else {
            continue;
        };
        if guild_member_ids.contains(&uid) {
            celebrants.push(uid);
            continue;
        }
        if cache_drifted || force_now {
            match GuildId::new(gid)
                .member(&handle.http, UserId::new(uid))
                .await
            {
                Ok(member) if !member.user.bot() => {
                    celebrants.push(uid);
                }
                Ok(_) => {}
                Err(serenity::Error::Http(http_err))
                    if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) => {}
                Err(err) => {
                    had_transient_member_lookup_err = true;
                    warn!(
                        guild_id = gid,
                        user_id = uid,
                        error = %err,
                        "Transient Discord REST error verifying uncached birthday candidate; will retry on next sweep"
                    );
                }
            }
        }
    }

    summary.eligible_count = celebrants.len();
    if celebrants.is_empty() {
        if had_transient_member_lookup_err {
            summary.skipped_reason = Some(
                "Could not verify uncached birthday candidates via Discord REST; will retry."
                    .to_string(),
            );
            return Ok(summary);
        }
        let _ = db::jobs::record_run(&state.pool, gid, JOB_BIRTHDAY_ANNOUNCEMENTS).await;
        return Ok(summary);
    }

    let template = if settings.birthday_message_template.trim().is_empty() {
        DEFAULT_BIRTHDAY_TEMPLATE
    } else {
        settings.birthday_message_template.as_str()
    };
    let date_pretty = format!("{} {}", month_name(local_date.month()), local_date.day());

    let batches = chunk_birthday_celebrants(template, &celebrants);
    let total_batches = batches.len();

    for (batch_idx, batch) in batches.iter().enumerate() {
        // Atomically claim this batch in `birthday_announcement_log` BEFORE posting to Discord.
        // If PostgreSQL is unavailable we abort without posting (zero duplicate posts); if
        // Discord delivery fails we release the claim so the next sweep retries cleanly.
        let claimed_batch = claim_birthdays_batch_atomic(&state.pool, gid, batch, local_date, &settings, force_now)
            .await
            .map_err(|err| {
                warn!(guild_id = gid, error = %err, "Failed to verify and claim birthday announcements");
                "Could not verify birthday eligibility. Please try again.".to_owned()
            })?;
        if claimed_batch.len() != batch.len() {
            summary.eligible_count -= batch.len() - claimed_batch.len();
            summary.skipped_reason = Some("Some birthdays were skipped after rechecking settings, member preferences and previous announcements.".into());
        }
        if claimed_batch.is_empty() {
            continue;
        }

        let mentions_str = claimed_batch
            .iter()
            .map(|uid| format!("<@{uid}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let rendered = render_birthday_body(template, &mentions_str);
        let heading = if total_batches > 1 {
            format!(
                "## 🎂 Community Birthdays · {date_pretty} ({}/{total_batches})",
                batch_idx + 1
            )
        } else {
            format!("## 🎂 Community Birthdays · {date_pretty}")
        };
        let card = vec![container(
            Color::GOLD,
            vec![
                text(heading),
                divider(),
                text(safe_v2_text(&rendered, 3_400)),
                text(
                    "-# Manage your birthday or opt out anytime with `/profile` or `/privacy opt-out`.",
                ),
            ],
        )];
        let user_ids: Vec<UserId> = claimed_batch.iter().copied().map(UserId::new).collect();
        let mentions = CreateAllowedMentions::new().users(user_ids);

        // Retry up to 3 times ONLY on explicit transient Discord rejections (HTTP 429/408/5xx).
        // On uncertain network/TCP timeouts, STOP immediately and NEVER unclaim so we preserve
        // at-most-once delivery and never post duplicate birthday announcements.
        let mut posted = false;
        let mut last_err = String::new();
        let mut shutdown_interrupted = false;
        let mut sent_any_attempt = false;
        let mut explicit_discord_rejection = false;
        let mut uncertain_delivery = false;
        for attempt in 1..=3u8 {
            if state.shutdown.is_cancelled() {
                warn!("Birthday announcement retry interrupted by shutdown signal");
                shutdown_interrupted = true;
                break;
            }
            sent_any_attempt = true;
            let payload = v2_channel_message(card.clone(), mentions.clone());
            match ChannelId::new(channel_id.get())
                .widen()
                .send_message(&handle.http, payload)
                .await
            {
                Ok(_) => {
                    posted = true;
                    break;
                }
                Err(err) => {
                    last_err = err.to_string();
                    if classify_permanent_discord_error(&err).is_some() {
                        explicit_discord_rejection = true;
                        warn!(
                            guild_id = gid,
                            channel_id = channel_id.get(),
                            attempt,
                            error = %err,
                            "Permanent pre-delivery rejection posting daily birthday announcement"
                        );
                        break;
                    }
                    if is_explicit_discord_rejection(&err) {
                        explicit_discord_rejection = true;
                        if attempt == 3 {
                            warn!(
                                guild_id = gid,
                                channel_id = channel_id.get(),
                                attempt,
                                error = %err,
                                "Transient Discord rejection posting daily birthday announcement after 3 attempts"
                            );
                            break;
                        }
                    } else {
                        uncertain_delivery = true;
                        error!(
                            guild_id = gid,
                            channel_id = channel_id.get(),
                            attempt,
                            error = %err,
                            "Uncertain network/timeout failure posting daily birthday announcement; keeping claim locked to prevent duplicate posts"
                        );
                        break;
                    }
                    let delay = Duration::from_secs(2u64 * u64::from(attempt));
                    tokio::select! {
                        _ = state.shutdown.cancelled() => {
                            warn!("Birthday announcement retry sleep cancelled by shutdown");
                            shutdown_interrupted = true;
                            break;
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }

        if !posted {
            if should_unclaim_birthday_batch(
                explicit_discord_rejection,
                uncertain_delivery,
                sent_any_attempt,
            ) {
                if !unclaim_birthdays_with_retry(&state.pool, gid, &claimed_batch, local_date).await
                {
                    error!(
                        guild_id = gid,
                        batch_size = claimed_batch.len(),
                        date = %summary.local_date,
                        "Discord birthday post failed and claim rollback also failed after retries"
                    );
                }
            } else {
                warn!(
                    guild_id = gid,
                    batch_size = claimed_batch.len(),
                    date = %summary.local_date,
                    "Preserving birthday announcement claim after uncertain delivery failure to prevent duplicate announcements"
                );
            }
            if shutdown_interrupted {
                summary.skipped_reason = Some("Interrupted by shutdown.".to_string());
                return Ok(summary);
            }
            return Err(format!(
                "Could not send birthday message to Discord: {last_err}"
            ));
        }

        summary.announced_count += claimed_batch.len();
    }

    let _ = db::jobs::record_run(&state.pool, gid, JOB_BIRTHDAY_ANNOUNCEMENTS).await;
    info!(
        guild_id = gid,
        date = %summary.local_date,
        timezone = %summary.timezone,
        announced = summary.announced_count,
        "Posted daily community birthday announcement"
    );
    Ok(summary)
}

fn month_name(m: u32) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        12 => "December",
        _ => "Month",
    }
}

/// 15-minute background worker that posts daily birthday announcements once the guild's
/// configured local hour is reached (idempotent per user per local calendar date).
pub fn spawn_birthday_announcements_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(900));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily birthday announcements task");
                    break;
                }
                _ = interval.tick() => {}
            }
            if state.discord_handle().await.is_none() {
                continue;
            }
            let gids = state.active_guild_ids().await;
            let state_ref = &state;
            stream::iter(gids)
                .for_each_concurrent(ANNOUNCEMENT_GUILD_CONCURRENCY, |gid| async move {
                    if state_ref.shutdown.is_cancelled() {
                        return;
                    }
                    match run_birthday_announcements_sweep(state_ref, gid, false).await {
                        Ok(summary) => {
                            if let Some(reason) = summary.skipped_reason.as_deref()
                                && reason != "Birthday announcements are disabled."
                                && !reason.starts_with("Waiting until ")
                                && !reason.starts_with("Rehearsal Mode")
                            {
                                warn!(
                                    guild_id = gid,
                                    reason, "Birthday announcement sweep skipped on scheduled tick"
                                );
                            }
                        }
                        Err(err) => {
                            warn!(
                                guild_id = gid,
                                error = %err,
                                "Birthday announcement sweep failed; will retry on next tick"
                            );
                        }
                    }
                })
                .await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birthday_chunking_caps_mentions_and_avoids_mid_mention_truncation() {
        let ids: Vec<u64> = (100_000_000_000_000_001u64..=100_000_000_000_000_125u64).collect();
        let batches = chunk_birthday_celebrants(DEFAULT_BIRTHDAY_TEMPLATE, &ids);
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].len(), 50);
        assert_eq!(batches[1].len(), 50);
        assert_eq!(batches[2].len(), 25);

        let long_template = format!("{} {{mentions}}", "x".repeat(3_200));
        let long_batches = chunk_birthday_celebrants(&long_template, &ids[..20]);
        assert!(long_batches.len() > 1);
        for batch in &long_batches {
            let mentions = batch
                .iter()
                .map(|uid| format!("<@{uid}>"))
                .collect::<Vec<_>>()
                .join(", ");
            assert!(
                render_birthday_body(&long_template, &mentions)
                    .chars()
                    .count()
                    <= MAX_BIRTHDAY_BODY_CHARS
            );
        }
        assert_eq!(
            long_batches.iter().map(Vec::len).sum::<usize>(),
            20,
            "every celebrant must appear in exactly one batch"
        );
    }
}
