use poise::serenity_prelude as serenity;
use serenity::{
    Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, CreateMessage, Member, User,
};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::{FlagType, WarningFilter};
use crate::serde_snowflake::{
    format_discord_timestamp, from_db_id, normalize_reason, truncate_chars,
};

use super::auth::{
    check_hierarchy, is_staff_moderator, resolve_warning_button_row, send_mod_log,
    send_mod_log_with_components,
};
use super::flag_manage::autocomplete_all_flags;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum WarningSeverity {
    #[name = "Yellow (Gentle Warning)"]
    Yellow,
    #[name = "Red (Serious Warning)"]
    Red,
}

impl From<WarningSeverity> for FlagType {
    fn from(val: WarningSeverity) -> Self {
        match val {
            WarningSeverity::Yellow => FlagType::Yellow,
            WarningSeverity::Red => FlagType::Red,
        }
    }
}

/// Give a member a yellow or red warning, log it, and optionally DM them.
#[poise::command(slash_command, guild_only)]
pub async fn warn(
    ctx: BotContext<'_>,
    #[description = "Member to warn"] member: Member,
    #[description = "How serious the warning is"] severity: WarningSeverity,
    #[description = "Why you're warning them"]
    #[max_length = 450]
    reason: String,
    #[description = "Send them a DM notice (default: true)"] notify: Option<bool>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can give warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    if member.user.bot() {
        ctx.send(
            poise::CreateReply::default()
                .content("You can't warn a bot.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    if let Err(msg) = check_hierarchy(ctx, guild_id, &member).await {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let safe_reason = normalize_reason(&reason, 450);
    let flag_type: FlagType = severity.into();
    let warn_id = db::warnings::add_user_warning(
        &ctx.data().pool,
        guild_id.get(),
        member.user.id.get(),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
        flag_type,
    )
    .await?;

    let (total_warns, active_warns) =
        db::warnings::count_user_warnings(&ctx.data().pool, guild_id.get(), member.user.id.get())
            .await
            .unwrap_or((1, 1));

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        &format!("warn_{}", flag_type.as_str()),
        Some(member.user.id.get()),
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &safe_reason,
    )
    .await?;

    let guild_name = ctx
        .cache()
        .guild(guild_id)
        .map(|g| g.name.to_string())
        .unwrap_or_else(|| "the server".to_string());

    let (dm_color, dm_title, dm_intro) = match flag_type {
        FlagType::Yellow => (
            Color::from_rgb(250, 204, 21),
            format!("Yellow Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a gentle warning."),
        ),
        FlagType::Red => (
            Color::RED,
            format!("Red Warning from {guild_name}"),
            format!("The staff team in **{guild_name}** sent you a serious warning."),
        ),
    };

    let should_notify = notify.unwrap_or(true);
    let dm_status = if !should_notify {
        "Skipped"
    } else {
        let dm_embed = CreateEmbed::new()
            .title(dm_title)
            .description(format!("{dm_intro}\n\n**Reason:** {safe_reason}"))
            .color(dm_color);
        let sent = match member.user.id.create_dm_channel(ctx.http()).await {
            Ok(dm) => dm
                .id
                .widen()
                .send_message(ctx.http(), CreateMessage::new().embed(dm_embed))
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

    let log_embed = CreateEmbed::new()
        .title(format!("⚠️ Member Warned (#{warn_id})"))
        .color(dm_color)
        .field("Member", format!("<@{}>", member.user.id.get()), true)
        .field("Severity", flag_type.as_str().to_uppercase(), true)
        .field("Moderator", format!("<@{}>", ctx.author().id.get()), true)
        .field(
            "Warning History",
            format!("{active_warns} active · {total_warns} total"),
            true,
        )
        .field("DM Notice", dm_status, true)
        .field("Reason", &safe_reason, false);
    send_mod_log_with_components(
        ctx.http(),
        &ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_warning_button_row(warn_id)],
    )
    .await;

    let reply = if active_warns >= 3 {
        format!(
            "Logged **{}** warning **#{warn_id}** for **{}** · {dm_status}. ⚠️ Heads up: they now have **{active_warns} active** ({total_warns} total) warnings.",
            flag_type.as_str(),
            member.display_name()
        )
    } else {
        format!(
            "Logged **{}** warning **#{warn_id}** for **{}** · {dm_status} · {active_warns} active / {total_warns} total.",
            flag_type.as_str(),
            member.display_name()
        )
    };

    ctx.say(reply).await?;
    Ok(())
}

/// Check your own warnings, or look up anyone's if you're a moderator.
#[poise::command(slash_command, guild_only)]
pub async fn warnings(
    ctx: BotContext<'_>,
    #[description = "Who to check (mods only; defaults to you)"] user: Option<User>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let is_mod = is_staff_moderator(ctx).await;
    if let Some(ref target) = user
        && target.id != ctx.author().id
        && !is_mod
    {
        ctx.send(
            poise::CreateReply::default()
                .content("You can only view your own warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let target_id = user
        .as_ref()
        .map(|u| u.id)
        .unwrap_or_else(|| ctx.author().id);
    let display_name = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&target_id)
                .map(|m| m.display_name().to_string())
        })
        .unwrap_or_else(|| {
            user.as_ref()
                .map(|u| u.display_name().to_string())
                .unwrap_or_else(|| ctx.author().display_name().to_string())
        });

    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 10i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            user_id: Some(target_id.get()),
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        if page_num == 1 {
            format!("**{display_name}** doesn't have any warnings.")
        } else {
            format!("No warnings on page {page_num} (out of {total_pages}).")
        }
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let status = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                let mod_info = if is_mod {
                    format!(" · by <@{}>", w.moderator_id)
                } else {
                    String::new()
                };
                let res_info = match (&w.resolved_by, &w.resolution_note) {
                    (Some(rb), Some(note)) if is_mod => {
                        format!("\n  ↳ Resolved by <@{rb}>: _{}_", truncate_chars(note, 120))
                    }
                    (Some(rb), None) if is_mod => format!("\n  ↳ Resolved by <@{rb}>"),
                    _ => String::new(),
                };
                format!(
                    "**#{}** [{} · {}] {ts}{mod_info}: {}{res_info}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    status,
                    truncate_chars(&w.reason, 200)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("Warnings for {display_name} ({total} total)"))
        .description(description)
        .color(Color::ORANGE)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages}"
        )));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}

