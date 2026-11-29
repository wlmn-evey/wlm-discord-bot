use poise::serenity_prelude as serenity;
use serenity::{Color, Member, User, UserId};
use tracing::{error, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{normalize_reason, parse_snowflake};

use super::auth::check_hierarchy;
use super::mod_log::{ModLogCard, send_ban_dm_v2, send_kick_dm_v2, send_mod_log_v2};

/// Kick a member from the server (and optionally DM them first).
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
    #[description = "Why they're being kicked"]
    #[max_length = 450]
    reason: String,
    #[description = "DM them before kicking (default: true)"] notify: Option<bool>,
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
        "Skipped"
    } else if send_kick_dm_v2(ctx.http(), member.user.id, &guild_name, &safe_reason).await {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
    };

    if let Err(err) = guild_id
        .kick(ctx.http(), member.user.id, Some(&safe_reason))
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to kick member");
        ctx.say("Couldn't kick them. Make sure I have Kick Members permission and a higher role.")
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

    let log_card = ModLogCard::new("👢 Member Kicked", Color::DARK_ORANGE)
        .field(
            "Member",
            format!("{} (`{}`)", member.display_name(), member.user.id.get()),
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .field("DM Notice", dm_status)
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    ctx.say(format!(
        "👢 Kicked **{}** · {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// Ban someone from the server (also works by user ID if they left).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn ban(
    ctx: BotContext<'_>,
    #[description = "Who to ban (works by user ID if they left)"] user: User,
    #[description = "Why they're being banned"]
    #[max_length = 450]
    reason: String,
    #[description = "Days of recent messages to delete (0-7)"]
    #[min = 0]
    #[max = 7]
    delete_days: Option<u8>,
    #[description = "DM them first if they're still here (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if user.id == ctx.author().id {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't ban yourself.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    if user.id == ctx.framework().bot_id() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't ban this bot.")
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
            ctx.say("Couldn't check their server roles right now because of a Discord hiccup. Try again in a moment.")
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
            "Not in server (banned by ID)"
        } else {
            "Skipped"
        }
    } else if send_ban_dm_v2(ctx.http(), user.id, &guild_name, &safe_reason).await {
        "DM sent"
    } else {
        "Couldn't DM (DMs off)"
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
        ctx.say("Couldn't ban them. Make sure I have Ban Members permission and a higher role.")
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

    let mut log_card = ModLogCard::new("🔨 User Banned", Color::DARK_RED)
        .field("User", format!("{display_name} (`{}`)", user.id.get()))
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .field("DM Notice", dm_status);
    if dmd > 0 {
        let day_word = if dmd == 1 { "day" } else { "days" };
        log_card = log_card.field("Message Purge", format!("{dmd} {day_word}"));
    }
    log_card = log_card.block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    let purge_note = if dmd > 0 {
        format!(", deleted {dmd}d of messages")
    } else {
        String::new()
    };
    ctx.say(format!(
        "🔨 Banned **{display_name}** (`{}`){purge_note} · {dm_status}.",
        user.id.get()
    ))
    .await?;
    Ok(())
}

/// Unban someone by their Discord user ID.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "BAN_MEMBERS",
    required_bot_permissions = "BAN_MEMBERS",
    default_member_permissions = "BAN_MEMBERS"
)]
pub async fn unban(
    ctx: BotContext<'_>,
    #[description = "Discord user ID to unban"] user_id: String,
    #[description = "Why you're unbanning them (optional)"]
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
                    .content(format!("That doesn't look like a valid user ID: {msg}"))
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
            "Couldn't unban `{}`. Double-check that they're currently banned and I have Ban Members permission.",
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

    let log_card = ModLogCard::new("🔓 User Unbanned", Color::DARK_GREEN)
        .field("User ID", format!("`{}` (<@{}>)", uid.get(), uid.get()))
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    ctx.say(format!("🔓 Unbanned user `{}`.", uid.get()))
        .await?;
    Ok(())
}
