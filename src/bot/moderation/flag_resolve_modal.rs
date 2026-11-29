use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, CreateActionRow, CreateAllowedMentions, CreateButton,
    CreateComponent, CreateEmbed, CreateInteractionResponse, CreateInteractionResponseMessage,
    CreateModal, CreateRadioGroupOption, EditInteractionResponse, EditMessage, GuildId,
    InputTextStyle, ModalInteraction, UserId,
};
use tracing::{error, warn};

use crate::bot::ui::{ModalValues, modal_note, modal_radio, modal_text_input};
use crate::db;
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
use crate::state::AppState;

use super::auth::{BTN_RESOLVE_FLAG_PREFIX, member_is_staff_moderator, send_mod_log};

pub const MODAL_RESOLVE_FLAG_PREFIX: &str = "resolve_flag_modal_";
const FIELD_OUTCOME: &str = "resolve_outcome";
const FIELD_NOTE: &str = "resolve_note";

fn disabled_resolve_row<'a>(flag_id: i64, label: String) -> CreateComponent<'a> {
    CreateComponent::ActionRow(CreateActionRow::Buttons(
        vec![
            CreateButton::new(format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}_done"))
                .label(truncate_chars(&label, 80))
                .style(ButtonStyle::Secondary)
                .disabled(true),
        ]
        .into(),
    ))
}

fn resolved_label_from_row(ctx: &serenity::Context, guild_id: GuildId, row: &WarningRow) -> String {
    let outcome = row
        .resolution_note
        .as_deref()
        .and_then(|n| n.strip_prefix('['))
        .and_then(|rest| rest.split(']').next())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolver = row.resolved_by.and_then(from_db_id).and_then(|nz| {
        let uid = UserId::new(nz.get());
        ctx.cache
            .guild(guild_id)
            .and_then(|g| g.members.get(&uid).map(|m| m.display_name().to_string()))
    });
    match (outcome, resolver) {
        (Some(out), Some(name)) => format!("Resolved ({out}) by {name}"),
        (None, Some(name)) => format!("Resolved by {name}"),
        (Some(out), None) => format!("Resolved ({out})"),
        (None, None) => "Already Resolved".to_string(),
    }
}

async fn resolve_staff_member(
    ctx: &serenity::Context,
    guild_id: GuildId,
    user_id: UserId,
    interaction_member: Option<&serenity::Member>,
    state: &AppState,
) -> Option<serenity::Member> {
    let member = if let Some(m) = interaction_member
        && m.user.id == user_id
    {
        m.clone()
    } else if let Some(cached) = ctx
        .cache
        .guild(guild_id)
        .and_then(|g| g.members.get(&user_id).cloned())
    {
        cached
    } else {
        guild_id.member(&ctx.http, user_id).await.ok()?
    };
    member_is_staff_moderator(&ctx.cache, guild_id, &member, state).then_some(member)
}

async fn reply_comp_ephemeral(
    http: &serenity::Http,
    component: &ComponentInteraction,
    content: impl Into<String>,
) {
    let _ = component
        .create_response(
            http,
            CreateInteractionResponse::Message(
                CreateInteractionResponseMessage::new()
                    .content(content.into())
                    .ephemeral(true)
                    .allowed_mentions(CreateAllowedMentions::new()),
            ),
        )
        .await;
}

