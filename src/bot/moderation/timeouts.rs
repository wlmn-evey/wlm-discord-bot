use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serenity::{Color, EditMember, Member, Timestamp};
use tracing::{error, info};

use crate::bot::action::ActionCtx;
use crate::bot::ui::{defer_modal_ephemeral, open_command_modal, reply_modal_ephemeral};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::normalize_reason;

use super::auth::{check_hierarchy, resolve_live_member};
use super::dossier_timeout::{build_timeout_modal_with_defaults, process_dossier_timeout_modal};
use super::mod_log::{ModLogCard, resolve_dm_privacy_url, send_mod_log_v2, send_timeout_dm_v2};

const TIMEOUT_MODAL_WAIT_SECS: u64 = 120;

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

/// Time out a member for a set duration (leave duration or reason blank to open a form).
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
    #[description = "How long (leave blank to pick from the form)"]
    #[min = 1]
    #[max = 40320]
    duration: Option<i64>,
    #[description = "Time unit (defaults to Minutes)"] unit: Option<TimeoutUnit>,
    #[description = "Why you're timing them out (leave blank to open the form)"]
    #[max_length = 450]
    reason: Option<String>,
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

    let cleaned_reason = reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let chosen_unit = unit.unwrap_or(TimeoutUnit::Minutes);

    let validated_duration = match duration {
        Some(dur_val) => {
            let Some(total_seconds) = chosen_unit.to_seconds(dur_val) else {
                ctx.send(
                    poise::CreateReply::default()
                        .content("Timeouts have to be between 1 minute and 28 days.")
                        .ephemeral(true),
                )
                .await?;
                return Ok(());
            };
            Some((total_seconds, chosen_unit.format_human(dur_val)))
        }
        None => None,
    };

    if let (Some((total_seconds, human_dur)), Some(raw_reason)) =
        (validated_duration.as_ref(), cleaned_reason)
    {
        let total_seconds = *total_seconds;
        let human_dur = human_dur.as_str();

        ctx.defer_ephemeral().await?;

        let safe_reason = normalize_reason(raw_reason, 450);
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

        let duration_minutes = ((total_seconds + 59) / 60).max(1);
        let case_id = match db::moderation::record_case(
            &ctx.data().pool,
            guild_id.get(),
            "timeout",
            Some(member.user.id.get()),
            Some(ctx.channel_id().get()),
            ctx.author().id.get(),
            &format!("{human_dur}: {safe_reason}"),
            "conduct",
            db::moderation::default_severity_weight("timeout"),
            Some(duration_minutes),
        )
        .await
        {
            Ok(id) => Some(id),
            Err(err) => {
                error!(
                    guild_id = guild_id.get(),
                    user_id = member.user.id.get(),
                    error = %err,
                    "Failed to record timeout case in moderation_logs"
                );
                None
            }
        };
        let _ = db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Moderation,
                "moderation.member_timed_out",
                format!("Timed out {} for {human_dur}", member.display_name()),
            )
            .target_member(member.user.id.get(), member.display_name())
            .details(serde_json::json!({
                "case_id": case_id,
                "duration_minutes": duration_minutes,
                "reason": safe_reason,
            })),
        )
        .await;

        let guild_name = ctx
            .cache()
            .guild(guild_id)
            .map(|g| g.name.to_string())
            .unwrap_or_else(|| "the server".to_string());

        let dm_status = if !notify.unwrap_or(true) {
            "Skipped"
        } else {
            let privacy_url = resolve_dm_privacy_url(&ctx.data(), guild_id.get()).await;
            if send_timeout_dm_v2(
                ctx.http(),
                member.user.id,
                &guild_name,
                human_dur,
                until_unix,
                &safe_reason,
                privacy_url.as_deref(),
                case_id,
            )
            .await
            {
                "DM sent"
            } else {
                "Couldn't DM (DMs off)"
            }
        };

        let mut log_card = ModLogCard::new("🔇 Member Timed Out", Color::ORANGE);
        if let Some(cid) = case_id {
            log_card = log_card.field("Case ID", format!("#{cid}"));
        }
        let log_card = log_card
            .field("Member", format!("<@{}>", member.user.id.get()))
            .field("Duration", format!("{human_dur} (ends <t:{until_unix}:R>)"))
            .field("Moderator", format!("<@{}>", ctx.author().id.get()))
            .field("DM Notice", dm_status)
            .block("Reason", &safe_reason);
        send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

        info!(target = %member.display_name(), total_seconds, by = %ctx.author().name, "Timed out member");
        ctx.say(format!(
            "🔇 Timed out **{}** for **{human_dur}** (ends <t:{until_unix}:R>) · {dm_status}.",
            member.display_name()
        ))
        .await?;
        return Ok(());
    }

    // Open Modals V2 timeout dialog when duration or reason is omitted, preserving exact duration.
    let modal_id = format!("timeout_cmd_modal_{}", ctx.id());
    let modal = build_timeout_modal_with_defaults(
        &modal_id,
        &member.user,
        validated_duration,
        cleaned_reason,
        notify.unwrap_or(true),
    );
    let Some(modal_sub) =
        open_command_modal(ctx, &modal_id, modal, TIMEOUT_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };
    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }
    let Some(actor) =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref())
            .await
            .filter(|_| modal_sub.guild_id == Some(guild_id))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Couldn't verify your permissions, so nothing was applied.",
        )
        .await;
        return Ok(());
    };
    let state = ctx.data();
    let _ = process_dossier_timeout_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &member.user,
        &actor,
        &modal_sub,
        false,
    )
    .await;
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

    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "untimeout",
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await
    {
        error!(
            guild_id = guild_id.get(),
            user_id = member.user.id.get(),
            error = %err,
            "Failed to record untimeout audit action after lifting timeout"
        );
    }
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Moderation,
            "moderation.member_untimed_out",
            format!("Lifted timeout for {}", member.display_name()),
        )
        .target_member(member.user.id.get(), member.display_name())
        .details(serde_json::json!({ "reason": safe_reason })),
    )
    .await;

    let log_card = ModLogCard::new("🔊 Member Timeout Lifted", Color::DARK_GREEN)
        .field("Member", format!("<@{}>", member.user.id.get()))
        .field("Moderator", format!("<@{}>", ctx.author().id.get()))
        .block("Reason", &safe_reason);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    ctx.say(format!(
        "🔊 Removed timeout from **{}**.",
        member.display_name()
    ))
    .await?;
    Ok(())
}
