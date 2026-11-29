use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelType, Color, CreateEmbed, EditChannel, EditThread, GenericChannelId, GetMessages,
    MessageType, User,
};
use tracing::{error, info};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::normalize_reason;

use super::auth::send_mod_log;
use super::channels::{ChannelPermTarget, check_channel_permissions};

/// Set or clear slowmode in the current (or specified) text/forum/thread channel.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn slowmode(
    ctx: BotContext<'_>,
    #[description = "Slowmode delay in seconds (0 = off, max 21600 = 6 hours)"]
    #[min = 0]
    #[max = 21600]
    seconds: u16,
    #[description = "Target channel or thread (defaults to current channel)"] channel: Option<
        GenericChannelId,
    >,
    #[description = "Optional reason for audit log"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let target_id = channel.unwrap_or_else(|| ctx.channel_id());

    ctx.defer_ephemeral().await?;

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
        .unwrap_or_else(|| "Slowmode updated by staff".to_string());
    let rate_limit =
        ::serenity::nonmax::NonMaxU16::new(seconds).unwrap_or(::serenity::nonmax::NonMaxU16::ZERO);

    match target_id.to_channel(ctx.http(), Some(guild_id)).await {
        Ok(serenity::Channel::GuildViewable(gc)) => {
            if !matches!(gc.base.kind, ChannelType::Text | ChannelType::Forum) {
                ctx.say("Discord only supports slowmode on Text channels, Forums, and Threads (not Categories, Announcements, or Voice channels).")
                    .await?;
                return Ok(());
            }
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Channel(&gc), false)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            if let Err(err) = gc
                .id
                .edit(
                    ctx.http(),
                    EditChannel::new()
                        .rate_limit_per_user(rate_limit)
                        .audit_log_reason(&safe_reason),
                )
                .await
            {
                error!(channel_id = target_id.get(), error = %err, "Failed to update channel slowmode");
                ctx.say("Could not update slowmode—verify the bot has Manage Channels permission in that channel.")
                    .await?;
                return Ok(());
            }
        }
        Ok(serenity::Channel::GuildThread(th)) => {
            if let Err(msg) =
                check_channel_permissions(ctx, guild_id, ChannelPermTarget::Thread(&th), false)
                    .await
            {
                ctx.say(msg).await?;
                return Ok(());
            }
            if let Err(err) = th
                .id
                .edit(
                    ctx.http(),
                    EditThread::new()
                        .rate_limit_per_user(rate_limit)
                        .audit_log_reason(&safe_reason),
                )
                .await
            {
                error!(channel_id = target_id.get(), error = %err, "Failed to update thread slowmode");
                ctx.say("Could not update slowmode—verify the bot has Manage Threads permission in that thread.")
                    .await?;
                return Ok(());
            }
        }
        _ => {
            ctx.say("Slowmode can only be changed on server text channels, forums, or threads.")
                .await?;
            return Ok(());
        }
    }

    let label = format_slowmode_duration(seconds);
    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "slowmode",
        None,
        Some(target_id.get()),
        ctx.author().id.get(),
        &format!("Set slowmode to {label}: {safe_reason}"),
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🐢 Channel Slowmode Updated")
        .color(if seconds > 0 {
            Color::ORANGE
        } else {
            Color::DARK_GREEN
        })
        .field("Channel", format!("<#{}>", target_id.get()), true)
        .field("Delay", &label, true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    info!(channel_id = target_id.get(), seconds, by = %ctx.author().name, "Updated slowmode");
    ctx.say(format!(
        "🐢 Slowmode in <#{}> set to **{label}**.",
        target_id.get()
    ))
    .await?;
    Ok(())
}

fn format_slowmode_duration(seconds: u16) -> String {
    if seconds == 0 {
        return "Off".to_string();
    }
    let hours = seconds / 3600;
    let mins = (seconds % 3600) / 60;
    let secs = seconds % 60;
    let mut parts = Vec::new();
    if hours > 0 {
        parts.push(format!("{hours}h"));
    }
    if mins > 0 {
        parts.push(format!("{mins}m"));
    }
    if secs > 0 {
        parts.push(format!("{secs}s"));
    }
    parts.join(" ")
}

fn is_bulk_deletable_message_type(kind: MessageType) -> bool {
    matches!(
        kind,
        MessageType::Regular
            | MessageType::InlineReply
            | MessageType::ChatInputCommand
            | MessageType::ContextMenuCommand
            | MessageType::PinsAdd
            | MessageType::MemberJoin
            | MessageType::NitroBoost
            | MessageType::NitroTier1
            | MessageType::NitroTier2
            | MessageType::NitroTier3
            | MessageType::ChannelFollowAdd
            | MessageType::ThreadCreated
    )
}

