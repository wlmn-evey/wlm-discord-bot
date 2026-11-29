use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, CreateAllowedMentions, CreateEmbed, CreateMessage, RoleId, UserId,
};
use tracing::{error, warn};

use crate::bot::moderation::{
    invoker_display_name, is_staff_moderator, resolve_flag_button_row, resolve_mod_log_channel,
    send_mod_log_with_components,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::FlagType;
use crate::serde_snowflake::normalize_reason;

/// Issue a gentle warning to de-escalate a tense conversation.
#[poise::command(slash_command, guild_only)]
pub async fn yellow(
    ctx: BotContext<'_>,
    #[description = "Internal moderation reason for logging this yellow flag (not shown publicly)"]
    #[max_length = 450]
    reason: String,
    #[description = "Optional channel or thread to flag (defaults to the current channel)"]
    channel: Option<serenity::GenericChannelId>,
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

    ctx.defer_ephemeral().await?;

    let target_channel = channel.unwrap_or_else(|| ctx.channel_id());
    let embed = CreateEmbed::new()
        .title("A Gentle Reminder")
        .description(
            "Hey everyone, just a gentle reminder to keep our conversations constructive and welcoming. \
             Let's steer this discussion back to a more positive track. Thanks!",
        )
        .color(Color::from_rgb(250, 204, 21));

    let sent_msg = match target_channel
        .send_message(ctx.http(), CreateMessage::new().embed(embed))
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post yellow flag embed");
            ctx.say(
                "Could not send the reminder to that channel (missing Send Messages permission).",
            )
            .await?;
            return Ok(());
        }
    };

    let safe_reason = normalize_reason(&reason, 450);

    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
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
        Some(target_channel.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title(format!("🟨 Yellow Flag Raised (#{flag_id})"))
        .color(Color::from_rgb(250, 204, 21))
        .field("Channel", format!("<#{}>", target_channel.get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false)
        .field(
            "Jump to Message",
            format!("[Open in Discord]({})", sent_msg.link()),
            false,
        );
    send_mod_log_with_components(
        ctx.http(),
        &ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_flag_button_row(flag_id)],
    )
    .await;

    ctx.say(format!(
        "🟨 Yellow flag **#{flag_id}** has been raised in <#{}> and logged.",
        target_channel.get()
    ))
    .await?;
    Ok(())
}

