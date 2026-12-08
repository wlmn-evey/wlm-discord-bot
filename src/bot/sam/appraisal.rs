use std::collections::HashSet;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use futures_util::stream::{self, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    Cache, ChannelId, ChannelType, GetMessages, GuildId, Http, MessageType, Permissions, RoleId,
};
use thiserror::Error;
use tracing::{error, info, warn};

use crate::db;
use crate::db::sam::{DEFAULT_HISTORY_RETENTION_DAYS, SamChannelReport, UpsertSamReport};
use crate::state::AppState;

const JOB_DAILY_SAM: &str = "daily_sam_appraisal";
const SAM_CHANNEL_PACING_DELAY: Duration = Duration::from_millis(125);

#[derive(Debug, Error)]
pub enum SamError {
    #[error("A SAM appraisal is already running.")]
    AlreadyRunning,
    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

#[derive(Debug, Clone)]
pub struct ChannelScoreInputs {
    pub has_topic: bool,
    pub has_pinned_messages: bool,
    pub naming_convention_ok: bool,
    pub permissions_ok: bool,
    pub message_count_14d: i64,
}

#[derive(Debug, Clone)]
pub struct SamAppraisalOutcome {
    pub reports: Vec<SamChannelReport>,
    pub run_id: i64,
}

/// Pure channel health scoring formula matching the WLM SAM rubric (0..=100).
pub fn compute_health_score(inputs: &ChannelScoreInputs) -> (i64, bool) {
    let mut score: i64 = 100;

    if !inputs.has_topic {
        score -= 10;
    }
    if !inputs.has_pinned_messages {
        score -= 5;
    }
    if !inputs.naming_convention_ok {
        score -= 5;
    }
    if !inputs.permissions_ok {
        score -= 20;
    }

    let is_underutilized = inputs.message_count_14d < 10;
    if is_underutilized {
        score -= 15;
    }

    (score.max(0), is_underutilized)
}

#[derive(Debug, Clone)]
struct ChannelSnapshot {
    id: ChannelId,
    name: String,
    category_name: String,
    has_topic: bool,
    permissions_ok: bool,
}

/// Appraise every bot-accessible, non-excluded text/news channel in `guild_id`,
/// persist current scores and a historical snapshot run in PostgreSQL (with automatic 180-day
/// retention pruning), and preserve existing reports for transiently unreachable channels.
/// Manual runs (`is_scheduled = false`) do NOT update `JOB_DAILY_SAM` so running `/sam-update`
/// never starves automated daily/weekly digests.
pub async fn run_sam_appraisal(
    http: &Http,
    cache: &Cache,
    state: &AppState,
    guild_id: GuildId,
    triggered_by: &str,
) -> Result<SamAppraisalOutcome, SamError> {
    run_sam_appraisal_with_mode(http, cache, state, guild_id, triggered_by, false).await
}

/// Core SAM appraisal runner with explicit `is_scheduled` flag controlling whether
/// `JOB_DAILY_SAM` is recorded in `scheduled_job_runs`.
pub async fn run_sam_appraisal_with_mode(
    http: &Http,
    cache: &Cache,
    state: &AppState,
    guild_id: GuildId,
    triggered_by: &str,
    is_scheduled: bool,
) -> Result<SamAppraisalOutcome, SamError> {
    let guild_id_raw = guild_id.get();
    let sam_lock = state.sam_lock_for(guild_id_raw);
    let _guard = sam_lock.try_lock().map_err(|_| SamError::AlreadyRunning)?;

    let everyone_role = RoleId::new(guild_id_raw);
    let bot_user_id = cache.current_user().id;

    let gcfg = state.guild_config(guild_id_raw).await;
    // Propagate DB errors instead of silently defaulting to empty exclusion lists!
    let settings = db::settings::get_guild_settings(&state.pool, guild_id_raw)
        .await
        .map_err(|e| SamError::Other(e.into()))?;
    let excluded_channels: HashSet<u64> = settings
        .as_ref()
        .map(|s| s.excluded_sam_channels())
        .unwrap_or_default();
    let excluded_categories: HashSet<u64> = settings
        .as_ref()
        .map(|s| s.excluded_sam_categories())
        .unwrap_or_default();

    let member_role = gcfg.approval_member_role_id.map(RoleId::new);

    let snapshots: Vec<ChannelSnapshot> = cache
        .guild(guild_id)
        .map(|guild| {
            let bot_member = guild.members.get(&bot_user_id);
            let mut list: Vec<ChannelSnapshot> = guild
                .viewable_channels
                .iter()
                .filter(|c| matches!(c.base.kind, ChannelType::Text | ChannelType::News))
                .filter(|c| !excluded_channels.contains(&c.id.get()))
                .filter(|c| {
                    c.parent_id
                        .is_none_or(|pid| !excluded_categories.contains(&pid.get()))
                })
                .filter(|c| match bot_member {
                    Some(bm) => {
                        let perms = guild.user_permissions_in(*c, bm);
                        perms
                            .contains(Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY)
                    }
                    None => true,
                })
                .map(|c| {
                    let category_name = c
                        .parent_id
                        .and_then(|pid| {
                            guild
                                .viewable_channels
                                .get(&pid)
                                .map(|cat| cat.base.name.to_string())
                        })
                        .unwrap_or_else(|| "Uncategorized".to_string());

                    let has_topic = c
                        .topic
                        .as_deref()
                        .map(|t| !t.trim().is_empty())
                        .unwrap_or(false);

                    let everyone_deny = c
                        .permission_overwrites
                        .iter()
                        .find(|ow| {
                            ow.kind == serenity::PermissionOverwriteType::Role(everyone_role)
                        })
                        .map(|ow| ow.deny);
                    let is_announcement =
                        is_announcement_or_readonly_channel(c.base.kind, everyone_deny);
                    let permissions_ok = if is_announcement {
                        announcement_channel_locked(c, everyone_role, member_role, &guild)
                    } else {
                        true
                    };

                    ChannelSnapshot {
                        id: c.id,
                        name: c.base.name.to_string(),
                        category_name,
                        has_topic,
                        permissions_ok,
                    }
                })
                .collect();
            list.sort_by_key(|c| c.name.to_lowercase());
            list
        })
        .ok_or_else(|| {
            SamError::Other(anyhow::anyhow!(
                "Guild {guild_id_raw} is not currently cached"
            ))
        })?;

    let fourteen_days_ago = Utc::now() - ChronoDuration::days(14);
    let mut active_ids = Vec::with_capacity(snapshots.len());
    let mut pending_upserts = Vec::with_capacity(snapshots.len());

    for (idx, snap) in snapshots.into_iter().enumerate() {
        if state.shutdown.is_cancelled() {
            return Err(SamError::Other(anyhow::anyhow!(
                "Shutdown requested during SAM appraisal"
            )));
        }
        // Pace Discord REST history/pins bursts across channels (`PERF-10`) while staying
        // immediately responsive to graceful shutdown.
        if idx > 0 {
            tokio::select! {
                biased;
                _ = state.shutdown.cancelled() => {
                    return Err(SamError::Other(anyhow::anyhow!(
                        "Shutdown requested during SAM appraisal"
                    )));
                }
                _ = tokio::time::sleep(SAM_CHANNEL_PACING_DELAY) => {}
            }
        }
        // Keep the channel ID in `active_ids` on transient Discord 429/5xx errors so
        // stale pruning never wipes a valid channel's report.
        match snap
            .id
            .widen()
            .messages(http, GetMessages::new().limit(100))
            .await
        {
            Ok(messages) => {
                active_ids.push(snap.id.get());

                let has_pinned_messages = match snap.id.widen().pins(http, None, Some(1)).await {
                    Ok(pins) => !pins.items.is_empty(),
                    Err(err) => {
                        warn!(channel = %snap.name, error = %err, "Could not fetch pins for channel");
                        false
                    }
                };

                let last_message_at = messages.first().map(|m| m.timestamp.to_rfc3339());
                let fourteen_days_ago_unix = fourteen_days_ago.timestamp();
                let message_count_14d = messages
                    .iter()
                    .filter(|m| {
                        !m.author.bot()
                            && matches!(m.kind, MessageType::Regular | MessageType::InlineReply)
                            && m.timestamp.unix_timestamp() > fourteen_days_ago_unix
                    })
                    .count() as i64;

                let naming_convention_ok = is_valid_channel_name(&snap.name);

                let (health_score, is_underutilized) = compute_health_score(&ChannelScoreInputs {
                    has_topic: snap.has_topic,
                    has_pinned_messages,
                    naming_convention_ok,
                    permissions_ok: snap.permissions_ok,
                    message_count_14d,
                });

                pending_upserts.push(UpsertSamReport {
                    channel_id: snap.id.get(),
                    guild_id: guild_id_raw,
                    channel_name: snap.name,
                    category_name: snap.category_name,
                    has_topic: snap.has_topic,
                    has_pinned_messages,
                    naming_convention_ok,
                    permissions_ok: snap.permissions_ok,
                    last_message_at,
                    message_count_14d,
                    is_underutilized,
                    health_score,
                    updated_at: Utc::now().to_rfc3339(),
                });
            }
            Err(serenity::Error::Http(http_err))
                if matches!(
                    http_err.status_code(),
                    Some(
                        serenity::http::StatusCode::FORBIDDEN
                            | serenity::http::StatusCode::NOT_FOUND
                    )
                ) =>
            {
                warn!(channel = %snap.name, status = ?http_err.status_code(), "Skipping inaccessible/deleted channel during SAM appraisal");
            }
            Err(err) => {
                // Transient failure: preserve existing DB report rather than deleting it.
                active_ids.push(snap.id.get());
                warn!(channel = %snap.name, error = %err, "Transient error reading channel during SAM appraisal; preserving existing report");
            }
        }
    }

    // Commit current channel upserts, stale-channel pruning, historical run + snapshots,
    // and retention cleanup in a single atomic SQLite transaction so concurrent readers
    // never observe torn `sam_reports` vs. `sam_appraisal_runs` states or skewed deltas.
    let (reports, run) = db::sam::commit_appraisal_run(
        &state.pool,
        guild_id_raw,
        triggered_by,
        &pending_upserts,
        &active_ids,
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .map_err(|e| SamError::Other(e.into()))?;

    if is_scheduled {
        let _ = db::jobs::record_run(&state.pool, guild_id_raw, JOB_DAILY_SAM).await;
    }

    info!(
        guild_id = guild_id_raw,
        channels = reports.len(),
        run_id = run.id,
        triggered_by,
        "Completed SAM channel appraisal"
    );

    Ok(SamAppraisalOutcome {
        reports,
        run_id: run.id,
    })
}

/// Validate channel naming conventions while welcoming Unicode / emoji prefixes and visual
/// dividers commonly used on existing Discord servers (e.g. `💬-general`, `📢│news`, `✨welcome`).
/// Flags empty names, spaces, control chars, uppercase letters, or awkward ASCII punctuation.
pub fn is_valid_channel_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut has_alnum = false;
    for c in name.chars() {
        if c.is_control() || c.is_whitespace() || c.is_uppercase() {
            return false;
        }
        if c.is_ascii() {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                has_alnum = true;
            } else if c != '-' && c != '_' {
                return false;
            }
        } else if c.is_alphanumeric() {
            has_alnum = true;
        }
    }
    has_alnum
}

