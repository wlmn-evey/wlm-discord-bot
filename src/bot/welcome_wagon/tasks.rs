use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{ChannelId, Color, CreateAllowedMentions, GuildId, RoleId, UserId};
use tracing::{error, info, warn};

use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, text, unicode_emoji, v2_channel_message,
};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

use super::chunk_lines;
use super::newmembers_actions::BTN_WW_SUGGEST_QUICK_GRAD;

const JOB_SUGGEST_GRADUATES: &str = "suggest_graduates";

#[derive(Debug)]
pub enum SuggestReportError {
    Misconfigured(String),
    DatabaseFailed(String),
    DiscordFailed(String),
}

/// Daily task suggesting active New In Town members ready for graduation.
/// Uses `scheduled_job_runs` persistence so daily suggestions are never starved by restarts,
/// and reads the live `DiscordHandle` on each tick so reconnects never use a stale cache.
pub fn spawn_suggest_graduates_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1800));
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
        }

        loop {
            if db::jobs::is_due(
                &state.pool,
                JOB_SUGGEST_GRADUATES,
                chrono::Duration::hours(24),
            )
            .await
            .unwrap_or(false)
                && let Some(handle) = state.discord_handle().await
            {
                match run_suggest_graduates_once(&handle.http, &handle.cache, &state).await {
                    Ok(_) => {
                        let _ = db::jobs::record_run(&state.pool, JOB_SUGGEST_GRADUATES).await;
                    }
                    Err(SuggestReportError::Misconfigured(msg)) => {
                        info!(reason = %msg, "Skipping scheduled graduation suggestions");
                    }
                    Err(err) => {
                        warn!(error = ?err, "Scheduled graduation suggestion report failed; will retry on next tick");
                    }
                }
            }

            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily graduation suggestions task");
                    break;
                }
                _ = interval.tick() => {}
            }
        }
    });
}

/// Post graduation suggestions to the configured Welcome Wagon report channel.
/// Returns `Ok(count_suggested)` or a typed error if unconfigured/delivery failed.
pub async fn run_suggest_graduates_once(
    http: &serenity::Http,
    cache: &serenity::Cache,
    state: &AppState,
) -> Result<usize, SuggestReportError> {
    let (Some(guild_id_raw), Some(new_in_town_raw)) = (
        state.config.guild_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        return Err(SuggestReportError::Misconfigured(
            "Guild ID or New In Town role is not configured.".into(),
        ));
    };

    let settings = db::settings::get_guild_settings(&state.pool, guild_id_raw)
        .await
        .ok()
        .flatten();

    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold);

    let report_channel = match &settings {
        Some(s) => s.resolve_opt_u64(
            s.welcome_wagon_report_channel_id,
            "welcome_wagon_report_channel_id",
            state.config.welcome_wagon_report_channel_id,
        ),
        None => state.config.welcome_wagon_report_channel_id,
    }
    .and_then(std::num::NonZeroU64::new)
    .map(|nz| ChannelId::new(nz.get()));

    let Some(report_channel) = report_channel else {
        info!("Skipping daily graduation suggestions: report channel is not configured.");
        return Err(SuggestReportError::Misconfigured(
            "Welcome Wagon report channel is not configured.".into(),
        ));
    };

    let role_id = RoleId::new(new_in_town_raw);
    let Some(new_members): Option<Vec<(u64, String, Option<i64>)>> =
        cache.guild(GuildId::new(guild_id_raw)).map(|g| {
            g.members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| {
                    (
                        m.user.id.get(),
                        m.display_name().to_string(),
                        m.joined_at.map(|ts| ts.unix_timestamp()),
                    )
                })
                .collect()
        })
    else {
        return Err(SuggestReportError::DiscordFailed(
            "Guild is not cached yet.".into(),
        ));
    };

    let counts = db::activity::get_all_message_counts(&state.pool)
        .await
        .map_err(|err| SuggestReportError::DatabaseFailed(err.to_string()))?;

    let mut suggestions: Vec<(u64, String, i64, Option<i64>)> = new_members
        .into_iter()
        .filter_map(|(uid, name, joined)| {
            let count = counts.get(&uid).copied().unwrap_or(0);
            (count >= threshold).then_some((uid, name, count, joined))
        })
        .collect();
    suggestions.sort_by_key(|a| std::cmp::Reverse(a.2));

    let total_suggested = suggestions.len();
    if suggestions.is_empty() {
        return Ok(0);
    }

    let lines: Vec<String> = suggestions
        .into_iter()
        .map(|(uid, name, count, joined)| {
            let joined_str = joined
                .map(|ts| format!(" · joined <t:{ts}:R>"))
                .unwrap_or_default();
            format!("• **{name}** (<@{uid}>) · **{count} msgs**{joined_str}")
        })
        .collect();

    for (idx, chunk) in chunk_lines(&lines, 3400).into_iter().enumerate() {
        let title = if idx == 0 {
            format!("## 🎓 Ready to Graduate ({total_suggested})")
        } else {
            format!("## 🎓 Ready to Graduate (part {})", idx + 1)
        };
        let intro_subject = if total_suggested == 1 {
            "This New In Town member has"
        } else {
            "These New In Town members have"
        };
        let mut children = vec![
            text(format!(
                "{title}\n{intro_subject} hit **{threshold}+ messages**! Tap **Quick Graduate** below, run `/newmembers`, or use the dashboard:"
            )),
            divider(),
            text(safe_v2_text(&chunk, 3_400)),
        ];
        if idx == 0 {
            children.push(divider());
            children.push(button_row(vec![
                serenity::CreateButton::new(BTN_WW_SUGGEST_QUICK_GRAD)
                    .label("Quick Graduate")
                    .emoji(unicode_emoji("🎓"))
                    .style(serenity::ButtonStyle::Success),
            ]));
        }
        let card = vec![container(Color::GOLD, children)];

        report_channel
            .widen()
            .send_message(
                http,
                v2_channel_message(card, CreateAllowedMentions::new()),
            )
            .await
            .map_err(|err| {
                error!(channel_id = report_channel.get(), error = %err, "Failed to post graduation suggestions");
                SuggestReportError::DiscordFailed(err.to_string())
            })?;
    }

    Ok(total_suggested)
}

