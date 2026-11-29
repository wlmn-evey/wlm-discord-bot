use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed, EditMember, Member, Timestamp};
use tracing::{error, info};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy, send_mod_log};

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum TimeoutUnit {
    #[name = "Minutes"]
    Minutes,
    #[name = "Hours"]
    Hours,
    #[name = "Days"]
    Days,
}

impl TimeoutUnit {
    /// Convert to duration in seconds (up to Discord's 28-day ceiling, clamping exact `28 Days`
    /// slightly under 28 days so clock/network latency never triggers a Discord 400).
    fn to_seconds(self, amount: i64) -> Option<i64> {
        let factor = match self {
            TimeoutUnit::Minutes => 60,
            TimeoutUnit::Hours => 3_600,
            TimeoutUnit::Days => 86_400,
        };
        let total = amount.checked_mul(factor)?;
        const MAX_28_DAYS_SECS: i64 = 28 * 86_400;
        if !(60..=MAX_28_DAYS_SECS).contains(&total) {
            return None;
        }
        Some(total.min(MAX_28_DAYS_SECS - 30))
    }

    fn format_human(self, amount: i64) -> String {
        let label = match self {
            TimeoutUnit::Minutes => {
                if amount == 1 {
                    "minute"
                } else {
                    "minutes"
                }
            }
            TimeoutUnit::Hours => {
                if amount == 1 {
                    "hour"
                } else {
                    "hours"
                }
            }
            TimeoutUnit::Days => {
                if amount == 1 {
                    "day"
                } else {
                    "days"
                }
            }
        };
        format!("{amount} {label}")
    }
}

/// Time out a member for a set duration (up to 28 days).
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MODERATE_MEMBERS",
    required_bot_permissions = "MODERATE_MEMBERS",
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn timeout(
    ctx: BotContext<'_>,
    #[description = "Member to time out"] member: Member,
    #[description = "How long (e.g. 10, 2, 7)"]
    #[min = 1]
    #[max = 40320]
    duration: i64,
    #[description = "Time unit (defaults to Minutes)"] unit: Option<TimeoutUnit>,
    #[description = "Why you're timing them out"]
    #[max_length = 450]
    reason: String,
    #[description = "Send them a DM notice (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let unit = unit.unwrap_or(TimeoutUnit::Minutes);
    let Some(total_seconds) = unit.to_seconds(duration) else {
        ctx.send(
            poise::CreateReply::default()
                .content("Timeouts have to be between 1 minute and 28 days.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let human_dur = unit.format_human(duration);
    let until_dt = Utc::now() + Duration::seconds(total_seconds);
    let until_unix = until_dt.timestamp();
    let until_ts = Timestamp::from_unix_timestamp(until_unix)
        .map_err(|err| anyhow::anyhow!("invalid timeout timestamp: {err}"))?;

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .disable_communication_until(until_ts)
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to timeout member");
        ctx.say("Couldn't time them out. Make sure I have Moderate Members permission and a higher role.")
            .await?;
        return Ok(());
    }

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let dm_status = if !notify.unwrap_or(true) {
        "Skipped"
    } else {
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .say(
                    ctx.http(),
                    format!(
                        "You've been timed out in **{guild_name}** for **{human_dur}** (ends <t:{until_unix}:R>).\n**Reason:** {safe_reason}"
                    ),
                )
                .await
                .is_ok(),
            Err(_) => false,
        };
        if sent {
            "DM sent"
        } else {
            "Couldn't DM (DMs off)"
        }
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "timeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("{human_dur}: {safe_reason}"),
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔇 Member Timed Out")
        .color(Color::ORANGE)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field(
            "Duration",
            format!("{human_dur} (ends <t:{until_unix}:R>)"),
            true,
        )
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    info!(target = %member.display_name(), total_seconds, by = %ctx.author().name, "Timed out member");
    ctx.say(format!(
        "🔇 Timed out **{}** for **{human_dur}** (ends <t:{until_unix}:R>) · {dm_status}.",
        member.display_name()
    ))
    .await?;
    Ok(())
}

/// End a member's timeout early.
#[poise::command(
    slash_command,
    guild_only,
    required_permissions = "MODERATE_MEMBERS",
    required_bot_permissions = "MODERATE_MEMBERS",
    default_member_permissions = "MODERATE_MEMBERS"
)]
pub async fn untimeout(
    ctx: BotContext<'_>,
    #[description = "Member to unmute"] member: Member,
    #[description = "Why you're lifting the timeout (optional)"]
    #[max_length = 450]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    let is_timed_out = member
        .communication_disabled_until
        .is_some_and(|ts| ts.unix_timestamp() > Utc::now().timestamp());
    if !is_timed_out {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "ℹ️ **{}** isn't timed out right now.",
                    member.display_name()
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;
    let safe_reason = reason
        .as_deref()
        .map(|r| normalize_reason(r, 450))
        .unwrap_or_else(|| "Timeout lifted early".to_string());

    if let Err(err) = guild_id
        .edit_member(
            ctx.http(),
            member.user.id,
            EditMember::new()
                .enable_communication()
                .audit_log_reason(&safe_reason),
        )
        .await
    {
        error!(user_id = member.user.id.get(), error = %err, "Failed to lift timeout");
        ctx.say("Couldn't remove their timeout. Make sure I have Moderate Members permission and a higher role.")
            .await?;
        return Ok(());
    }

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "untimeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let log_embed = CreateEmbed::new()
        .title("🔊 Member Timeout Lifted")
        .color(Color::DARK_GREEN)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field("Reason", &safe_reason, false);
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    ctx.say(format!(
        "🔊 Removed timeout from **{}**.",
        member.display_name()
    ))
    .await?;
    Ok(())
}