/// Bulk-delete recent messages in the current channel (skips pins, system messages, and >14d safely).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES | READ_MESSAGE_HISTORY",
    default_member_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge(
    ctx: BotContext<'_>,
    #[description = "Number of recent messages to scan & delete (1–100)"]
    #[min = 1]
    #[max = 100]
    count: u8,
    #[description = "Optional: only delete messages from this specific user"] user: Option<User>,
    #[description = "Also delete pinned messages (default: false)"] include_pinned: Option<bool>,
    #[description = "Optional reason for the audit log"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let channel_id = ctx.channel_id();
    let fetched = match channel_id
        .messages(ctx.http(), GetMessages::new().limit(count))
        .await
    {
        Ok(msgs) => msgs,
        Err(err) => {
            error!(channel_id = channel_id.get(), error = %err, "Failed to fetch messages for /purge");
            ctx.say("Could not read channel history—verify the bot has Read Message History permission.")
                .await?;
            return Ok(());
        }
    };

    let cutoff_unix = (Utc::now() - Duration::days(14) + Duration::minutes(5)).timestamp();
    let allow_pinned = include_pinned.unwrap_or(false);
    let mut to_delete = Vec::new();
    let mut skipped_old = 0usize;
    let mut skipped_pinned = 0usize;
    let mut skipped_system = 0usize;

    for m in fetched {
        if let Some(ref filter_user) = user
            && m.author.id != filter_user.id
        {
            continue;
        }
        if !is_bulk_deletable_message_type(m.kind) {
            skipped_system += 1;
            continue;
        }
        if m.pinned() && !allow_pinned {
            skipped_pinned += 1;
            continue;
        }
        if m.timestamp.unix_timestamp() < cutoff_unix {
            skipped_old += 1;
            continue;
        }
        to_delete.push(m.id);
    }

    if to_delete.is_empty() {
        ctx.say(format!(
            "No eligible messages found to delete (skipped {skipped_pinned} pinned, {skipped_old} older than 14 days, {skipped_system} system)."
        ))
        .await?;
        return Ok(());
    }

    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 400))
        .unwrap_or_else(|| "Channel cleanup via /purge".to_string());

    let deleted_count = to_delete.len();
    let delete_res = if deleted_count == 1 {
        ctx.http()
            .delete_message(channel_id, to_delete[0], Some(&safe_reason))
            .await
    } else {
        let payload = serde_json::json!({ "messages": to_delete });
        ctx.http()
            .delete_messages(channel_id, &payload, Some(&safe_reason))
            .await
    };
    if let Err(err) = delete_res {
        error!(channel_id = channel_id.get(), error = %err, "Bulk message delete failed");
        ctx.say("Discord rejected deleting those messages—verify Manage Messages permission.")
            .await?;
        return Ok(());
    }

    let target_uid = user.as_ref().map(|u| u.id.get());
    let audit_detail = match &user {
        Some(u) => format!(
            "Purged {deleted_count} message(s) by {} ({}): {safe_reason}",
            u.name,
            u.id.get()
        ),
        None => format!("Purged {deleted_count} message(s): {safe_reason}"),
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "purge",
        target_uid,
        Some(channel_id.get()),
        ctx.author().id.get(),
        &audit_detail,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title("🧹 Messages Purged")
        .color(Color::DARK_ORANGE)
        .field("Channel", format!("<#{}>", channel_id.get()), true)
        .field("Deleted", deleted_count.to_string(), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true);
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Filtered User", format!("<@{uid}>"), true);
    }
    log_embed = log_embed.field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    let mut extras = Vec::new();
    if skipped_pinned > 0 {
        extras.push(format!("{skipped_pinned} pinned kept"));
    }
    if skipped_old > 0 {
        extras.push(format!("{skipped_old} >14d skipped"));
    }
    if skipped_system > 0 {
        extras.push(format!("{skipped_system} system skipped"));
    }
    let suffix = if extras.is_empty() {
        String::new()
    } else {
        format!(" *({})*", extras.join(", "))
    };
    ctx.say(format!(
        "🧹 Deleted **{deleted_count}** message(s) in <#{}>.{suffix}",
        channel_id.get()
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_slowmode_durations_cleanly() {
        assert_eq!(format_slowmode_duration(0), "Off");
        assert_eq!(format_slowmode_duration(45), "45s");
        assert_eq!(format_slowmode_duration(120), "2m");
        assert_eq!(format_slowmode_duration(3600), "1h");
        assert_eq!(format_slowmode_duration(3660), "1h 1m");
        assert_eq!(format_slowmode_duration(3665), "1h 1m 5s");
    }
}
