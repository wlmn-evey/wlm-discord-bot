use poise::serenity_prelude as serenity;
use serenity::{Color, CreateEmbed};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::WarningFilter;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};

use super::auth::{
    is_staff_moderator, resolve_flag_button_row, send_mod_log, send_mod_log_with_components,
};

async fn autocomplete_flags_by_state<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
    active_only: Option<bool>,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let trimmed = partial.trim();
    let search = (!trimmed.is_empty() && trimmed.parse::<i64>().is_err()).then_some(trimmed);
    let (rows, _) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            active_only,
            search,
            limit: 50,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap_or_default();
    let needle = trimmed.to_lowercase();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = rows
        .into_iter()
        .filter(|w| {
            needle.is_empty()
                || w.id.to_string().contains(&needle)
                || w.reason.to_lowercase().contains(&needle)
        })
        .take(25)
        .map(|w| {
            let label = truncate_chars(
                &format!("#{} [{}] {}", w.id, w.warning_type.to_uppercase(), w.reason),
                95,
            );
            serenity::AutocompleteChoice::new(label, w.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn autocomplete_active_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, Some(true)).await
}

async fn autocomplete_resolved_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, Some(false)).await
}

pub(super) async fn autocomplete_all_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    autocomplete_flags_by_state(ctx, partial, None).await
}

/// Resolve (close) an active channel flag or user warning by its ID.
#[poise::command(slash_command, guild_only, rename = "resolve-flag")]
pub async fn resolve_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the active flag or warning to resolve"]
    #[autocomplete = "autocomplete_active_flags"]
    id: i64,
    #[description = "Optional resolution note explaining what action was taken"]
    #[max_length = 300]
    note: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to resolve flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("No flag or warning exists with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    if !existing.is_active {
        ctx.say(format!("Flag/warning **#{id}** is already resolved."))
            .await?;
        return Ok(());
    }

    let cleaned_note = note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 300));

    let resolved = db::warnings::resolve_warning(
        &ctx.data().pool,
        guild_id.get(),
        id,
        ctx.author().id.get(),
        cleaned_note.as_deref(),
    )
    .await?;

    if !resolved {
        ctx.say(format!("Flag/warning **#{id}** was already resolved."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let audit_reason = match &cleaned_note {
        Some(n) => format!("Resolved flag/warning #{id}: {n}"),
        None => format!("Resolved flag/warning #{id}"),
    };

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_resolved",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &audit_reason,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("✅ Flag/Warning #{id} Resolved"))
        .color(Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", ctx.author().id.get()), true)
        .field(
            "Original Reason",
            normalize_reason(&existing.reason, 400),
            false,
        );
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    if let Some(n) = &cleaned_note {
        log_embed = log_embed.field("Resolution Note", n, false);
    }
    send_mod_log(ctx.http(), &ctx.data(), guild_id, log_embed).await;

    ctx.say(format!("✅ Marked flag/warning **#{id}** as resolved."))
        .await?;
    Ok(())
}

/// Reopen a previously resolved channel flag or user warning by its ID.
#[poise::command(slash_command, guild_only, rename = "reopen-flag")]
pub async fn reopen_flag(
    ctx: BotContext<'_>,
    #[description = "ID of the resolved flag or warning to reopen"]
    #[autocomplete = "autocomplete_resolved_flags"]
    id: i64,
    #[description = "Optional reason for reopening"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to reopen flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(existing) =
        db::warnings::get_warning_by_id(&ctx.data().pool, guild_id.get(), id).await?
    else {
        ctx.say(format!("No flag or warning exists with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    if existing.is_active {
        ctx.say(format!("Flag/warning **#{id}** is already active."))
            .await?;
        return Ok(());
    }

    let reopened = db::warnings::reopen_warning(&ctx.data().pool, guild_id.get(), id).await?;
    if !reopened {
        ctx.say(format!("Could not reopen flag/warning **#{id}**."))
            .await?;
        return Ok(());
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let note = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Reopened flag/warning #{id}: {}", truncate_chars(s, 300)))
        .unwrap_or_else(|| format!("Reopened flag/warning #{id}"));

    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "flag_reopened",
        target_uid,
        target_cid,
        ctx.author().id.get(),
        &note,
    )
    .await?;

    let mut log_embed = CreateEmbed::new()
        .title(format!("🔁 Flag/Warning #{id} Reopened"))
        .color(Color::ORANGE)
        .field("Reopened By", format!("<@{}>", ctx.author().id.get()), true);
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed
        .field(
            "Original Reason",
            normalize_reason(&existing.reason, 400),
            false,
        )
        .field("Details", &note, false);
    send_mod_log_with_components(
        ctx.http(),
        &ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_flag_button_row(id)],
    )
    .await;

    ctx.say(format!("🔁 Reopened flag/warning **#{id}**."))
        .await?;
    Ok(())
}
