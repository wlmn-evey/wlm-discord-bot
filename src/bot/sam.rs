use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    Cache, ChannelId, ChannelType, Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter,
    GetMessages, GuildId, Http, Permissions, RoleId,
};
use thiserror::Error;
use tracing::{error, info, warn};

use crate::bot::moderation::is_staff_moderator;
use crate::bot::{BotContext, BotError};
use crate::config::is_valid_spreadsheet_id;
use crate::db;
use crate::db::sam::{SamChannelReport, UpsertSamReport};
use crate::integrations::sheets::{GoogleSheetsClient, SheetsTestResult};
use crate::state::AppState;

const JOB_DAILY_SAM: &str = "daily_sam_appraisal";

#[derive(Debug, Error)]
pub enum SamError {
    #[error("A SAM channel appraisal is already in progress.")]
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
    pub moderation_actions_14d: i64,
}

#[derive(Debug, Clone)]
pub struct SamAppraisalOutcome {
    pub reports: Vec<SamChannelReport>,
    pub sheets_synced: bool,
    pub sheets_error: Option<String>,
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

    score -= inputs.moderation_actions_14d * 10;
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

/// Appraise every bot-accessible, non-excluded text/news channel in the configured guild,
/// persist results to SQLite (preserving reports for transiently unreachable channels),
/// and optionally push them to Google Sheets.
pub async fn run_sam_appraisal(
    http: &Http,
    cache: &Cache,
    state: &AppState,
) -> Result<SamAppraisalOutcome, SamError> {
    let _guard = state
        .sam_lock
        .try_lock()
        .map_err(|_| SamError::AlreadyRunning)?;

    let Some(guild_id_raw) = state.config.guild_id else {
        return Err(SamError::Other(anyhow::anyhow!(
            "GUILD_ID is not configured"
        )));
    };
    let guild_id = GuildId::new(guild_id_raw);
    let everyone_role = RoleId::new(guild_id_raw);
    let bot_user_id = cache.current_user().id;

    let settings = db::settings::get_guild_settings(&state.pool, guild_id_raw)
        .await
        .ok()
        .flatten();
    let excluded_channels: HashSet<u64> = settings
        .as_ref()
        .map(|s| s.excluded_sam_channels())
        .unwrap_or_default();
    let excluded_categories: HashSet<u64> = settings
        .as_ref()
        .map(|s| s.excluded_sam_categories())
        .unwrap_or_default();

    let member_role = state.config.approval_member_role_id.map(RoleId::new);

    let snapshots: Vec<ChannelSnapshot> = cache
        .guild(guild_id)
        .map(|guild| {
            let bot_member = guild.members.get(&bot_user_id);
            let mut list: Vec<ChannelSnapshot> = guild
                .channels
                .values()
                .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News))
                .filter(|c| !excluded_channels.contains(&c.id.get()))
                .filter(|c| {
                    c.parent_id
                        .is_none_or(|pid| !excluded_categories.contains(&pid.get()))
                })
                .filter(|c| match bot_member {
                    Some(bm) => {
                        let perms = guild.user_permissions_in(c, bm);
                        perms
                            .contains(Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY)
                    }
                    None => true,
                })
                .map(|c| {
                    let category_name = c
                        .parent_id
                        .and_then(|pid| guild.channels.get(&pid).map(|cat| cat.name.clone()))
                        .unwrap_or_else(|| "N/A".to_string());

                    let has_topic = c
                        .topic
                        .as_deref()
                        .map(|t| !t.trim().is_empty())
                        .unwrap_or(false);

                    let is_announcement =
                        c.kind == ChannelType::News || c.name.to_lowercase().contains("announce");
                    let permissions_ok = if is_announcement {
                        announcement_channel_locked(c, everyone_role, member_role, &guild.roles)
                    } else {
                        true
                    };

                    ChannelSnapshot {
                        id: c.id,
                        name: c.name.clone(),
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

    for snap in snapshots {
        // Keep the channel ID in `active_ids` BEFORE fetching messages so a transient Discord
        // 429/5xx error never causes `delete_stale_channels` to wipe a valid channel's report.
        match snap.id.messages(http, GetMessages::new().limit(100)).await {
            Ok(messages) => {
                active_ids.push(snap.id.get());

                let has_pinned_messages = match snap.id.pins(http).await {
                    Ok(pins) => !pins.is_empty(),
                    Err(err) => {
                        warn!(channel = %snap.name, error = %err, "Could not fetch pins for channel");
                        false
                    }
                };

                let last_message_at = messages.first().and_then(|m| m.timestamp.to_rfc3339());
                let message_count_14d = messages
                    .iter()
                    .filter(|m| !m.author.bot && *m.timestamp > fourteen_days_ago)
                    .count() as i64;

                let naming_convention_ok = is_valid_channel_name(&snap.name);
                let moderation_actions_14d = db::warnings::count_channel_warnings_since(
                    &state.pool,
                    guild_id_raw,
                    snap.id.get(),
                    fourteen_days_ago,
                )
                .await
                .map_err(|e| SamError::Other(e.into()))?;

                let (health_score, is_underutilized) = compute_health_score(&ChannelScoreInputs {
                    has_topic: snap.has_topic,
                    has_pinned_messages,
                    naming_convention_ok,
                    permissions_ok: snap.permissions_ok,
                    message_count_14d,
                    moderation_actions_14d,
                });

                let report = UpsertSamReport {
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
                    moderation_actions_14d,
                    health_score,
                    updated_at: Utc::now().to_rfc3339(),
                };

                db::sam::upsert_report(&state.pool, &report)
                    .await
                    .map_err(|e| SamError::Other(e.into()))?;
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

    db::sam::delete_stale_channels(&state.pool, guild_id_raw, &active_ids)
        .await
        .map_err(|e| SamError::Other(e.into()))?;

    let reports = db::sam::list_reports(&state.pool, guild_id_raw)
        .await
        .map_err(|e| SamError::Other(e.into()))?;

    let sheet_rows: Vec<UpsertSamReport> = reports
        .iter()
        .map(|r| UpsertSamReport {
            channel_id: r.channel_id as u64,
            guild_id: r.guild_id as u64,
            channel_name: r.channel_name.clone(),
            category_name: r.category_name.clone(),
            has_topic: r.has_topic,
            has_pinned_messages: r.has_pinned_messages,
            naming_convention_ok: r.naming_convention_ok,
            permissions_ok: r.permissions_ok,
            last_message_at: r.last_message_at.clone(),
            message_count_14d: r.message_count_14d,
            is_underutilized: r.is_underutilized,
            moderation_actions_14d: r.moderation_actions_14d,
            health_score: r.health_score,
            updated_at: r.updated_at.clone(),
        })
        .collect();

    let (sheets_synced, sheets_error) =
        try_sync_google_sheets(state, guild_id_raw, &sheet_rows).await;
    let _ = db::jobs::record_run(&state.pool, JOB_DAILY_SAM).await;

    info!(
        channels = reports.len(),
        sheets_synced, "Completed SAM channel appraisal"
    );

    Ok(SamAppraisalOutcome {
        reports,
        sheets_synced,
        sheets_error,
    })
}

fn file_mtime(path: &str) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

pub async fn get_or_init_sheets_client(
    state: &AppState,
    sa_path: &str,
) -> anyhow::Result<Arc<GoogleSheetsClient>> {
    let current_mtime = file_mtime(sa_path);
    {
        let guard = state.sheets_client.read().await;
        if let Some((cached_path, cached_mtime, client)) = guard.as_ref()
            && cached_path == sa_path
            && *cached_mtime == current_mtime
        {
            return Ok(client.clone());
        }
    }

    let client = Arc::new(GoogleSheetsClient::from_file(state.http_client.clone(), sa_path).await?);
    {
        let mut guard = state.sheets_client.write().await;
        *guard = Some((sa_path.to_string(), current_mtime, client.clone()));
    }
    Ok(client)
}

/// Test Google Sheets connectivity from the Dashboard Configuration tester without writing rows.
pub async fn test_google_sheets_connection(
    state: &AppState,
    spreadsheet_id: &str,
    worksheet_name: &str,
) -> anyhow::Result<SheetsTestResult> {
    let Some(sa_path) = state.config.gcp_service_account_path.as_deref() else {
        anyhow::bail!("GCP_SERVICE_ACCOUNT_PATH is not configured in the server environment.");
    };
    if !Path::new(sa_path).is_file() {
        warn!(
            path = sa_path,
            "Configured GCP service account key file was not found"
        );
        anyhow::bail!("Configured GCP service account key file was not found on the server.");
    }
    let client = get_or_init_sheets_client(state, sa_path).await?;
    client.test_connection(spreadsheet_id, worksheet_name).await
}

async fn try_sync_google_sheets(
    state: &AppState,
    guild_id: u64,
    reports: &[UpsertSamReport],
) -> (bool, Option<String>) {
    let settings = db::settings::get_guild_settings(&state.pool, guild_id)
        .await
        .ok()
        .flatten();

    let spreadsheet_id = match &settings {
        Some(s) => s.resolve_opt_string(
            s.gsheet_spreadsheet_id.as_deref(),
            "gsheet_spreadsheet_id",
            state.config.gsheet_spreadsheet_id.as_deref(),
        ),
        None => state.config.gsheet_spreadsheet_id.clone(),
    };
    let worksheet_name = settings
        .as_ref()
        .and_then(|s| s.gsheet_worksheet_name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.config.gsheet_worksheet_name.clone());

    let Some(sheet_id) = spreadsheet_id.as_deref() else {
        return (false, None);
    };
    let Some(sa_path) = state.config.gcp_service_account_path.as_deref() else {
        return (
            false,
            Some("Spreadsheet ID is set, but GCP_SERVICE_ACCOUNT_PATH is not configured.".into()),
        );
    };

    if !is_valid_spreadsheet_id(sheet_id) {
        return (
            false,
            Some("Configured Google Spreadsheet ID is invalid.".to_string()),
        );
    }

    if !Path::new(sa_path).is_file() {
        warn!(
            path = sa_path,
            "Google service account file not present while Spreadsheet ID is configured"
        );
        return (
            false,
            Some("Configured Google service account key file was not found on the server.".into()),
        );
    }

    match get_or_init_sheets_client(state, sa_path).await {
        Ok(client) => match client
            .sync_channel_reports(sheet_id, &worksheet_name, reports)
            .await
        {
            Ok(()) => (true, None),
            Err(err) => {
                error!(error = %err, "Google Sheets sync failed");
                (
                    false,
                    Some(format!(
                        "Google Sheets sync failed (share sheet with `{}` as Editor): check server logs.",
                        client.service_account_email()
                    )),
                )
            }
        },
        Err(err) => {
            error!(error = %err, "Failed to initialize Google Sheets client");
            (
                false,
                Some(
                    "Google Sheets credentials could not be loaded (see server logs).".to_string(),
                ),
            )
        }
    }
}

fn is_valid_channel_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    // Standard single-word core channels (`general`, `rules`, `welcome`, `announcements`, etc.)
    // are valid alongside hyphen/underscore names; flag uppercase/spaces/odd punctuation.
    !lower.is_empty()
        && lower
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn announcement_channel_locked(
    channel: &serenity::GuildChannel,
    everyone_role: RoleId,
    member_role: Option<RoleId>,
    roles: &std::collections::HashMap<RoleId, serenity::Role>,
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
    let everyone_base = roles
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
            let member_base = roles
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

/// Manually trigger a SAM channel health appraisal (Server Administrator or Bot Owner).
#[poise::command(slash_command, guild_only, rename = "sam-update")]
pub async fn sam_update(ctx: BotContext<'_>) -> Result<(), BotError> {
    let is_owner = ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get());
    let is_admin = is_owner
        || ctx
            .guild_id()
            .zip(ctx.author_member().await)
            .and_then(|(gid, m)| {
                ctx.cache()
                    .guild(gid)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false);
    if !is_admin {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Administrator or Bot Owner permissions are required to run SAM appraisals.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    match run_sam_appraisal(ctx.http(), ctx.cache(), ctx.data()).await {
        Ok(outcome) => {
            let count = outcome.reports.len();
            let avg = if count > 0 {
                outcome.reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / count as f64
            } else {
                0.0
            };
            let under = outcome
                .reports
                .iter()
                .filter(|r| r.is_underutilized)
                .count();

            if let Some(err) = outcome.sheets_error {
                ctx.say(format!(
                    "⚠️ Appraised **{count}** channels (avg **{avg:.1}/100**, {under} underutilized), but Google Sheets sync failed: {err}"
                ))
                .await?;
                return Ok(());
            }
            let sheet_note = if outcome.sheets_synced {
                " and synced to Google Sheets"
            } else {
                " (Google Sheets sync not configured)"
            };

            ctx.say(format!(
                "✅ Appraised **{count}** channels (avg **{avg:.1}/100**, {under} underutilized){sheet_note}."
            ))
            .await?;
        }
        Err(SamError::AlreadyRunning) => {
            ctx.say("⏳ A SAM appraisal is already running—please wait a moment.")
                .await?;
        }
        Err(err) => {
            error!(error = %err, "Manual SAM update failed");
            ctx.say("❌ SAM update failed—check server logs for details.")
                .await?;
        }
    }
    Ok(())
}

/// View the latest SAM channel health summary and lowest-scoring channels in Discord (Staff only).
#[poise::command(slash_command, guild_only, rename = "sam-report")]
pub async fn sam_report(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You need a Moderator role or Administrator permissions to view SAM reports.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let mut reports = db::sam::list_reports(&ctx.data().pool, guild_id.get()).await?;
    if reports.is_empty() {
        ctx.say(
            "No SAM reports stored yet. Run `/sam-update` or refresh from the Staff Dashboard.",
        )
        .await?;
        return Ok(());
    }

    let total = reports.len();
    let avg = reports.iter().map(|r| r.health_score).sum::<i64>() as f64 / total as f64;
    let underutilized = reports.iter().filter(|r| r.is_underutilized).count();
    let missing_topics = reports.iter().filter(|r| !r.has_topic).count();

    reports.sort_by_key(|r| (r.health_score, r.message_count_14d));
    let lowest = reports
        .iter()
        .take(10)
        .map(|r| {
            let mut flags = Vec::new();
            if !r.has_topic {
                flags.push("no topic");
            }
            if !r.has_pinned_messages {
                flags.push("no pins");
            }
            if !r.permissions_ok {
                flags.push("perms");
            }
            if r.is_underutilized {
                flags.push("quiet");
            }
            let issues = if flags.is_empty() {
                "healthy".to_string()
            } else {
                flags.join(", ")
            };
            let msg_label = if r.message_count_14d >= 100 {
                "100+".to_string()
            } else {
                r.message_count_14d.to_string()
            };
            format!(
                "• <#{}> — **{}/100** ({msg_label} msgs/14d · {issues})",
                r.channel_id, r.health_score
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let embed = CreateEmbed::new()
        .title("📊 SAM Channel Health Summary")
        .color(Color::TEAL)
        .field("Channels Appraised", total.to_string(), true)
        .field("Average Score", format!("{avg:.1} / 100"), true)
        .field("Underutilized (<10 msgs)", underutilized.to_string(), true)
        .field("Missing Topics", missing_topics.to_string(), true)
        .field("Lowest-Scoring Channels", lowest, false)
        .footer(CreateEmbedFooter::new(
            "Run /sam-update or open the Staff Dashboard for full details & CSV export",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Daily scheduled SAM appraisal task backed by `scheduled_job_runs` so restarts never starve runs,
/// reading the live `DiscordHandle` on each tick so reconnects never use a stale cache.
pub fn spawn_daily_appraisal_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(90)) => {}
        }

        loop {
            if db::jobs::is_due(&state.pool, JOB_DAILY_SAM, ChronoDuration::hours(24))
                .await
                .unwrap_or(false)
                && let Some(handle) = state.discord_handle().await
                && let Err(err) = run_sam_appraisal(&handle.http, &handle.cache, &state).await
            {
                error!(error = %err, "Scheduled daily SAM appraisal failed");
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
            moderation_actions_14d: 0,
        });
        assert_eq!(perfect, 100);
        assert!(!under);

        let (penalized, under) = compute_health_score(&ChannelScoreInputs {
            has_topic: false,
            has_pinned_messages: false,
            naming_convention_ok: false,
            permissions_ok: false,
            message_count_14d: 3,
            moderation_actions_14d: 2,
        });
        assert_eq!(penalized, 25);
        assert!(under);

        let (clamped, _) = compute_health_score(&ChannelScoreInputs {
            has_topic: false,
            has_pinned_messages: false,
            naming_convention_ok: false,
            permissions_ok: false,
            message_count_14d: 0,
            moderation_actions_14d: 20,
        });
        assert_eq!(clamped, 0);
    }
}