/// Handle `resolve_flag_<id>` button clicks from `#mod-log` or `/red` alerts (guild or staff DM)
/// by opening a Modals V2 resolution dialog (outcome RadioGroup + optional Paragraph note).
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
    let Some(flag_id) = id_str.parse::<i64>().ok().filter(|&id| id > 0) else {
        reply_comp_ephemeral(&ctx.http, component, "That button isn't valid anymore.").await;
        return;
    };
    let Some(guild_id_raw) = state.config.guild_id else {
        reply_comp_ephemeral(
            &ctx.http,
            component,
            "This server isn't fully set up to resolve flags yet.",
        )
        .await;
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);

    // Allow clicks in the configured guild OR in staff DMs (`None`), but reject foreign guilds.
    if component.guild_id.is_some_and(|g| g != guild_id) {
        reply_comp_ephemeral(&ctx.http, component, "This flag belongs to another server.").await;
        return;
    }

    if resolve_staff_member(
        ctx,
        guild_id,
        component.user.id,
        component.member.as_deref(),
        state,
    )
    .await
    .is_none()
    {
        reply_comp_ephemeral(
            &ctx.http,
            component,
            "Only moderators can resolve flags or warnings.",
        )
        .await;
        return;
    }

    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            reply_comp_ephemeral(
                &ctx.http,
                component,
                format!("Couldn't find flag or warning `#{flag_id}`."),
            )
            .await;
            return;
        }
        Err(err) => {
            error!(error = %err, "Failed to load flag during button resolve");
            reply_comp_ephemeral(
                &ctx.http,
                component,
                "Couldn't load that right now. Try again in a moment.",
            )
            .await;
            return;
        }
    };

    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };

    if !existing.is_active {
        let label = resolved_label_from_row(ctx, guild_id, &existing);
        reply_comp_ephemeral(
            &ctx.http,
            component,
            format!("ℹ️ {kind} **#{flag_id}** is already resolved."),
        )
        .await;
        let _ = component
            .message
            .clone()
            .edit(
                &ctx.http,
                EditMessage::new().components(vec![disabled_resolve_row(flag_id, label)]),
            )
            .await;
        return;
    }

    let summary = format!(
        "**{kind} #{flag_id}** · Severity: **{}**\n**Original reason:** {}",
        existing.warning_type.to_uppercase(),
        truncate_chars(&existing.reason, 240)
    );
    let modal = CreateModal::new(
        format!("{MODAL_RESOLVE_FLAG_PREFIX}{flag_id}"),
        format!("Resolve {kind} #{flag_id}"),
    )
    .components(vec![
        modal_note(summary),
        modal_radio(
            "Outcome",
            format!("How was this {kind_lower} handled?"),
            FIELD_OUTCOME,
            vec![
                CreateRadioGroupOption::new("Addressed", "addressed")
                    .description("Sorted out or cooled down")
                    .default_selection(true),
                CreateRadioGroupOption::new("False Alarm", "false_alarm")
                    .description("Nothing to worry about or a misunderstanding"),
                CreateRadioGroupOption::new("Escalated", "escalated")
                    .description("Led to a warning, timeout, kick, or ban"),
            ],
            true,
        ),
        modal_text_input(
            "Note (optional)",
            "Saved to mod history and posted in #mod-log.",
            FIELD_NOTE,
            InputTextStyle::Paragraph,
            Some("e.g. Chatted in DMs and got things back on track...".into()),
            None,
            false,
            300,
        ),
    ]);

    if let Err(err) = component
        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(flag_id, error = %err, "Failed to open V2 resolve-flag modal");
    }
}

