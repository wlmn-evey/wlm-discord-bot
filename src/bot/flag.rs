use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, CreateMessage, UserId};
use tracing::{error, warn};

use crate::bot::moderation::{is_staff_moderator, send_mod_log};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;

/// Issue a gentle warning to de-escalate a tense conversation.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn yellow(
    ctx: BotContext<'_>,
    #[description = "Internal moderation reason for logging this yellow flag"]
    #[max_length = 450]
    reason: String,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    // Acknowledge immediately to avoid Discord's 3-second timeout window.
    ctx.defer_ephemeral().await?;

    let embed = CreateEmbed::new()
        .title("A Gentle Reminder")
        .description(
            "Hey everyone, just a gentle reminder to keep our conversations constructive and welcoming. \
             Let's steer this discussion back to a more positive track. Thanks!",
        )
        .color(Color::from_rgb(250, 204, 21));

    if let Err(err) = ctx
        .channel_id()
        .send_message(ctx.http(), CreateMessage::new().embed(embed))
        .await
    {
        error!(channel_id = ctx.channel_id().get(), error = %err, "Failed to post yellow flag embed");
        ctx.say("Could not send the reminder to this channel (missing Send Messages permission).")
            .await?;
        return Ok(());
    }

    let safe_reason = normalize_reason(&reason, 450);

    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        ctx.channel_id().get(),
        ctx.author().id.get(),
        &safe_reason,
        FlagType::Yellow,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_yellow",
        None,
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title(format!("🟨 Yellow Flag Raised (#{flag_id})"))
        .color(Color::from_rgb(250, 204, 21))
        .field("Channel", format!("<#{}>", ctx.channel_id().get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "Yellow flag **#{flag_id}** has been raised and logged."
    ))
    .await?;
    Ok(())
}

/// Issue an urgent warning to the channel and DM staff immediately.
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn red(
    ctx: BotContext<'_>,
    #[description = "Reason for raising this urgent red flag"]
    #[max_length = 450]
    reason: String,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    // Defer before posting + DMing multiple staff members so interaction never times out.
    ctx.defer_ephemeral().await?;

    let channel_embed = CreateEmbed::new()
        .title("Attention Required")
        .description(
            "This conversation has become inappropriate. Please cease the current discussion immediately. \
             Moderators have been notified and will be here shortly.",
        )
        .color(Color::RED);

    if let Err(err) = ctx
        .channel_id()
        .send_message(ctx.http(), CreateMessage::new().embed(channel_embed))
        .await
    {
        error!(channel_id = ctx.channel_id().get(), error = %err, "Failed to post red flag embed");
        ctx.say("Could not send the alert to this channel (missing Send Messages permission).")
            .await?;
        return Ok(());
    }

    let safe_reason = normalize_reason(&reason, 450);

    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        ctx.channel_id().get(),
        ctx.author().id.get(),
        &safe_reason,
        FlagType::Red,
    )
    .await?;

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_red",
        None,
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let channel_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.channels.get(&ctx.channel_id()).map(|c| c.name.clone()))
        .unwrap_or_else(|| ctx.channel_id().get().to_string());
    let jump_url = format!(
        "https://discord.com/channels/{}/{}",
        guild_id.get(),
        ctx.channel_id().get()
    );

    let alert_embed = CreateEmbed::new()
        .title(format!("🚨 Red Flag Alert (#{flag_id}) 🚨"))
        .description(format!(
            "A red flag was raised in `#{channel_name}` by **{}**.",
            ctx.author().display_name()
        ))
        .color(Color::DARK_RED)
        .field("Reason", &safe_reason, false)
        .field(
            "Jump to Channel",
            format!("[Click Here]({jump_url})"),
            false,
        );

    send_mod_log(ctx.http(), ctx.data(), guild_id, alert_embed.clone()).await;

    let mut notified = 0usize;
    let notify_ids = ctx.data().config.flag_notify_user_ids.clone();
    for uid in &notify_ids {
        match UserId::new(*uid).create_dm_channel(ctx.http()).await {
            Ok(dm) => {
                if let Err(err) = dm
                    .send_message(ctx.http(), CreateMessage::new().embed(alert_embed.clone()))
                    .await
                {
                    warn!(user_id = uid, error = %err, "Could not DM staff member for red flag");
                } else {
                    notified += 1;
                }
            }
            Err(err) => {
                warn!(user_id = uid, error = %err, "Could not open DM channel with staff member");
            }
        }
    }

    ctx.say(format!(
        "Red flag **#{flag_id}** has been raised, logged, and sent to {notified}/{} staff member(s).",
        notify_ids.len()
    ))
    .await?;
    Ok(())
}
