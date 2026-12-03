use poise::serenity_prelude as serenity;
use serenity::{
    ChannelId, Color, ComponentInteraction, CreateAllowedMentions, CreateInteractionResponse,
    CreateInteractionResponseMessage, CreateModal, CreateRadioGroupOption, EditInteractionResponse,
    EditMessage, GuildId, InputTextStyle, Message, MessageFlags, MessageId, ModalInteraction,
    UserId,
};
use tracing::{error, warn};

use crate::bot::ui::{
    ModalValues, disable_button_in_v2_components, modal_note, modal_radio, modal_text_input,
};
use crate::db;
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::{from_db_id, normalize_reason, truncate_chars};
use crate::state::AppState;

use super::auth::{BTN_RESOLVE_FLAG_PREFIX, member_is_staff_moderator};
use super::mod_log::{ModLogCard, send_mod_log_v2};

pub const MODAL_RESOLVE_FLAG_PREFIX: &str = "resolve_flag_modal_";
const FIELD_OUTCOME: &str = "resolve_outcome";
const FIELD_NOTE: &str = "resolve_note";

/// Prevent moderators from resolving their own personal warnings (guild/bot owners exempt).
pub(super) fn can_actor_resolve_warning(
    cache: &serenity::Cache,
    state: &AppState,
    guild_id: GuildId,
    actor_id: UserId,
    existing: &WarningRow,
) -> bool {
    if existing.user_id != Some(actor_id.get() as i64) {
        return true;
    }
    state.config.bot_owner_ids.contains(&actor_id.get())
        || cache
            .guild(guild_id)
            .is_some_and(|g| g.owner_id == actor_id)
}

/// Disable the resolve button on EITHER a Components V2 card (preserving its full Container body
/// and link buttons) OR a pre-upgrade legacy embed message (preserving legacy link buttons too).
async fn disable_resolve_button_on_message(
    http: &serenity::Http,
    msg: &Message,
    flag_id: i64,
    label: String,
) {
    let is_v2 = msg
        .flags
        .is_some_and(|f| f.contains(MessageFlags::IS_COMPONENTS_V2));
    let target_id = format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}");
    let done_id = format!("{BTN_RESOLVE_FLAG_PREFIX}{flag_id}_done");
    let accent = is_v2.then_some(Color::DARK_GREEN);
    if let Some(updated) =
        disable_button_in_v2_components(&msg.components, &target_id, &done_id, &label, accent)
    {
        let mut edit = EditMessage::new().components(updated);
        if is_v2 {
            edit = edit
                .flags(MessageFlags::IS_COMPONENTS_V2)
                .allowed_mentions(CreateAllowedMentions::new());
        }
        let _ = msg.clone().edit(http, edit).await;
    }
}

async fn sync_resolved_flag_messages(
    http: &serenity::Http,
    row: &WarningRow,
    label: &str,
    exclude_msg_id: Option<u64>,
) {
    let mut targets: Vec<(u64, u64)> = Vec::new();
    if let (Some(ch), Some(msg)) = (
        row.log_channel_id.and_then(from_db_id),
        row.log_message_id.and_then(from_db_id),
    ) {
        targets.push((ch.get(), msg.get()));
    }
    if let (Some(ch), Some(msg)) = (
        row.alert_channel_id.and_then(from_db_id),
        row.alert_message_id.and_then(from_db_id),
    ) && !targets.contains(&(ch.get(), msg.get()))
    {
        targets.push((ch.get(), msg.get()));
    }
    for (ch_raw, msg_raw) in targets {
        if exclude_msg_id == Some(msg_raw) {
            continue;
        }
        let ch_id = ChannelId::new(ch_raw);
        let msg_id = MessageId::new(msg_raw);
        if let Ok(msg) = ch_id.widen().message(http, msg_id).await {
            disable_resolve_button_on_message(http, &msg, row.id, label.to_string()).await;
        }
    }
}

/// Sync (disable) the persisted `#mod-log` and `#flag-alerts` Resolve buttons for a warning/flag
/// when it is resolved or deleted from `/flags`, `/resolve-flag`, `/delwarn`, `/dossier`, or Web.
pub async fn sync_resolved_mod_log_button(
    http: &serenity::Http,
    row: &WarningRow,
    label: impl Into<String>,
) {
    let label = label.into();
    sync_resolved_flag_messages(http, row, &label, None).await;
}

