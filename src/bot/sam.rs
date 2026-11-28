use std::path::Path;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Cache, ChannelId, ChannelType, GetMessages, GuildId, Http, Permissions, RoleId};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::sam::{SamChannelReport, UpsertSamReport};
use crate::integrations::sheets::GoogleSheetsClient;
use crate::state::AppState;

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

/// Appraise every text channel in the configured guild, persist results to SQLite,
/// and optionally push them to Google Sheets if credentials and a spreadsheet ID are configured.
pub async fn run_sam_appraisal(
    http: &Http,
    cache: &Cache,
    state: &AppState,
) -> anyhow::Result<SamAppraisalOutcome> {
    let Some(guild_id_raw) = state.config.guild_id else {
        anyhow::bail!("GUILD_ID is not configured");
    };
    let guild_id = GuildId::new(guild_id_raw);
    let everyone_role = RoleId::new(guild_id_raw);

    // Snapshot text channels from cache without holding DashMap locks across awaits.
    let snapshots: Vec<ChannelSnapshot> = cache
        .guild(guild_id)
        .map(|guild| {
            let mut list: Vec<ChannelSnapshot> = guild
                .channels
                .values()
                .filter(|c| matches!(c.kind, ChannelType::Text | ChannelType::News))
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
        .ok_or_else(|| anyhow::anyhow!("Guild {guild_id_raw} is not currently cached"))?;

    let fourteen_days_ago = Utc::now() - ChronoDuration::days(14);
    let mut upserts = Vec::with_capacity(snapshots.len());
    let mut active_ids = Vec::with_capacity(snapshots.len());

    for snap in snapshots {
        active_ids.push(snap.id.get());

        let has_pinned_messages = match snap.id.pins(http).await {
            Ok(pins) => !pins.is_empty(),
            Err(err) => {
                warn!(channel = %snap.name, error = %err, "Could not fetch pins for channel");
                false
            }
        };

        let (message_count_14d, last_message_at) =
            match snap.id.messages(http, GetMessages::new().limit(100)).await {
                Ok(messages) => {
                    let last = messages.first().and_then(|m| m.timestamp.to_rfc3339());
                    let count = messages
                        .iter()
                        .filter(|m| *m.timestamp > fourteen_days_ago)
                        .count() as i64;
                    (count, last)
                }
                Err(err) => {
                    warn!(channel = %snap.name, error = %err, "Could not read history for channel");
                    (0, None)
                }
            };

        let naming_convention_ok = snap.name.contains('-') || snap.name.contains('_');
        let moderation_actions_14d = db::warnings::count_channel_warnings_since(
            &state.pool,
            guild_id_raw,
            snap.id.get(),
            fourteen_days_ago,
        )
        .await?;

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

        db::sam::upsert_report(&state.pool, &report).await?;
        upserts.push(report);
    }

    db::sam::delete_stale_channels(&state.pool, guild_id_raw, &active_ids).await?;

    // Optional Google Sheets sync
    let (sheets_synced, sheets_error) = try_sync_google_sheets(state, guild_id_raw, &upserts).await;

    let reports = db::sam::list_reports(&state.pool, guild_id_raw).await?;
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

    if !Path::new(sa_path).is_file() {
        info!(
            path = sa_path,
            "Google service account file not present; skipping Sheets sync"
        );
        return (false, None);
    }

    match GoogleSheetsClient::from_file(state.http_client.clone(), sa_path).await {
        Ok(client) => match client
            .sync_channel_reports(sheet_id, &worksheet_name, reports)
            .await
        {
            Ok(()) => (true, None),
            Err(err) => {
                error!(error = %err, "Google Sheets sync failed");
                (false, Some(err.to_string()))
            }
        },
        Err(err) => {
            error!(error = %err, "Failed to initialize Google Sheets client");
            (false, Some(err.to_string()))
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
            let sheet_note = if outcome.sheets_synced {
                " and synced to Google Sheets"
            } else if let Some(err) = outcome.sheets_error {
                ctx.say(format!(
                    "⚠️ Appraised **{}** channels and saved to dashboard, but Google Sheets sync failed: `{err}`",
                    outcome.reports.len()
                ))
                .await?;
                return Ok(());
            } else {
                " (Google Sheets sync not configured)"
            };

            ctx.say(format!(
                "✅ Appraised **{}** channels{sheet_note}.",
                outcome.reports.len()
            ))
            .await?;
        }
        Err(err) => {
            error!(error = %err, "Manual SAM update failed");
            ctx.say(format!("❌ SAM update failed: `{err}`")).await?;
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
            has_topic: false,            // -10
            has_pinned_messages: false,  // -5
            naming_convention_ok: false, // -5
            permissions_ok: false,       // -20
            message_count_14d: 3,        // -15
            moderation_actions_14d: 2,   // -20
        });
        assert_eq!(penalized, 25);
        assert!(under);

        // Score never drops below zero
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
