use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{
    ChannelType, Color, EditChannel, EditThread, GenericChannelId, GetMessages, MessageType, User,
};
use tracing::{error, info};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::normalize_reason;

use super::channels::{ChannelPermTarget, check_channel_permissions};
use super::mod_log::{ModLogCard, send_mod_log_v2};

/// Set or turn off slowmode in a text channel, forum, or thread.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_CHANNELS",
    required_bot_permissions = "MANAGE_CHANNELS",
    default_member_permissions = "MANAGE_CHANNELS"
)]
pub async fn slowmode(
    ctx: BotContext<'_>,
    #[description = "Delay in seconds (0 = off, up to 21600 = 6 hours)"]
    #[min = 0]
    #[max = 21600]
    seconds: u16,
    #[description = "Channel or thread to update (defaults to here)"] channel: Option<
        GenericChannelId,
    >,
    #[description = "Reason for the mod log (optional)"]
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
                ctx.say("Slowmode only works on text channels, forums, and threads.")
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
                ctx.say("Couldn't update slowmode there. Make sure I have Manage Channels permission in that channel.")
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
                ctx.say("Couldn't update slowmode there. Make sure I have Manage Threads permission in that thread.")
                    .await?;
                return Ok(());
            }
        }
        _ => {
            ctx.say("Slowmode only works on text channels, forums, or threads.")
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

    let log_card = ModLogCard::new(
        "🐢 Channel Slowmode Updated",
        if seconds > 0 {
            Color::ORANGE
        } else {
            Color::DARK_GREEN
        },
    )
    .field("Channel", format!("<#{}>", target_id.get()))
    .field("Delay", &label)
    .field("Moderator", format!("<@{}>", ctx.author().id.get()))
    .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    info!(channel_id = target_id.get(), seconds, by = %ctx.author().name, "Updated slowmode");
    let reply = if seconds == 0 {
        format!("🐢 Turned slowmode off in <#{}>.", target_id.get())
    } else {
        format!("🐢 Slowmode in <#{}> is now **{label}**.", target_id.get())
    };
    ctx.say(reply).await?;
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

/// Delete recent messages in this channel (keeps pins and >14d messages safe).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MANAGE_MESSAGES",
    required_bot_permissions = "MANAGE_MESSAGES | READ_MESSAGE_HISTORY",
    default_member_permissions = "MANAGE_MESSAGES"
)]
pub async fn purge(
    ctx: BotContext<'_>,
    #[description = "How many messages to delete (1-100; scans up to 100 when filtering)"]
    #[min = 1]
    #[max = 100]
    count: u8,
    #[description = "Only delete messages from this person (optional)"] user: Option<User>,
    #[description = "Also delete pinned messages (default: false)"] include_pinned: Option<bool>,
    #[description = "Reason for the mod log (optional)"]
    #[max_length = 400]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let channel_id = ctx.channel_id();
    let fetch_limit = if user.is_some() { 100 } else { count };
    let fetched = match channel_id
        .messages(ctx.http(), GetMessages::new().limit(fetch_limit))
        .await
    {
        Ok(msgs) => msgs,
        Err(err) => {
            error!(channel_id = channel_id.get(), error = %err, "Failed to fetch messages for /purge");
            ctx.say(
                "Couldn't read messages here. Make sure I have Read Message History permission.",
            )
            .await?;
            return Ok(());
        }
    };

    let cutoff_unix = (Utc::now() - Duration::days(14) + Duration::minutes(5)).timestamp();
    let allow_pinned = include_pinned.unwrap_or(false);
    let target_limit = count as usize;
    let mut to_delete = Vec::new();
    let mut skipped_old = 0usize;
    let mut skipped_pinned = 0usize;
    let mut skipped_system = 0usize;

    for m in fetched {
        if to_delete.len() >= target_limit {
            break;
        }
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
        let mut skipped = Vec::new();
        if skipped_pinned > 0 {
            skipped.push(format!("{skipped_pinned} pinned"));
        }
        if skipped_old > 0 {
            skipped.push(format!("{skipped_old} older than 14 days"));
        }
        if skipped_system > 0 {
            skipped.push(format!("{skipped_system} system"));
        }
        let msg = if skipped.is_empty() {
            "Didn't find any messages to delete.".to_string()
        } else {
            format!(
                "No messages could be deleted (skipped {}).",
                skipped.join(", ")
            )
        };
        ctx.say(msg).await?;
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
        ctx.say(
            "Couldn't delete those messages. Make sure I have Manage Messages permission here.",
        )
        .await?;
        return Ok(());
    }

    let msg_word = if deleted_count == 1 {
        "message"
    } else {
        "messages"
    };
    let target_uid = user.as_ref().map(|u| u.id.get());
    let audit_detail = match &user {
        Some(u) => format!(
            "Purged {deleted_count} {msg_word} by {} ({}): {safe_reason}",
            u.name,
            u.id.get()
        ),
        None => format!("Purged {deleted_count} {msg_word}: {safe_reason}"),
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

    let mut log_card = ModLogCard::new("🧹 Messages Purged", Color::DARK_ORANGE)
        .field("Channel", format!("<#{}>", channel_id.get()))
        .field("Deleted", deleted_count.to_string())
        .field("Moderator", format!("<@{}>", ctx.author().id.get()));
    if let Some(uid) = target_uid {
        log_card = log_card.field("Filtered User", format!("<@{uid}>"));
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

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
        "🧹 Deleted **{deleted_count}** {msg_word} in <#{}>.{suffix}",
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
