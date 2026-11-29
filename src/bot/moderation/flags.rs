use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, CreateActionRow, CreateAllowedMentions, CreateButton,
    CreateEmbed, CreateEmbedFooter, CreateInteractionResponse, CreateInteractionResponseMessage,
    EditInteractionResponse, GuildId,
};
use tracing::{error, warn};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::{FlagType, WarningFilter};
use crate::serde_snowflake::{
    format_discord_timestamp, from_db_id, normalize_reason, truncate_chars,
};
use crate::state::AppState;

use super::auth::{
    BTN_RESOLVE_FLAG_PREFIX, is_staff_moderator, member_is_staff_moderator,
    resolve_flag_button_row, send_mod_log, send_mod_log_with_components,
};
use super::warnings::WarningSeverity;

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum FlagStatusFilter {
    #[name = "Active Only"]
    Active,
    #[name = "Resolved Only"]
    Resolved,
    #[name = "All"]
    All,
}

/// Handle one-click `resolve_flag_<id>` button interactions from `#mod-log` or `/red` alerts.
pub async fn handle_resolve_flag_button(
    ctx: &serenity::Context,
    component: &ComponentInteraction,
    state: &AppState,
) {
    let Some(id_str) = component
        .data
        .custom_id
        .strip_prefix(BTN_RESOLVE_FLAG_PREFIX)
    else {
        return;
    };
    let Ok(flag_id) = id_str.parse::<i64>() else {
        return;
    };
    let Some(guild_id_raw) = state.config.guild_id else {
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);

    if let Err(err) = component
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(error = %err, "Failed to defer resolve-flag button");
        return;
    }

    // Verify the clicking user is a moderator in the configured guild (works in both guild & DM clicks!).
    let member = match guild_id.member(&ctx.http, component.user.id).await {
        Ok(m) => m,
        Err(_) => {
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content("You must be a staff moderator in the server to resolve flags."),
                )
                .await;
            return;
        }
    };
    if !member_is_staff_moderator(&ctx.cache, guild_id, &member, state) {
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new()
                    .content("You do not have permission to resolve flags."),
            )
            .await;
        return;
    }

    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new()
                        .content(format!("Flag/warning `#{flag_id}` was not found.")),
                )
                .await;
            return;
        }
        Err(err) => {
            error!(error = %err, "Failed to load flag during button resolve");
            let _ = component
                .edit_response(
                    &ctx.http,
                    EditInteractionResponse::new().content("Database error resolving flag."),
                )
                .await;
            return;
        }
    };

    let disable_stale_button = |label: String| {
        CreateActionRow::Buttons(vec![
            CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}_done"))
                .label(truncate_chars(&label, 80))
                .style(ButtonStyle::Secondary)
                .disabled(true),
        ])
    };

    if !existing.is_active {
        let _ = component
            .message
            .clone()
            .edit(
                &ctx.http,
                serenity::EditMessage::new()
                    .components(vec![disable_stale_button("Already Resolved".to_string())]),
            )
            .await;
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content(format!(
                    "ℹ️ Flag/warning **#{flag_id}** is already resolved."
                )),
            )
            .await;
        return;
    }

    let updated = db::warnings::resolve_warning(
        &state.pool,
        guild_id_raw,
        flag_id,
        component.user.id.get(),
        Some("Resolved via alert button"),
    )
    .await
    .unwrap_or(false);

    if !updated {
        let _ = component
            .message
            .clone()
            .edit(
                &ctx.http,
                serenity::EditMessage::new()
                    .components(vec![disable_stale_button("Already Resolved".to_string())]),
            )
            .await;
        let _ = component
            .edit_response(
                &ctx.http,
                EditInteractionResponse::new().content(format!(
                    "ℹ️ Flag/warning **#{flag_id}** was already resolved."
                )),
            )
            .await;
        return;
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id_raw,
        "flag_resolved",
        target_uid,
        target_cid,
        component.user.id.get(),
        &format!("Resolved flag/warning #{flag_id} via alert button"),
    )
    .await;

    // Disable the button on the alert message so other staff immediately see it was handled.
    let disabled_row = disable_stale_button(format!("Resolved by {}", member.display_name()));
    let _ = component
        .message
        .clone()
        .edit(
            &ctx.http,
            serenity::EditMessage::new().components(vec![disabled_row]),
        )
        .await;

    let mut log_embed = CreateEmbed::new()
        .title(format!("✅ Flag/Warning #{flag_id} Resolved"))
        .color(Color::DARK_GREEN)
        .field(
            "Resolved By",
            format!("<@{}>", component.user.id.get()),
            true,
        );
    if let Some(uid) = target_uid {
        log_embed = log_embed.field("Member", format!("<@{uid}>"), true);
    }
    if let Some(cid) = target_cid {
        log_embed = log_embed.field("Channel", format!("<#{cid}>"), true);
    }
    log_embed = log_embed.field(
        "Original Reason",
        normalize_reason(&existing.reason, 400),
        false,
    );
    send_mod_log(&ctx.http, state, guild_id, log_embed).await;

    let _ = component
        .edit_response(
            &ctx.http,
            EditInteractionResponse::new().content(format!(
                "✅ Marked flag/warning **#{flag_id}** as resolved."
            )),
        )
        .await;
}