/// Issue an urgent channel warning and immediately alert staff (with channel role-ping fallback).
#[poise::command(slash_command, guild_only)]
pub async fn red(
    ctx: BotContext<'_>,
    #[description = "Internal moderation reason for staff alert (NOT posted publicly in the channel)"]
    #[max_length = 450]
    reason: String,
    #[description = "Optional channel or thread to flag (defaults to the current channel)"]
    channel: Option<serenity::GenericChannelId>,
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

    ctx.defer_ephemeral().await?;

    let target_channel = channel.unwrap_or_else(|| ctx.channel_id());
    let channel_embed = CreateEmbed::new()
        .title("Attention Required")
        .description(
            "This conversation has become inappropriate. Please cease the current discussion immediately. \
             Moderators have been notified and will be here shortly.",
        )
        .color(Color::RED);

    let sent_msg = match target_channel
        .send_message(ctx.http(), CreateMessage::new().embed(channel_embed))
        .await
    {
        Ok(m) => m,
        Err(err) => {
            error!(channel_id = target_channel.get(), error = %err, "Failed to post red flag embed");
            ctx.say("Could not send the alert to that channel (missing Send Messages permission).")
                .await?;
            return Ok(());
        }
    };

    let safe_reason = normalize_reason(&reason, 450);

    let flag_id = db::warnings::add_channel_warning(
        &ctx.data().pool,
        guild_id.get(),
        target_channel.get(),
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
        Some(target_channel.get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let channel_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.viewable_channels
                .iter()
                .find(|c| c.id.get() == target_channel.get())
                .map(|c| c.base.name.to_string())
                .or_else(|| {
                    g.threads
                        .iter()
                        .find(|t| t.id.get() == target_channel.get())
                        .map(|t| t.base.name.to_string())
                })
        })
        .unwrap_or_else(|| target_channel.get().to_string());
    let invoker_name = invoker_display_name(ctx).await;

    let alert_embed = CreateEmbed::new()
        .title(format!("🚨 Red Flag Alert (#{flag_id}) 🚨"))
        .description(format!(
            "A red flag was raised in <#{}> (`#{channel_name}`) by **{invoker_name}**.",
            target_channel.get()
        ))
        .color(Color::DARK_RED)
        .field("Internal Reason", &safe_reason, false)
        .field(
            "Jump to Incident",
            format!("[Open Message]({})", sent_msg.link()),
            false,
        );

    let resolve_row = resolve_flag_button_row(flag_id);

    let mut notified = 0usize;
    let notify_ids = ctx.data().config.flag_notify_user_ids.clone();
    for uid in &notify_ids {
        match UserId::new(*uid).create_dm_channel(ctx.http()).await {
            Ok(dm) => {
                if let Err(err) = dm
                    .id
                    .widen()
                    .send_message(
                        ctx.http(),
                        CreateMessage::new()
                            .embed(alert_embed.clone())
                            .components(vec![resolve_row.clone()]),
                    )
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

    // Resolve dedicated `flag_alert_channel_id` (or fall back to `mod_log_channel_id`) so staff
    // get a visible channel alert with moderator role pings if DMs failed or alert channel is set.
    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let alert_channel = match &settings {
        Some(s) => s.resolve_opt_u64(
            s.flag_alert_channel_id,
            "flag_alert_channel_id",
            ctx.data().config.flag_alert_channel_id,
        ),
        None => ctx.data().config.flag_alert_channel_id,
    }
    .and_then(std::num::NonZeroU64::new)
    .map(|nz| ChannelId::new(nz.get()));
    let mod_log_channel = resolve_mod_log_channel(&ctx.data(), guild_id).await;

    let mod_roles: Vec<RoleId> = ctx
        .data()
        .config
        .flag_moderator_role_ids
        .iter()
        .copied()
        .map(RoleId::new)
        .collect();
    let should_ping_roles =
        alert_channel.is_some() || notified < notify_ids.len() || notify_ids.is_empty();
    let build_alert_message = |with_ping: bool| {
        let mut msg = CreateMessage::new()
            .embed(alert_embed.clone())
            .components(vec![resolve_row.clone()]);
        if with_ping && !mod_roles.is_empty() {
            let mentions = mod_roles
                .iter()
                .map(|r| format!("<@&{}>", r.get()))
                .collect::<Vec<_>>()
                .join(" ");
            msg = msg
                .content(format!(
                    "🚨 Urgent Red Flag **#{flag_id}** needs attention: {mentions}"
                ))
                .allowed_mentions(CreateAllowedMentions::new().roles(mod_roles.clone()));
        } else {
            msg = msg.allowed_mentions(CreateAllowedMentions::new());
        }
        msg
    };

    let mut channel_pinged = false;
    let mut posted_to_mod_log = false;

    if let Some(ch) = alert_channel {
        if let Err(err) = ch
            .widen()
            .send_message(ctx.http(), build_alert_message(should_ping_roles))
            .await
        {
            warn!(channel_id = ch.get(), error = %err, "Failed to post red flag alert to dedicated alert channel");
        } else {
            channel_pinged = true;
            if Some(ch) == mod_log_channel {
                posted_to_mod_log = true;
            }
        }
    }

    // If dedicated alert channel was not configured OR failed to deliver, fall back to mod-log
    // WITH role pings; otherwise log quietly in mod-log when distinct from alert_channel.
    if let Some(ml_ch) = mod_log_channel
        && !posted_to_mod_log
    {
        let fallback_ping = !channel_pinged && should_ping_roles;
        if let Err(err) = ml_ch
            .widen()
            .send_message(ctx.http(), build_alert_message(fallback_ping))
            .await
        {
            warn!(channel_id = ml_ch.get(), error = %err, "Failed to post red flag alert to mod-log channel");
        } else if !channel_pinged {
            channel_pinged = true;
        }
    }

    let fallback_note = if channel_pinged && notified < notify_ids.len() {
        " Staff channel pinged as fallback."
    } else if !channel_pinged && notified == 0 {
        " ⚠️ Warning: no staff DMs could be delivered and no alert/mod-log channel could be reached!"
    } else {
        ""
    };

    ctx.say(format!(
        "🚨 Red flag **#{flag_id}** raised in <#{}>, logged, and DM'd to {notified}/{} staff member(s).{fallback_note}",
        target_channel.get(),
        notify_ids.len()
    ))
    .await?;
    Ok(())
}