/// Handle submissions from the V2 `resolve_flag_modal_<id>` dialog.
pub async fn handle_resolve_flag_modal(
    ctx: &serenity::Context,
    modal: &ModalInteraction,
    state: &AppState,
) {
    let Some(id_str) = modal.data.custom_id.strip_prefix(MODAL_RESOLVE_FLAG_PREFIX) else {
        return;
    };
    if let Err(err) = modal
        .create_response(
            &ctx.http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
    {
        warn!(custom_id = %modal.data.custom_id, error = %err, "Failed to defer resolve-flag modal");
        return;
    }

    let edit_reply = |content: String| {
        EditInteractionResponse::new()
            .content(content)
            .allowed_mentions(CreateAllowedMentions::new())
    };

    let Some(flag_id) = id_str.parse::<i64>().ok().filter(|&id| id > 0) else {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("That form isn't valid anymore.".into()),
            )
            .await;
        return;
    };
    let Some(guild_id_raw) = state.config.guild_id else {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("This server isn't fully set up to resolve flags yet.".into()),
            )
            .await;
        return;
    };
    let guild_id = GuildId::new(guild_id_raw);

    if modal.guild_id.is_some_and(|g| g != guild_id) {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("This flag belongs to another server.".into()),
            )
            .await;
        return;
    }

    // Re-verify live staff moderator status on submit (never rely solely on modal open check).
    let Some(member) =
        resolve_staff_member(ctx, guild_id, modal.user.id, modal.member.as_deref(), state).await
    else {
        let _ = modal
            .edit_response(
                &ctx.http,
                edit_reply("Only moderators can resolve flags or warnings.".into()),
            )
            .await;
        return;
    };

    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply(format!("Couldn't find flag or warning `#{flag_id}`.")),
                )
                .await;
            return;
        }
        Err(err) => {
            error!(flag_id, error = %err, "Failed to load flag during modal resolve");
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply("Couldn't resolve that right now. Please try again.".into()),
                )
                .await;
            return;
        }
    };
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };

    let vals = ModalValues::extract(&modal.data.components);
    let outcome_label = match vals.radio(FIELD_OUTCOME) {
        Some("false_alarm") => "False Alarm",
        Some("escalated") => "Escalated",
        _ => "Addressed",
    };
    let formatted_note = match vals.text(FIELD_NOTE) {
        Some(note) => truncate_chars(&format!("[{outcome_label}] {note}"), 300),
        None => format!("[{outcome_label}]"),
    };

    match db::warnings::resolve_warning(
        &state.pool,
        guild_id_raw,
        flag_id,
        modal.user.id.get(),
        Some(&formatted_note),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            // Preserve the winning moderator's outcome & attribution rather than clobbering it.
            let label =
                match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
                    Ok(Some(latest)) => resolved_label_from_row(ctx, guild_id, &latest),
                    _ => "Already Resolved".to_string(),
                };
            if let Some(msg) = modal.message.as_ref() {
                let _ = msg
                    .clone()
                    .edit(
                        &ctx.http,
                        EditMessage::new().components(vec![disabled_resolve_row(flag_id, label)]),
                    )
                    .await;
            }
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply(format!("ℹ️ {kind} **#{flag_id}** was already resolved.")),
                )
                .await;
            return;
        }
        Err(err) => {
            error!(flag_id, error = %err, "Database error resolving flag in modal submit");
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply("Couldn't save that right now. Please try again.".into()),
                )
                .await;
            return;
        }
    }

    let target_uid = existing.user_id.and_then(from_db_id).map(|n| n.get());
    let target_cid = existing.channel_id.and_then(from_db_id).map(|n| n.get());
    let _ = db::moderation::record_action(
        &state.pool,
        guild_id_raw,
        "flag_resolved",
        target_uid,
        target_cid,
        modal.user.id.get(),
        &format!("Resolved {kind_lower} #{flag_id}: {formatted_note}"),
    )
    .await;

    if let Some(msg) = modal.message.as_ref() {
        let disabled = disabled_resolve_row(
            flag_id,
            format!("Resolved ({outcome_label}) by {}", member.display_name()),
        );
        let _ = msg
            .clone()
            .edit(&ctx.http, EditMessage::new().components(vec![disabled]))
            .await;
    }

    let mut log_embed = CreateEmbed::new()
        .title(format!("✅ {kind} #{flag_id} Resolved"))
        .color(Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", modal.user.id.get()), true)
        .field("Outcome", outcome_label, true);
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
        .field("Resolution Note", &formatted_note, false);
    send_mod_log(&ctx.http, state, guild_id, log_embed).await;

    let _ = modal
        .edit_response(
            &ctx.http,
            edit_reply(format!(
                "✅ Marked {kind_lower} **#{flag_id}** as resolved (**{outcome_label}**)."
            )),
        )
        .await;
}