/// Build the Modals V2 resolve dialog for any active flag or warning row (shared by `#mod-log`
/// buttons, `/flags`, and `/warnings`).
pub(super) fn build_resolve_flag_modal<'a>(
    modal_custom_id: String,
    existing: &WarningRow,
) -> CreateModal<'a> {
    let flag_id = existing.id;
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    let summary = format!(
        "**{kind} #{flag_id}** · Severity: **{}**\n**Original reason:** {}",
        existing.warning_type.to_uppercase(),
        truncate_chars(&existing.reason, 240)
    );
    CreateModal::new(modal_custom_id, format!("Resolve {kind} #{flag_id}")).components(vec![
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
    ])
}

/// Outcome of submitting a resolve-flag modal (used by `/flags` and `/warnings` inline loops too).
pub(super) enum ResolveSubmitOutcome {
    Resolved { message: String },
    AlreadyResolved { message: String },
    Failed { message: String },
}

/// Shared database + `#mod-log` resolution logic for Modals V2 resolve submissions.
pub(super) async fn execute_resolve_flag_modal(
    ctx: &serenity::Context,
    state: &AppState,
    guild_id: GuildId,
    flag_id: i64,
    actor: &serenity::Member,
    modal_sub: &ModalInteraction,
    update_source_message: bool,
) -> ResolveSubmitOutcome {
    let guild_id_raw = guild_id.get();
    let existing = match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            return ResolveSubmitOutcome::Failed {
                message: format!("Couldn't find flag or warning `#{flag_id}`."),
            };
        }
        Err(err) => {
            error!(flag_id, error = %err, "Failed to load flag during modal resolve");
            return ResolveSubmitOutcome::Failed {
                message: "Couldn't resolve that right now. Please try again.".into(),
            };
        }
    };
    let (kind, kind_lower) = if existing.user_id.is_some() {
        ("Warning", "warning")
    } else {
        ("Flag", "flag")
    };
    if !can_actor_resolve_warning(&ctx.cache, state, guild_id, actor.user.id, &existing) {
        return ResolveSubmitOutcome::Failed {
            message: "You can't resolve your own warning. Ask another moderator to review it."
                .into(),
        };
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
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
        actor.user.id.get(),
        Some(&formatted_note),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            if update_source_message && let Some(msg) = modal_sub.message.as_ref() {
                let label =
                    match db::warnings::get_warning_by_id(&state.pool, guild_id_raw, flag_id).await
                    {
                        Ok(Some(latest)) => resolved_label_from_row(ctx, guild_id, &latest),
                        _ => "Already Resolved".to_string(),
                    };
                disable_resolve_button_on_message(&ctx.http, msg, flag_id, label).await;
            }
            return ResolveSubmitOutcome::AlreadyResolved {
                message: format!("ℹ️ {kind} **#{flag_id}** was already resolved."),
            };
        }
        Err(err) => {
            error!(flag_id, error = %err, "Database error resolving flag in modal submit");
            return ResolveSubmitOutcome::Failed {
                message: "Couldn't save that right now. Please try again.".into(),
            };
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
        actor.user.id.get(),
        &format!("Resolved {kind_lower} #{flag_id}: {formatted_note}"),
    )
    .await;

    let resolved_label = format!("Resolved ({outcome_label}) by {}", actor.display_name());
    let mut synced_source_msg_id: Option<u64> = None;
    if update_source_message && let Some(msg) = modal_sub.message.as_ref() {
        synced_source_msg_id = Some(msg.id.get());
        disable_resolve_button_on_message(&ctx.http, msg, flag_id, resolved_label.clone()).await;
    }
    sync_resolved_flag_messages(&ctx.http, &existing, &resolved_label, synced_source_msg_id).await;

    let mut card = ModLogCard::new(format!("✅ {kind} #{flag_id} Resolved"), Color::DARK_GREEN)
        .field("Resolved By", format!("<@{}>", actor.user.id.get()))
        .field("Outcome", outcome_label);
    if let Some(uid) = target_uid {
        card = card.field("Member", format!("<@{uid}>"));
    }
    if let Some(cid) = target_cid {
        card = card.field("Channel", format!("<#{cid}>"));
    }
    card = card
        .field("Original Reason", normalize_reason(&existing.reason, 400))
        .block("Resolution Note", &formatted_note);
    send_mod_log_v2(&ctx.http, state, guild_id, card).await;

    ResolveSubmitOutcome::Resolved {
        message: format!(
            "✅ Marked {kind_lower} **#{flag_id}** as resolved (**{outcome_label}**)."
        ),
    }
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
        && m.guild_id == guild_id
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
    let gcfg = state.guild_config(guild_id.get()).await;
    member_is_staff_moderator(&ctx.cache, guild_id, &member, state, &gcfg).then_some(member)
}

