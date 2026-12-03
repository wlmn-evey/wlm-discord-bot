mod profile_cmd;

use std::time::Duration;

use chrono::{Datelike, Utc};
use poise::serenity_prelude as serenity;
use serde::Serialize;
use serenity::{ChannelId, Color, CreateAllowedMentions, CreateMessage, GuildId, UserId};
use tracing::{info, warn};

use crate::bot::ui::{container, divider, safe_v2_text, text, v2_channel_message};
use crate::db;
use crate::db::announcements::{DEFAULT_BIRTHDAY_TEMPLATE, ScheduledMessageRow};
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

pub use profile_cmd::profile;

pub const JOB_SCHEDULED_MESSAGES: &str = "scheduled_messages";
pub const JOB_BIRTHDAY_ANNOUNCEMENTS: &str = "birthday_announcements";

const ADVISORY_LOCK_SCHEDULED_MESSAGES: i64 = 7_814_001;
const ADVISORY_LOCK_BIRTHDAYS: i64 = 7_814_002;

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

/// Classify a Discord send error: returns `Some(permanent_reason)` if retrying cannot succeed
/// (e.g., deleted channel `10003`, missing access `50001`, missing permissions `50013`),
/// or `None` if transient (rate limit, 5xx, network timeout).
fn classify_permanent_discord_error(err: &serenity::Error) -> Option<String> {
    if let serenity::Error::Http(serenity::HttpError::UnsuccessfulRequest(resp)) = err {
        let code = resp.error.code.0;
        return match code {
            10003 => Some("Channel not found (Discord error 10003)".to_string()),
            50001 => Some("Missing access to channel (Discord error 50001)".to_string()),
            50013 => Some("Missing Send Messages permission (Discord error 50013)".to_string()),
            50006 => Some("Cannot send an empty message (Discord error 50006)".to_string()),
            50035 => Some(format!(
                "Invalid message payload (Discord error 50035): {}",
                resp.error.message
            )),
            _ if resp.status_code == serenity::http::StatusCode::NOT_FOUND => {
                Some(format!("Channel not found (HTTP 404, code {code})"))
            }
            _ if resp.status_code == serenity::http::StatusCode::FORBIDDEN => {
                Some(format!("Missing permissions (HTTP 403, code {code})"))
            }
            _ => None,
        };
    }
    None
}

async fn try_advisory_lock(
    pool: &sqlx::PgPool,
    lock_key: i64,
) -> Option<sqlx::pool::PoolConnection<sqlx::Postgres>> {
    let mut conn = pool.acquire().await.ok()?;
    let acquired: (bool,) = sqlx::query_as("SELECT pg_try_advisory_lock($1)")
        .bind(lock_key)
        .fetch_one(&mut *conn)
        .await
        .ok()?;
    if acquired.0 { Some(conn) } else { None }
}

async fn release_advisory_lock(
    mut conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
    lock_key: i64,
) {
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut *conn)
        .await;
}

/// Process all due pending scheduled messages for `guild_id`.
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

    let _guard = state.scheduled_messages_lock.lock().await;
    let Some(lock_conn) = try_advisory_lock(&state.pool, ADVISORY_LOCK_SCHEDULED_MESSAGES).await
    else {
        return summary;
    };

    async {
        let settings = match db::announcements::get_settings(&state.pool, gid).await {
            Ok(s) => s,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load announcement settings");
                return;
            }
        };
        if !settings.scheduled_announcements_enabled {
            return;
        }

        let due = match db::announcements::find_pending_due(&state.pool, gid, Utc::now(), 25).await
        {
            Ok(rows) => rows,
            Err(err) => {
                warn!(guild_id = gid, error = %err, "Failed to load due scheduled messages");
                return;
            }
        };
        summary.checked = due.len() as u64;

        for row in due {
            if state.shutdown.is_cancelled() {
                break;
            }
            deliver_single_scheduled_message(state, &handle.http, &row, &mut summary).await;
        }

        let _ = db::jobs::record_run(&state.pool, gid, JOB_SCHEDULED_MESSAGES).await;
    }
    .await;

    release_advisory_lock(lock_conn, ADVISORY_LOCK_SCHEDULED_MESSAGES).await;
    summary
}

