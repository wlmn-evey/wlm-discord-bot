use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateMessage, GuildId, Member, Message,
    RoleId, UserId,
};
use tracing::{error, info, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::from_db_id;
use crate::state::AppState;

/// Track message activity for all non-bot messages in the configured guild.
pub async fn on_message(message: &Message, state: &AppState) {
    if message.author.bot {
        return;
    }
    let Some(guild_id) = message.guild_id else {
        return;
    };
    if state.config.guild_id != Some(guild_id.get()) {
        return;
    }

    if let Err(err) =
        db::activity::increment_message_count(&state.pool, message.author.id.get()).await
    {
        warn!(user_id = message.author.id.get(), error = %err, "Failed to increment activity message count");
    }
}

async fn has_welcome_wagon_permission(ctx: BotContext<'_>) -> bool {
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

/// List all members currently carrying the "New In Town" role and their message counts.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(ctx: BotContext<'_>) -> Result<(), BotError> {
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
                .content("`WELCOME_NEW_IN_TOWN_ROLE_ID` is not configured.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let role_id = RoleId::new(new_in_town_id);
    let members: Vec<(u64, String)> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            let mut list: Vec<(u64, String)> = guild
                .members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| (m.user.id.get(), m.display_name().to_string()))
                .collect();
            list.sort_by_key(|a| a.1.to_lowercase());
            list
        })
        .unwrap_or_default();

    if members.is_empty() {
        ctx.say("No members are currently \"New In Town\".").await?;
        return Ok(());
    }

    let counts = db::activity::get_all_message_counts(&ctx.data().pool).await?;
    let lines: Vec<String> = members
        .into_iter()
        .map(|(uid, name)| {
            let msg_count = counts.get(&uid).copied().unwrap_or(0);
            format!("**{name}**: {msg_count} messages")
        })
        .collect();

    for (idx, chunk) in chunk_lines(&lines, 3800).into_iter().enumerate() {
        let title = if idx == 0 {
            "New Members Activity Report".to_string()
        } else {
            format!("New Members Activity Report (cont. {})", idx + 1)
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
                .content("`WELCOME_NEW_IN_TOWN_ROLE_ID` is not configured.")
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

    ctx.defer().await?;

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
        ctx.send(
            poise::CreateReply::default()
                .content("Could not remove the New In Town role—please verify the bot's Manage Roles permission and role hierarchy.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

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
    ctx.send(
        poise::CreateReply::default()
            .content(format!(
                "🎓 **{}** has been successfully graduated!",
                member.display_name()
            ))
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Daily task suggesting active New In Town members ready for graduation.
pub fn spawn_suggest_graduates_task(ctx: serenity::Context, state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(24 * 3600));
        interval.tick().await;

        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping daily graduation suggestions task");
                    break;
                }
                _ = interval.tick() => {
                    run_suggest_graduates_once(&ctx, &state).await;
                }
            }
        }
    });
}

async fn run_suggest_graduates_once(ctx: &serenity::Context, state: &AppState) {
    let (Some(guild_id_raw), Some(new_in_town_raw)) = (
        state.config.guild_id,
        state.config.welcome_new_in_town_role_id,
    ) else {
        return;
    };

    let settings = db::settings::get_guild_settings(&state.pool, guild_id_raw)
        .await
        .ok()
        .flatten();

    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(state.config.welcome_graduation_threshold);

    let report_channel = settings
        .as_ref()
        .and_then(|s| s.welcome_wagon_report_channel_id)
        .and_then(from_db_id)
        .or_else(|| {
            state
                .config
                .welcome_wagon_report_channel_id
                .and_then(std::num::NonZeroU64::new)
        })
        .map(ChannelId::from);

    let Some(report_channel) = report_channel else {
        info!("Skipping daily graduation suggestions: WELCOME_WAGON_REPORT_CHANNEL_ID is not set.");
        return;
    };

    let role_id = RoleId::new(new_in_town_raw);
    let new_members: Vec<(u64, String)> = ctx
        .cache
        .guild(GuildId::new(guild_id_raw))
        .map(|g| {
            g.members
                .values()
                .filter(|m| !m.user.bot && m.roles.contains(&role_id))
                .map(|m| (m.user.id.get(), m.display_name().to_string()))
                .collect()
        })
        .unwrap_or_default();

    let counts = match db::activity::get_all_message_counts(&state.pool).await {
        Ok(c) => c,
        Err(err) => {
            error!(error = %err, "Failed to load activity counts for graduation suggestions");
            return;
        }
    };

    let suggestions: Vec<(String, i64)> = new_members
        .into_iter()
        .filter_map(|(uid, name)| {
            let count = counts.get(&uid).copied().unwrap_or(0);
            (count >= threshold).then_some((name, count))
        })
        .collect();

    if suggestions.is_empty() {
        return;
    }

    for (idx, chunk) in suggestions.chunks(25).enumerate() {
        let title = if idx == 0 {
            "🎓 Graduation Suggestions".to_string()
        } else {
            format!("🎓 Graduation Suggestions (cont. {})", idx + 1)
        };
        let mut embed = CreateEmbed::new()
            .title(title)
            .description(format!(
                "The following members have reached at least **{threshold} messages** and may be ready for graduation:"
            ))
            .color(Color::GOLD);

        for (name, count) in chunk {
            embed = embed.field(name, format!("{count} messages"), false);
        }

        if let Err(err) = report_channel
            .send_message(
                &ctx.http,
                CreateMessage::new()
                    .embed(embed)
                    .allowed_mentions(CreateAllowedMentions::new()),
            )
            .await
        {
            error!(channel_id = report_channel.get(), error = %err, "Failed to post graduation suggestions");
        }
    }
}

/// Fallback queue poller (handles graduations queued while the bot was temporarily offline).
/// Rows are deleted ONLY after Discord confirms role removal (or reports permanent 404).
pub fn spawn_graduation_queue_task(ctx: serenity::Context, state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = state.shutdown.cancelled() => {
                    info!("Stopping graduation queue poller");
                    break;
                }
                _ = interval.tick() => {
                    process_graduation_queue_once(&ctx, &state).await;
                }
            }
        }
    });
}

async fn process_graduation_queue_once(ctx: &serenity::Context, state: &AppState) {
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

        match ctx
            .http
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
                if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
            {
                warn!(
                    user_id = uid,
                    "Queued graduation target not found in guild; removing from queue"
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
        let lines: Vec<String> = (0..10)
            .map(|i| format!("Member {i}: 100 messages"))
            .collect();
        let chunks = chunk_lines(&lines, 60);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|c| c.len() <= 60));
    }
}