async fn find_warning_in_active_guilds(
    state: &AppState,
    flag_id: i64,
) -> Result<Option<(GuildId, WarningRow)>, sqlx::Error> {
    for gid in state.active_guild_ids().await {
        if let Some(row) = db::warnings::get_warning_by_id(&state.pool, gid, flag_id).await? {
            return Ok(Some((GuildId::new(gid), row)));
        }
    }
    Ok(None)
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

    let (guild_id, existing) = if let Some(guild_id) = component.guild_id {
        if !state.is_guild_allowed(guild_id.get()) {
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

        let row = match db::warnings::get_warning_by_id(&state.pool, guild_id.get(), flag_id).await
        {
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
        (guild_id, row)
    } else {
        // Staff DM click from `/red` alert: resolve owning guild across active servers,
        // then verify live staff permissions in that guild before disclosing anything.
        let found = match find_warning_in_active_guilds(state, flag_id).await {
            Ok(Some(pair)) => pair,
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
                error!(error = %err, "Failed to load flag during DM button resolve");
                reply_comp_ephemeral(
                    &ctx.http,
                    component,
                    "Couldn't load that right now. Try again in a moment.",
                )
                .await;
                return;
            }
        };
        if resolve_staff_member(ctx, found.0, component.user.id, None, state)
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
        found
    };

    let kind = if existing.user_id.is_some() {
        "Warning"
    } else {
        "Flag"
    };

    if !existing.is_active {
        let label = resolved_label_from_row(ctx, guild_id, &existing);
        reply_comp_ephemeral(
            &ctx.http,
            component,
            format!("ℹ️ {kind} **#{flag_id}** is already resolved."),
        )
        .await;
        disable_resolve_button_on_message(&ctx.http, &component.message, flag_id, label).await;
        return;
    }
    if !can_actor_resolve_warning(&ctx.cache, state, guild_id, component.user.id, &existing) {
        reply_comp_ephemeral(
            &ctx.http,
            component,
            "You can't resolve your own warning. Ask another moderator to review it.",
        )
        .await;
        return;
    }

    let modal = build_resolve_flag_modal(
        format!("{MODAL_RESOLVE_FLAG_PREFIX}{}_{flag_id}", guild_id.get()),
        &existing,
    );

    if let Err(err) = component
        .create_response(&ctx.http, CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(flag_id, error = %err, "Failed to open V2 resolve-flag modal");
    }
}

/// Handle submissions from the V2 `resolve_flag_modal_<guild_id>_<id>` (or legacy `resolve_flag_modal_<id>`) dialog.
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

    let (encoded_guild_id, flag_id) = match id_str.split_once('_') {
        Some((gid_part, fid_part)) => {
            let gid = gid_part.parse::<u64>().ok().filter(|&v| v > 0);
            let fid = fid_part.parse::<i64>().ok().filter(|&id| id > 0);
            match (gid, fid) {
                (Some(g), Some(f)) => (Some(GuildId::new(g)), f),
                _ => {
                    let _ = modal
                        .edit_response(
                            &ctx.http,
                            edit_reply("That form isn't valid anymore.".into()),
                        )
                        .await;
                    return;
                }
            }
        }
        None => match id_str.parse::<i64>().ok().filter(|&id| id > 0) {
            Some(f) => (None, f),
            None => {
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        edit_reply("That form isn't valid anymore.".into()),
                    )
                    .await;
                return;
            }
        },
    };

    let guild_id = match (modal.guild_id, encoded_guild_id) {
        (Some(modal_gid), Some(enc_gid)) if modal_gid != enc_gid => {
            let _ = modal
                .edit_response(
                    &ctx.http,
                    edit_reply("This flag belongs to another server.".into()),
                )
                .await;
            return;
        }
        (Some(modal_gid), _) => modal_gid,
        (None, Some(enc_gid)) => enc_gid,
        (None, None) => match find_warning_in_active_guilds(state, flag_id).await {
            Ok(Some((gid, _))) => gid,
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
                error!(flag_id, error = %err, "Failed to resolve guild for DM flag modal");
                let _ = modal
                    .edit_response(
                        &ctx.http,
                        edit_reply("Couldn't resolve that right now. Please try again.".into()),
                    )
                    .await;
                return;
            }
        },
    };

    if !state.is_guild_allowed(guild_id.get()) {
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

    let reply =
        match execute_resolve_flag_modal(ctx, state, guild_id, flag_id, &member, modal, true).await
        {
            ResolveSubmitOutcome::Resolved { message }
            | ResolveSubmitOutcome::AlreadyResolved { message }
            | ResolveSubmitOutcome::Failed { message } => message,
        };

    let _ = modal.edit_response(&ctx.http, edit_reply(reply)).await;
}
