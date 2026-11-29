use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateMessage, GuildId, Member, Message,
    MessageType, RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

const JOB_SUGGEST_GRADUATES: &str = "suggest_graduates";

/// Track message activity for all non-bot, non-system messages outside the waiting room.
pub async fn on_message(message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    if !matches!(
        message.kind,
        MessageType::Regular | MessageType::InlineReply
    ) {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }
    if state.config.approval_waiting_room_channel_id == Some(message.channel_id.get()) {
        return;
    }

    if let Err(err) =
        db::activity::increment_message_count(&state.pool, message.author.id.get()).await
    {
        warn!(user_id = message.author.id.get(), error = %err, "Failed to increment activity message count");
    }
}

pub async fn has_welcome_wagon_permission(ctx: BotContext<'_>) -> bool {
    if ctx
        .data()
        .config
        .bot_owner_ids
        .contains(&ctx.author().id.get())
    {
        return true;
    }
    let Some(guild_id) = ctx.guild_id() else {
        return false;
    };
    let Some(member) = ctx.author_member().await else {
        return false;
    };

    let is_admin = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.owner_id == member.user.id || g.member_permissions(&member).administrator())
        .unwrap_or(false);
    if is_admin {
        return true;
    }

    ctx.data()
        .config
        .welcome_wagon_role_id
        .is_some_and(|role_id| member.roles.contains(&RoleId::new(role_id)))
}

/// List all members currently carrying the "New In Town" role, sorted by activity & readiness.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(
    ctx: BotContext<'_>,
    #[description = "Show only members who have reached the graduation threshold"]
    ready_only: Option<bool>,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(ctx.data().config.welcome_graduation_threshold);

    let role_id = RoleId::new(new_in_town_id);
    let members: Vec<(u64, String, Option<i64>)> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            guild
                .members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| {
                    (
                        m.user.id.get(),
                        m.display_name().to_string(),
                        m.joined_at.map(|ts| ts.unix_timestamp()),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    if members.is_empty() {
        ctx.say("No members are currently \"New In Town\".").await?;
        return Ok(());
    }

    let counts = db::activity::get_all_message_counts(&ctx.data().pool).await?;
    let mut enriched: Vec<(u64, String, i64, Option<i64>)> = members
        .into_iter()
        .map(|(uid, name, joined)| {
            let msg_count = counts.get(&uid).copied().unwrap_or(0);
            (uid, name, msg_count, joined)
        })
        .collect();
    enriched.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });

    let total_count = enriched.len();
    let ready_count = enriched.iter().filter(|m| m.2 >= threshold).count();

    if ready_only.unwrap_or(false) {
        enriched.retain(|m| m.2 >= threshold);
        if enriched.is_empty() {
            ctx.say(format!(
                "None of the {total_count} New In Town members have reached the **{threshold}-message** threshold yet."
            ))
            .await?;
            return Ok(());
        }
    }

    let lines: Vec<String> = enriched
        .into_iter()
        .map(|(uid, name, msg_count, joined)| {
            let badge = if msg_count >= threshold { "✅ " } else { "" };
            let joined_str = joined
                .map(|ts| format!(" · joined <t:{ts}:R>"))
                .unwrap_or_default();
            format!("{badge}**{name}** (<@{uid}>) — **{msg_count}/{threshold}** msgs{joined_str}")
        })
        .collect();

    for (idx, chunk) in chunk_lines(&lines, 3800).into_iter().enumerate() {
        let title = if idx == 0 {
            format!(
                "New Members Activity ({ready_count}/{total_count} ready · threshold: {threshold})"
            )
        } else {
            format!("New Members Activity (cont. {})", idx + 1)
        };
        let embed = CreateEmbed::new()
            .title(title)
            .description(chunk)
            .color(Color::DARK_GREEN);
        ctx.send(
            poise::CreateReply::default()
                .embed(embed)
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
    }

    Ok(())
}