async fn deliver_single_scheduled_message(
    state: &AppState,
    http: &serenity::Http,
    row: &ScheduledMessageRow,
    summary: &mut ScheduledSweepSummary,
) {
    let Some(channel_nz) = from_db_id(row.channel_id) else {
        let _ = db::announcements::mark_failed(&state.pool, row.id, "Invalid channel ID").await;
        summary.failed += 1;
        return;
    };

    let msg = CreateMessage::new()
        .content(row.content.clone())
        .allowed_mentions(allowed_mentions_for_mode(&row.mention_mode));

    match ChannelId::new(channel_nz.get())
        .widen()
        .send_message(http, msg)
        .await
    {
        Ok(sent) => {
            if let Err(err) =
                db::announcements::mark_posted(&state.pool, row.id, Some(sent.id.get())).await
            {
                warn!(
                    scheduled_id = row.id,
                    message_id = sent.id.get(),
                    error = %err,
                    "Posted scheduled message to Discord, but failed to record posted_at"
                );
            } else {
                info!(
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    message_id = sent.id.get(),
                    "Delivered scheduled announcement"
                );
                summary.posted += 1;
            }
        }
        Err(err) => {
            if let Some(perm_reason) = classify_permanent_discord_error(&err) {
                warn!(
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    reason = %perm_reason,
                    "Permanent failure delivering scheduled announcement; marking failed"
                );
                let _ = db::announcements::mark_failed(&state.pool, row.id, &perm_reason).await;
                summary.failed += 1;
            } else {
                warn!(
                    scheduled_id = row.id,
                    channel_id = channel_nz.get(),
                    error = %err,
                    "Transient failure delivering scheduled announcement; will retry on next sweep"
                );
                summary.transient_errors += 1;
            }
        }
    }
}

/// 1-minute background worker that delivers due scheduled announcements.
pub fn spawn_scheduled_messages_task(state: AppState) {
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(60));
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
            for gid in state.active_guild_ids().await {
                if state.shutdown.is_cancelled() {
                    break;
                }
                let summary = run_scheduled_messages_sweep(&state, gid).await;
                if summary.posted > 0 || summary.failed > 0 {
                    info!(
                        guild_id = gid,
                        posted = summary.posted,
                        failed = summary.failed,
                        transient = summary.transient_errors,
                        "Completed scheduled messages delivery sweep"
                    );
                }
            }
        }
    });
}