/// Detect whether a channel is an announcement or read-only broadcast channel using Discord
/// structure rather than brittle `name.contains("announce")` substring checks:
/// - `ChannelType::News` (Discord Announcement channel), OR
/// - a public read-only text channel whose `@everyone` overwrite denies `SEND_MESSAGES`
///   without also denying `VIEW_CHANNEL` (which distinguishes public broadcast/info channels
///   like `#rules` or `#updates` from member-gated discussion channels).
pub fn is_announcement_or_readonly_channel(
    kind: ChannelType,
    everyone_overwrite_deny: Option<Permissions>,
) -> bool {
    if kind == ChannelType::News {
        return true;
    }
    everyone_overwrite_deny.is_some_and(|deny| {
        deny.contains(Permissions::SEND_MESSAGES) && !deny.contains(Permissions::VIEW_CHANNEL)
    })
}

fn announcement_channel_locked(
    channel: &serenity::GuildChannel,
    everyone_role: RoleId,
    member_role: Option<RoleId>,
    guild: &serenity::Guild,
) -> bool {
    let find_overwrite = |role_id: RoleId| {
        channel
            .permission_overwrites
            .iter()
            .find(|ow| ow.kind == serenity::PermissionOverwriteType::Role(role_id))
    };

    // Follow Discord's exact channel permission overwrite precedence:
    // 1. Base guild permissions (@everyone | member_role if present)
    // 2. Apply @everyone channel deny, then @everyone channel allow
    // 3. Apply member_role channel deny, then member_role channel allow
    let everyone_base = guild
        .roles
        .get(&everyone_role)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);
    let mut everyone_effective = everyone_base;
    if let Some(ow) = find_overwrite(everyone_role) {
        everyone_effective.remove(ow.deny);
        everyone_effective.insert(ow.allow);
    }
    let everyone_locked = !everyone_effective.contains(Permissions::SEND_MESSAGES);

    let member_locked = match member_role {
        None => true,
        Some(m_role) => {
            let member_base = guild
                .roles
                .get(&m_role)
                .map(|r| r.permissions)
                .unwrap_or_else(Permissions::empty);
            let mut effective = everyone_base | member_base;
            if let Some(ow) = find_overwrite(everyone_role) {
                effective.remove(ow.deny);
                effective.insert(ow.allow);
            }
            if let Some(ow) = find_overwrite(m_role) {
                effective.remove(ow.deny);
                effective.insert(ow.allow);
            }
            !effective.contains(Permissions::SEND_MESSAGES)
        }
    };

    everyone_locked && member_locked
}