/// Graduate a member by removing their "New In Town" role.
#[poise::command(slash_command, guild_only)]
pub async fn graduate(
    ctx: BotContext<'_>,
    #[description = "Member to graduate from New In Town"] member: Member,
    #[description = "Post a public celebration in this channel (default: false)"] announce: Option<
        bool,
    >,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet—please ask an administrator to configure it.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    let role_id = RoleId::new(new_in_town_id);
    if !member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "{} is not currently in the \"New In Town\" program.",
                    member.display_name()
                ))
                .ephemeral(true)
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await?;
        return Ok(());
    }

    // Always defer ephemerally so permission errors never leak publicly into chat.
    ctx.defer_ephemeral().await?;

    if let Err(err) = ctx
        .http()
        .remove_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Graduated by Welcome Wagon."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to graduate member");
        ctx.say(
            "Could not remove the New In Town role—please verify the bot's Manage Roles permission and role hierarchy.",
        )
        .await?;
        return Ok(());
    }

    let _ = db::graduations::remove_from_queue(&ctx.data().pool, member.user.id.get() as i64).await;
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "graduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Graduated via /graduate command",
    )
    .await;

    info!(
        graduated = %member.display_name(),
        by = %ctx.author().name,
        "Member graduated via slash command"
    );

    if announce.unwrap_or(false) {
        let _ = ctx
            .channel_id()
            .send_message(
                ctx.http(),
                CreateMessage::new()
                    .content(format!(
                        "🎓 Congratulations <@{}> (**{}**) on graduating from New In Town!",
                        member.user.id.get(),
                        member.display_name()
                    ))
                    .allowed_mentions(CreateAllowedMentions::new().users([member.user.id])),
            )
            .await;
    }

    ctx.say(format!(
        "🎓 **{}** (<@{}>) has been successfully graduated!",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

/// Restore the "New In Town" role to a member (undo an accidental graduation).
#[poise::command(slash_command, guild_only)]
pub async fn ungraduate(
    ctx: BotContext<'_>,
    #[description = "Member to restore to the New In Town program"] member: Member,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need the Welcome Wagon role (or Administrator) to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content("The New In Town role is not configured yet.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    if member.user.bot {
        ctx.send(
            poise::CreateReply::default()
                .content("Bot accounts cannot be enrolled in the New In Town program.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if ctx
        .data()
        .config
        .approval_unapproved_role_id
        .is_some_and(|rid| member.roles.contains(&RoleId::new(rid)))
    {
        ctx.send(
            poise::CreateReply::default()
                .content("Cannot assign New In Town to an unapproved member—approve them first.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let role_id = RoleId::new(new_in_town_id);
    if member.roles.contains(&role_id) {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "**{}** already has the \"New In Town\" role.",
                    member.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    if let Err(err) = ctx
        .http()
        .add_member_role(
            member.guild_id,
            member.user.id,
            role_id,
            Some("Restored to New In Town via /ungraduate."),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to ungraduate member");
        ctx.say("Could not restore the New In Town role—please verify bot permissions.")
            .await?;
        return Ok(());
    }

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        member.guild_id.get(),
        "ungraduate",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        "Restored New In Town role via /ungraduate",
    )
    .await;

    ctx.say(format!(
        "↩️ Restored **{}** (<@{}>) to **New In Town**.",
        member.display_name(),
        member.user.id.get()
    ))
    .await?;
    Ok(())
}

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
    .map(ChannelId::from);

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
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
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
            format!("• **{name}** (<@{uid}>) — **{count} msgs**{joined_str}")
        })
        .collect();

    for (idx, chunk) in chunk_lines(&lines, 3600).into_iter().enumerate() {
        let title = if idx == 0 {
            format!("🎓 Graduation Suggestions ({total_suggested} ready)")
        } else {
            format!("🎓 Graduation Suggestions (cont. {})", idx + 1)
        };
        let embed = CreateEmbed::new()
            .title(title)
            .description(format!(
                "These members have reached at least **{threshold} messages**. Use `/graduate @member` or the Staff Dashboard to graduate them:\n\n{chunk}"
            ))
            .color(Color::GOLD);

        report_channel
            .send_message(
                http,
                CreateMessage::new()
                    .embed(embed)
                    .allowed_mentions(CreateAllowedMentions::new()),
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

        match http
            .remove_member_role(
                guild_id,
                UserId::from(uid_nz),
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

pub fn chunk_lines(lines: &[String], max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();

    for line in lines {
        let needed = if current.is_empty() {
            line.len()
        } else {
            current.len() + 1 + line.len()
        };
        if needed > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }

    if !current.is_empty() {
        chunks.push(current);
    }

    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_long_member_lists_under_discord_limit() {
        let lines: Vec<String> = (0..100)
            .map(|i| format!("**Member {i:03}**: 42 messages"))
            .collect();
        let chunks = chunk_lines(&lines, 300);
        assert!(chunks.len() > 1);
        for chunk in chunks {
            assert!(chunk.len() <= 300);
        }
    }
}