/// Run the timezone-aware birthday announcement check for today in `guild_id`.
/// When `force_now` is `false`, respects `birthday_announce_hour` in the guild's configured timezone.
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

    let _guard = state.birthday_announce_lock.lock().await;
    let Some(lock_conn) = try_advisory_lock(&state.pool, ADVISORY_LOCK_BIRTHDAYS).await else {
        return Ok(BirthdaySweepSummary {
            skipped_reason: Some("Another birthday sweep is already running.".to_string()),
            ..Default::default()
        });
    };

    let outcome = async {
        let settings = db::announcements::get_settings(&state.pool, gid)
            .await
            .map_err(|e| e.to_string())?;
        let local_clock = db::announcements::resolve_local_wall_clock(
            &state.pool,
            &settings.guild_timezone,
            Utc::now(),
        )
        .await;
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

        let candidates =
            db::profiles::find_unannounced_birthdays_for_date(&state.pool, gid, local_date)
                .await
                .map_err(|e| e.to_string())?;

        // Filter to members currently in the guild (never ping departed members).
        let guild_member_ids: Option<std::collections::HashSet<u64>> =
            handle.cache.guild(GuildId::new(gid)).map(|g| {
                g.members
                    .iter()
                    .filter(|m| !m.user.bot())
                    .map(|m| m.user.id.get())
                    .collect()
            });

        let mut celebrants: Vec<u64> = Vec::new();
        for p in candidates {
            let Some(uid) = from_db_id(p.user_id).map(|nz| nz.get()) else {
                continue;
            };
            if !guild_member_ids
                .as_ref()
                .is_none_or(|members| members.contains(&uid))
            {
                continue;
            }
            if state
                .is_privacy_restricted(gid, uid, "birthday_announcements")
                .await
            {
                continue;
            }
            celebrants.push(uid);
        }

        summary.eligible_count = celebrants.len();
        if celebrants.is_empty() {
            let _ = db::jobs::record_run(&state.pool, gid, JOB_BIRTHDAY_ANNOUNCEMENTS).await;
            return Ok(summary);
        }

        let mentions_str = celebrants
            .iter()
            .map(|uid| format!("<@{uid}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let template = if settings.birthday_message_template.trim().is_empty() {
            DEFAULT_BIRTHDAY_TEMPLATE
        } else {
            settings.birthday_message_template.as_str()
        };
        let rendered = if template.contains("{mentions}") {
            template.replace("{mentions}", &mentions_str)
        } else {
            format!("{template}\n\n{mentions_str}")
        };
        let date_pretty = format!(
            "{} {}",
            month_name(local_date.month()),
            local_date.day()
        );
        let card = vec![container(
            Color::GOLD,
            vec![
                text(format!("## 🎂 Community Birthdays · {date_pretty}")),
                divider(),
                text(safe_v2_text(&rendered, 3_400)),
                text(
                    "-# Manage your birthday or opt out anytime with `/profile` or `/privacy opt-out`.",
                ),
            ],
        )];
        let user_ids: Vec<UserId> = celebrants.iter().copied().map(UserId::new).collect();
        let mentions = CreateAllowedMentions::new().users(user_ids);

        // Retry up to 3 times with cancellable 2s/4s backoff (respecting shutdown signal).
        let mut posted = false;
        let mut last_err = String::new();
        for attempt in 1..=3u8 {
            if state.shutdown.is_cancelled() {
                warn!("Birthday announcement retry interrupted by shutdown signal");
                summary.skipped_reason = Some("Interrupted by shutdown.".to_string());
                return Ok(summary);
            }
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
                    if classify_permanent_discord_error(&err).is_some() || attempt == 3 {
                        warn!(
                            channel_id = channel_id.get(),
                            attempt,
                            error = %err,
                            "Failed to post daily birthday announcement"
                        );
                        break;
                    }
                    let delay = Duration::from_secs(2u64 * u64::from(attempt));
                    tokio::select! {
                        _ = state.shutdown.cancelled() => {
                            warn!("Birthday announcement retry sleep cancelled by shutdown");
                            summary.skipped_reason = Some("Interrupted by shutdown.".to_string());
                            return Ok(summary);
                        }
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
            }
        }

        if !posted {
            return Err(format!("Could not send birthday message to Discord: {last_err}"));
        }

        let _ =
            db::profiles::record_birthdays_announced(&state.pool, gid, &celebrants, local_date)
                .await;
        let _ = db::jobs::record_run(&state.pool, gid, JOB_BIRTHDAY_ANNOUNCEMENTS).await;
        summary.announced_count = celebrants.len();
        info!(
            guild_id = gid,
            date = %summary.local_date,
            timezone = %summary.timezone,
            announced = summary.announced_count,
            "Posted daily community birthday announcement"
        );
        Ok(summary)
    }
    .await;

    release_advisory_lock(lock_conn, ADVISORY_LOCK_BIRTHDAYS).await;
    outcome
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
    tokio::spawn(async move {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(45)) => {}
        }
        let mut interval = tokio::time::interval(Duration::from_secs(900));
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
            for gid in state.active_guild_ids().await {
                if state.shutdown.is_cancelled() {
                    break;
                }
                if let Err(err) = run_birthday_announcements_sweep(&state, gid, false).await {
                    warn!(
                        guild_id = gid,
                        error = %err,
                        "Birthday announcement sweep failed; will retry on next tick"
                    );
                }
            }
        }
    });
}