/// Delete a mistaken warning or flag by its ID.
#[poise::command(slash_command, guild_only)]
pub async fn delwarn(
    ctx: BotContext<'_>,
    #[description = "ID of the warning or flag to delete"]
    #[autocomplete = "autocomplete_all_flags"]
    id: i64,
    #[description = "Why you're deleting it (optional)"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can delete warnings or flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(deleted) =
        db::warnings::soft_delete_warning(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("Couldn't find a warning or flag with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    let (kind, kind_lower) = if deleted.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let target_uid = deleted.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = deleted.channel_id.and_then(from_db_id).map(|n| n.get());
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Deleted {kind_lower} #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| {
            format!(
                "Deleted {kind_lower} #{id} ({})",
                truncate_chars(&deleted.reason, 200)
            )
        });

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "warn_deleted",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &why,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("🗑️ {kind} #{id} Deleted"))
        .color(Color::DARK_GREY)
        .field("Deleted By", format!("<@{}>", ctx.author().id.get()), true);
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed.field(
        "Original Reason",
        normalize_reason(&deleted.reason, 400),
        false,
    );
    if let Some(rm_reason) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        log_embed = log_embed.field("Removal Reason", truncate_chars(rm_reason, 300), false);
    }
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("🗑️ Deleted {kind_lower} **#{id}**."))
        .await?;
    Ok(())
}