async fn autocomplete_flags_by_state<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
    active_only: Option<bool>,
) -> serenity::CreateAutocompleteResponse {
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
    let choices: Vec<serenity::AutocompleteChoice> = rows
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
            serenity::AutocompleteChoice::new(label, w.id)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

async fn autocomplete_active_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    autocomplete_flags_by_state(ctx, partial, Some(true)).await
}

async fn autocomplete_resolved_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    autocomplete_flags_by_state(ctx, partial, Some(false)).await
}

pub(super) async fn autocomplete_all_flags<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse {
    autocomplete_flags_by_state(ctx, partial, None).await
}

/// List channel flags and user warnings with optional filters and pagination.
#[poise::command(slash_command, guild_only)]
pub async fn flags(
    ctx: BotContext<'_>,
    #[description = "Filter by status (default: Active Only)"] status: Option<FlagStatusFilter>,
    #[description = "Filter by severity"] severity: Option<WarningSeverity>,
    #[description = "Page number (15 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You do not have permission to view flags.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let active_only = match status.unwrap_or(FlagStatusFilter::Active) {
        FlagStatusFilter::Active => Some(true),
        FlagStatusFilter::Resolved => Some(false),
        FlagStatusFilter::All => None,
    };
    let sev_str = severity.map(|s| FlagType::from(s).as_str());
    let page_num = page.unwrap_or(1).clamp(1, 100);
    let per_page = 15i64;
    let offset = (page_num - 1) * per_page;

    let (rows, total) = db::warnings::list_warnings_filtered(
        &ctx.data().pool,
        guild_id.get(),
        &WarningFilter {
            active_only,
            severity: sev_str,
            limit: per_page,
            offset,
            ..Default::default()
        },
    )
    .await?;
    let total_pages = ((total + per_page - 1) / per_page).max(1);

    let description = if rows.is_empty() {
        "✅ No matching flags or warnings found!".to_string()
    } else {
        let joined = rows
            .iter()
            .map(|w| {
                let scope = match (w.user_id, w.channel_id) {
                    (Some(uid), Some(cid)) => format!("User <@{uid}> in <#{cid}>"),
                    (Some(uid), None) => format!("User <@{uid}>"),
                    (None, Some(cid)) => format!("Channel <#{cid}>"),
                    _ => "Server".to_string(),
                };
                let state_tag = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                let ts = format_discord_timestamp(&w.created_at);
                format!(
                    "**#{}** [{} · {state_tag}] {scope} · by <@{}> ({ts}) — {}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    w.moderator_id,
                    truncate_chars(&w.reason, 140),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        truncate_chars(&joined, 3900)
    };

    let embed = CreateEmbed::new()
        .title(format!("🚩 Flags & Warnings ({total} matching)"))
        .description(description)
        .color(Color::RED)
        .footer(CreateEmbedFooter::new(format!(
            "Page {page_num} of {total_pages} · Use /resolve-flag or /reopen-flag"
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
    send_mod_log(ctx.http(), ctx.data(), guild_id, log_embed).await;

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
        ctx.data(),
        guild_id,
        log_embed,
        vec![resolve_flag_button_row(id)],
    )
    .await;

    ctx.say(format!("🔁 Reopened flag/warning **#{id}**."))
        .await?;
    Ok(())
}