/// Daily scheduled SAM appraisal task backed by `scheduled_job_runs` so restarts never starve runs,
/// reading the live `DiscordHandle` on each tick so reconnects never use a stale cache.
pub fn spawn_daily_appraisal_task(state: AppState) {
    let worker_state = state.clone();
    state.spawn_tracked(async move {
        let state = worker_state;
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(90)) => {}
        }

        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval.tick().await;

        loop {
            if let Some(handle) = state.discord_handle().await {
                let gids = state.active_guild_ids().await;
                stream::iter(gids)
                    .for_each_concurrent(2, |gid| {
                        let handle = handle.clone();
                        let state = state.clone();
                        async move {
                            if state.shutdown.is_cancelled() {
                                return;
                            }
                            let gcfg = state.guild_config(gid).await;
                            if !gcfg.sam_enabled {
                                return;
                            }
                            let sam_interval = ChronoDuration::hours(24);
                            if !db::jobs::try_claim_due_job(
                                &state.pool,
                                gid,
                                JOB_DAILY_SAM,
                                sam_interval,
                            )
                            .await
                            .unwrap_or(false)
                            {
                                return;
                            }
                            let guild_id = GuildId::new(gid);
                            match run_sam_appraisal_with_mode(
                                &handle.http,
                                &handle.cache,
                                &state,
                                guild_id,
                                "scheduled",
                                true,
                            )
                            .await
                            {
                                Ok(outcome) => {
                                    super::digest::maybe_post_scheduled_sam_digest(
                                        &handle.http,
                                        &state,
                                        guild_id,
                                        &outcome.reports,
                                    )
                                    .await;
                                }
                                Err(SamError::AlreadyRunning) => {
                                    let _ = db::jobs::release_claim_for_retry(
                                        &state.pool,
                                        gid,
                                        JOB_DAILY_SAM,
                                        sam_interval,
                                    )
                                    .await;
                                }
                                Err(err) => {
                                    let _ = db::jobs::release_claim_for_retry(
                                        &state.pool,
                                        gid,
                                        JOB_DAILY_SAM,
                                        sam_interval,
                                    )
                                    .await;
                                    error!(
                                        guild_id = gid,
                                        error = %err,
                                        "Scheduled daily SAM appraisal failed"
                                    );
                                }
                            }
                        }
                    })
                    .await;
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily SAM channel appraisal task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_perfect_and_penalized_channels_accurately() {
        let (perfect, under) = compute_health_score(&ChannelScoreInputs {
            has_topic: true,
            has_pinned_messages: true,
            naming_convention_ok: true,
            permissions_ok: true,
            message_count_14d: 25,
        });
        assert_eq!(perfect, 100);
        assert!(!under);

        let (all_penalized, under) = compute_health_score(&ChannelScoreInputs {
            has_topic: false,
            has_pinned_messages: false,
            naming_convention_ok: false,
            permissions_ok: false,
            message_count_14d: 3,
        });
        assert_eq!(all_penalized, 45);
        assert!(under);

        let (boundary_active, under) = compute_health_score(&ChannelScoreInputs {
            has_topic: false,
            has_pinned_messages: false,
            naming_convention_ok: true,
            permissions_ok: true,
            message_count_14d: 10,
        });
        assert_eq!(boundary_active, 85);
        assert!(!under);
    }

    #[test]
    fn channel_naming_accepts_unicode_and_emoji_prefixes_without_penalty() {
        assert!(is_valid_channel_name("general"));
        assert!(is_valid_channel_name("help-desk_2026"));
        assert!(is_valid_channel_name("💬-general"));
        assert!(is_valid_channel_name("📢│news"));
        assert!(is_valid_channel_name("🎉・events"));
        assert!(is_valid_channel_name("✨welcome"));
        assert!(!is_valid_channel_name(""));
        assert!(!is_valid_channel_name("💬"));
        assert!(!is_valid_channel_name("General-Chat"));
        assert!(!is_valid_channel_name("general chat"));
        assert!(!is_valid_channel_name("bad!channel"));
    }

    #[test]
    fn announcement_detection_uses_channel_type_and_readonly_overwrite_not_name() {
        // Discord News channel is always detected as an announcement channel.
        assert!(is_announcement_or_readonly_channel(ChannelType::News, None));
        // Public read-only text channel (@everyone denies SEND_MESSAGES, keeps VIEW_CHANNEL) is detected.
        assert!(is_announcement_or_readonly_channel(
            ChannelType::Text,
            Some(Permissions::SEND_MESSAGES),
        ));
        // Regular chat channel (even if named #announce-ideas!) with no read-only overwrite is NOT flagged.
        assert!(!is_announcement_or_readonly_channel(
            ChannelType::Text,
            None,
        ));
        // Private / member-gated text channel (@everyone denies VIEW_CHANNEL + SEND_MESSAGES) is NOT a public broadcast channel.
        assert!(!is_announcement_or_readonly_channel(
            ChannelType::Text,
            Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
        ));
    }
}