/// Fallback queue poller (handles graduations queued while the bot was temporarily offline).
/// Rows are deleted after Discord confirms removal or returns permanent 400/403/404.
pub fn spawn_graduation_queue_task(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping graduation queue poller");
                    break;
                }
                _ = interval.tick() => {
                    if let Some(handle) = state.discord_handle().await {
                        process_graduation_queue_once(&handle.http, &state).await;
                    }
                }
            }
        }
    });
}

async fn process_graduation_queue_once(http: &serenity::Http, state: &AppState) {
    let (Some(guild_id_raw), Some(new_in_town_raw)) = (
        state.config.guild_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        return;
    };

    let pending = match db::graduations::list_pending_graduations(&state.pool).await {
        Ok(rows) if !rows.is_empty() => rows,
        Ok(_) => return,
        Err(err) => {
            error!(error = %err, "Failed to read graduation queue");
            return;
        }
    };

    let guild_id = GuildId::new(guild_id_raw);
    let role_id = RoleId::new(new_in_town_raw);

    for item in pending {
        let Some(uid_nz) = from_db_id(item.user_id) else {
            warn!(
                raw_user_id = item.user_id,
                "Removing invalid user_id from graduation queue"
            );
            let _ = db::graduations::remove_from_queue(&state.pool, item.user_id).await;
            continue;
        };
        let uid = uid_nz.get();

        // Check live guild member roles first so members graduated manually while offline
        // don't produce duplicate "graduate" audit logs.
        match guild_id.member(http, UserId::new(uid)).await {
            Ok(member) if !member.roles.contains(&role_id) => {
                info!(
                    user_id = uid,
                    "Queued user no longer holds New In Town role; clearing queue without duplicate log"
                );
                let _ = db::graduations::remove_from_queue(&state.pool, item.user_id).await;
                continue;
            }
            Err(serenity::Error::Http(http_err))
                if matches!(
                    http_err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                            | serenity::http::StatusCode::BAD_REQUEST
                    )
                ) =>
            {
                warn!(
                    user_id = uid,
                    status = ?http_err.status_code(),
                    "Queued user no longer in guild or inaccessible; removing from queue"
                );
                let _ = db::graduations::remove_from_queue(&state.pool, item.user_id).await;
                continue;
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Transient error checking queued user; will retry next tick");
                continue;
            }
            Ok(_) => {}
        }

        match http
            .remove_member_role(
                guild_id,
                UserId::new(uid),
                role_id,
                Some("Graduated via Web Dashboard queue."),
            )
            .await
        {
            Ok(()) => {
                let _ = db::graduations::remove_from_queue(&state.pool, item.user_id).await;
                let mod_id = item
                    .requested_by
                    .and_then(from_db_id)
                    .map(|n| n.get())
                    .unwrap_or(0);
                let _ = db::moderation::record_action(
                    &state.pool,
                    guild_id_raw,
                    "graduate",
                    Some(uid),
                    None,
                    mod_id,
                    "Graduated via Web Dashboard queue",
                )
                .await;
                info!(user_id = uid, "Graduated queued user via dashboard");
            }
            Err(serenity::Error::Http(http_err))
                if matches!(
                    http_err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                            | serenity::http::StatusCode::BAD_REQUEST
                    )
                ) =>
            {
                warn!(
                    user_id = uid,
                    status = ?http_err.status_code(),
                    "Permanent Discord error graduating queued user; removing from queue to avoid infinite retries"
                );
                let _ = db::graduations::remove_from_queue(&state.pool, item.user_id).await;
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Transient error graduating queued user; will retry next tick");
            }
        }
    }
}
