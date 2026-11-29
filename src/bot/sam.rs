use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Cache, ChannelId, ChannelType, GetMessages, GuildId, Http, Permissions, RoleId};
use thiserror::Error;
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::config::is_valid_spreadsheet_id;
use crate::db;
use crate::db::sam::{SamChannelReport, UpsertSamReport};
use crate::integrations::sheets::GoogleSheetsClient;
use crate::state::AppState;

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

/// Appraise every bot-accessible text channel in the configured guild, persist results to SQLite,
/// and optionally push them to Google Sheets if credentials and a valid spreadsheet ID are configured.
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

    // Snapshot only text channels the bot can actually read (prevents private-channel leakage & false 0s).
    let snapshots: Vec<ChannelSnapshot> = cache
        .guild(guild_id)
        .map(|guild| {
            let bot_member = guild.members.get(&bot_user_id);
            let mut list: Vec<ChannelSnapshot> = guild
                .channels
                .values()
                .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News))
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

                    let permissions_ok = if c.name.to_lowercase().contains("announce") {
                        everyone_cannot_send(c, everyone_role, &guild.roles)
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
    let mut upserts = Vec::with_capacity(snapshots.len());
    let mut active_ids = Vec::with_capacity(snapshots.len());

    for snap in snapshots {
        // Skip channels where Discord rejects read access dynamically
        let messages = match snap.id.messages(http, GetMessages::new().limit(100)).await {
            Ok(msgs) => msgs,
            Err(err) => {
                warn!(channel = %snap.name, error = %err, "Skipping inaccessible channel during SAM appraisal");
                continue;
            }
        };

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
            .filter(|m| *m.timestamp > fourteen_days_ago)
            .count() as i64;

        let naming_convention_ok = snap.name.contains('-') || snap.name.contains('_');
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
        upserts.push(report);
    }

    db::sam::delete_stale_channels(&state.pool, guild_id_raw, &active_ids)
        .await
        .map_err(|e| SamError::Other(e.into()))?;

    let (sheets_synced, sheets_error) = try_sync_google_sheets(state, guild_id_raw, &upserts).await;

    let reports = db::sam::list_reports(&state.pool, guild_id_raw)
        .await
        .map_err(|e| SamError::Other(e.into()))?;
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

async fn get_or_init_sheets_client(
    state: &AppState,
    sa_path: &str,
) -> anyhow::Result<Arc<GoogleSheetsClient>> {
    {
        let guard = state.sheets_client.read().await;
        if let Some((cached_path, client)) = guard.as_ref()
            && cached_path == sa_path
        {
            return Ok(client.clone());
        }
    }

    let client = Arc::new(GoogleSheetsClient::from_file(state.http_client.clone(), sa_path).await?);
    {
        let mut guard = state.sheets_client.write().await;
        *guard = Some((sa_path.to_string(), client.clone()));
    }
    Ok(client)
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

    let spreadsheet_id = settings
        .as_ref()
        .and_then(|s| s.gsheet_spreadsheet_id.clone())
        .or_else(|| state.config.gsheet_spreadsheet_id.clone());
    let worksheet_name = settings
        .as_ref()
        .and_then(|s| s.gsheet_worksheet_name.clone())
        .unwrap_or_else(|| state.config.gsheet_worksheet_name.clone());

    let (Some(sa_path), Some(sheet_id)) = (
        state.config.gcp_service_account_path.as_deref(),
        spreadsheet_id.as_deref(),
    ) else {
        return (false, None);
    };

    if !is_valid_spreadsheet_id(sheet_id) {
        return (
            false,
            Some("Configured Google Spreadsheet ID is invalid.".to_string()),
        );
    }

    if !Path::new(sa_path).is_file() {
        info!(
            path = sa_path,
            "Google service account file not present; skipping Sheets sync"
        );
        return (false, None);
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
                    Some("Google Sheets sync failed (see server logs for details).".to_string()),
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

fn everyone_cannot_send(
    channel: &serenity::GuildChannel,
    everyone_role: RoleId,
    roles: &std::collections::HashMap<RoleId, serenity::Role>,
) -> bool {
    let base_can_send = roles
        .get(&everyone_role)
        .map(|r| r.permissions.contains(Permissions::SEND_MESSAGES))
        .unwrap_or(true);

    for overwrite in &channel.permission_overwrites {
        if overwrite.kind == serenity::PermissionOverwriteType::Role(everyone_role) {
            if overwrite.deny.contains(Permissions::SEND_MESSAGES) {
                return true;
            }
            if overwrite.allow.contains(Permissions::SEND_MESSAGES) {
                return false;
            }
        }
    }

    !base_can_send
}

/// Manually trigger a SAM channel health appraisal (Bot owner only).
#[poise::command(slash_command, guild_only, owners_only, rename = "sam-update")]
pub async fn sam_update(ctx: BotContext<'_>) -> Result<(), BotError> {
    ctx.defer_ephemeral().await?;

    match run_sam_appraisal(ctx.http(), ctx.cache(), ctx.data()).await {
        Ok(outcome) => {
            if let Some(err) = outcome.sheets_error {
                ctx.say(format!(
                    "⚠️ Appraised **{}** channels and saved to dashboard, but Google Sheets sync failed: {err}",
                    outcome.reports.len()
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
                "✅ Appraised **{}** channels{sheet_note}.",
                outcome.reports.len()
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

/// Daily scheduled SAM appraisal task.
pub fn spawn_daily_appraisal_task(ctx: serenity::Context, state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(24 * 3600));
        interval.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily SAM channel appraisal task");
                    break;
                }
                _ = interval.tick() => {
                    if let Err(err) = run_sam_appraisal(&ctx.http, &ctx.cache, &state).await {
                        error!(error = %err, "Scheduled daily SAM appraisal failed");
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
