use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, Member, User, UserId};
use tracing::{error, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};

use super::auth::{check_hierarchy, send_mod_log};

/// Kick a member from the server (DMs member before kicking so the notice can actually be delivered).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "KICK_MEMBERS",
    required_bot_permissions = "KICK_MEMBERS",
    default_member_permissions = "KICK_MEMBERS"
)]
pub async fn kick(
    ctx: BotContext<'_>,
    #[description = "Member to kick"] member: Member,
    #[description = "Reason for kicking the member"]
    #[max_length = 450]
    reason: String,
    #[description = "Send a DM before kicking (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    // DM BEFORE kicking so the bot still shares a mutual guild with the member.
    let dm_status = if !notify.unwrap_or(true) {
        "Skipped (notify=false)"
    } else {
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .say(
                    ctx.http(),
                    format!(
                        "You have been kicked from **{guild_name}**.\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    if let Err(err) = guild_id
        .kick(ctx.http(), member.user.id, Some(&safe_reason))
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to kick member");
        ctx.say("Could not kick member—verify the bot has Kick Members permission.")
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "kick",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("👢 Member Kicked")
        .color(Color::DARK_ORANGE)
        .field(
            "Member",
            format!("{} (`{}`)", member.display_name(), member.user.id.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "👢 Kicked **{}**. {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Ban a user from the server (works even if the user has already left the server).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn ban(
    ctx: BotContext<'_>,
    #[description = "User to ban (supports users who already left via ID)"] user: User,
    #[description = "Reason for banning the user"]
    #[max_length = 450]
    reason: String,
    #[description = "Days of recent messages to delete (0–7)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
    #[description = "Attempt to DM before banning if still in server (default: true)"]
    notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You cannot ban yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.id == ctx.framework().bot_id() {
        ctx.send(
            poise::CreateReply::default()
                .content("You cannot ban the bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    // If the user is currently in the guild, enforce full role hierarchy checks.
    // Fail CLOSED on any transient Discord error (only treat HTTP 404 Not Found as a hackban!).
    let current_member = match guild_id.member(ctx.http(), user.id).await {
        Ok(member) => Some(member),
        Err(serenity::Error::Http(ref http_err))
            if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            None
        }
        Err(err) => {
            warn!(user_id = user.id.get(), error = %err, "Failed to verify target membership before /ban");
            ctx.say("Could not verify that user's current server membership and role hierarchy due to a Discord API error. Please try again.")
                .await?;
            return Ok(());
        }
    };
    if let Some(ref m) = current_member
        && let Err(msg) = check_hierarchy(ctx, guild_id, m).await
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let safe_reason = normalize_reason(&reason, 450);
    let dmd = delete_days.unwrap_or(0);
    let display_name = current_member
        .as_ref()
        .map(|m| m.display_name().to_string())
        .unwrap_or_else(|| user.display_name().to_string());
    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let dm_status = if !notify.unwrap_or(true) || current_member.is_none() {
        if current_member.is_none() {
            "User not in server (hackban)"
        } else {
            "Skipped (notify=false)"
        }
    } else {
        let sent = match user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .say(
                    ctx.http(),
                    format!(
                        "You have been banned from **{guild_name}**.\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Could not DM (DMs disabled)"
        }
    };

    if let Err(err) = guild_id
        .ban(
            ctx.http(),
            user.id,
            u32::from(dmd) * 86_400,
            Some(&safe_reason),
        )
        .await
    {
        error!(user_id = user.id.get(), error = %err, "Failed to ban user");
        ctx.say("Could not ban user—verify the bot has Ban Members permission.")
            .await?;
        return Ok(());
    }

    let audit_reason = if dmd > 0 {
        format!("{safe_reason} (deleted {dmd}d of messages)")
    } else {
        safe_reason.clone()
    };
    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "ban",
        Some(user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &audit_reason,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title("🔨 User Banned")
        .color(Color::DARK_RED)
        .field(
            "User",
            format!("{display_name} (`{}`)", user.id.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    if dmd > 0 {
        log_embed = log_embed.field("Message Purge", format!("{dmd} day(s)"), true);
    }
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    let purge_note = if dmd > 0 {
        format!(" (purged {dmd}d of messages)")
    } else {
        String::new()
    };
    ctx.say(format!(
        "🔨 Banned **{display_name}** (`{}`){purge_note}. {dm_status}.",
        user.id.get()
    ))
    .await?;
    Ok(())
}

/// Unban a user by their Discord user ID.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn unban(
    ctx: BotContext<'_>,
    #[description = "Discord User ID to unban"] user_id: String,
    #[description = "Reason for unbanning"]
    #[max_length = 450]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let uid_nz = match parse_snowflake(&user_id) {
        Ok(id) => id,
        Err(msg) => {
            ctx.send(
                poise::CreateReply::default()
                    .content(format!("Invalid user ID: {msg}"))
                    .ephemeral(true),
            )
            .await?;
            return Ok(());
        }
    };

    ctx.defer_ephemeral().await?;
    let uid = UserId::new(uid_nz.get());
    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Unbanned by staff".to_string());

    if let Err(err) = ctx
        .http()
        .remove_ban(guild_id, uid, Some(&safe_reason))
        .await
    {
        error!(user_id = uid.get(), error = %err, "Failed to unban user");
        ctx.say(format!(
            "Could not unban `{}` — verify the user is currently banned and the bot has Ban Members permission.",
            uid.get()
        ))
        .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "unban",
        Some(uid.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔓 User Unbanned")
        .color(Color::DARK_GREEN)
        .field(
            "User ID",
            format!("`{}` (<@{}>)", uid.get(), uid.get()),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("🔓 Unbanned user `{}`.", uid.get()))
        .await?;
    Ok(())
}
