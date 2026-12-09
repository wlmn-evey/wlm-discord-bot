use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    GuildId, Member, UserId,
};
use tracing::warn;

use crate::bot::ui::{
    button_row, container, divider, edit_v2_deferred, prefix_semantic_glyph, safe_v2_text,
    send_v2_deferred, spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::{from_db_id, truncate_chars};

use super::auth::{
    can_actor_manage_staff_notes_for, is_staff_moderator, member_is_staff_moderator,
    resolve_live_member,
};
use super::mod_log::{ModLogCard, send_mod_log_v2};

pub(super) enum NoteDeleteOutcome {
    Deleted,
    NotFound,
    Forbidden(&'static str),
}

async fn autocomplete_guild_notes<'a>(
    ctx: BotContext<'a>,
    partial: &'a str,
) -> serenity::CreateAutocompleteResponse<'a> {
    let Some(guild_id) = ctx.guild_id() else {
        return serenity::CreateAutocompleteResponse::new();
    };
    if !is_staff_moderator(ctx).await {
        return serenity::CreateAutocompleteResponse::new();
    }
    let actor = ctx.author_member().await;
    let q = partial.trim();
    let rows = db::notes::list_recent_guild_notes(
        &ctx.data().pool,
        guild_id.get(),
        (!q.is_empty()).then_some(q),
        25,
    )
    .await
    .unwrap_or_default();
    let state = ctx.data();
    let choices: Vec<serenity::AutocompleteChoice<'a>> = rows
        .into_iter()
        .filter(|n| {
            let Some(actor_ref) = actor.as_deref() else {
                return false;
            };
            let Some(uid) = from_db_id(n.user_id) else {
                return true;
            };
            can_actor_manage_staff_notes_for(
                ctx.cache(),
                guild_id,
                actor_ref,
                UserId::new(uid.get()),
                &state,
            )
            .is_ok()
        })
        .map(|n| {
            let label = truncate_chars(&format!("#{} ({}) {}", n.id, n.author_name, n.content), 95);
            serenity::AutocompleteChoice::new(label, n.id as u64)
        })
        .collect();
    serenity::CreateAutocompleteResponse::new().set_choices(choices)
}

pub(super) async fn delete_note_and_log(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    actor: &Member,
    note_id: i64,
    only_for_user: Option<u64>,
) -> Result<NoteDeleteOutcome, BotError> {
    let Some(existing) =
        db::notes::get_note_by_id(&ctx.data().pool, guild_id.get(), note_id).await?
    else {
        return Ok(NoteDeleteOutcome::NotFound);
    };
    if let Some(uid) = only_for_user
        && existing.user_id != uid as i64
    {
        return Ok(NoteDeleteOutcome::NotFound);
    }
    if let Some(target_uid) = from_db_id(existing.user_id)
        && let Err(msg) = can_actor_manage_staff_notes_for(
            ctx.cache(),
            guild_id,
            actor,
            UserId::new(target_uid.get()),
            &ctx.data(),
        )
    {
        return Ok(NoteDeleteOutcome::Forbidden(msg));
    }

    let deleted = match only_for_user {
        Some(uid) => {
            db::notes::delete_note_for_user(&ctx.data().pool, guild_id.get(), uid, note_id).await?
        }
        None => db::notes::delete_note(&ctx.data().pool, guild_id.get(), note_id).await?,
    };
    let Some(deleted) = deleted else {
        return Ok(NoteDeleteOutcome::NotFound);
    };

    let actor_id = actor.user.id.get();
    let target_uid = from_db_id(deleted.user_id).map(|n| n.get());
    let preserved = truncate_chars(&deleted.content, 300);
    let author_label = from_db_id(deleted.author_id)
        .map(|id| format!("<@{}>", id.get()))
        .unwrap_or_else(|| deleted.author_name.clone());
    if let Err(err) = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note_deleted",
        target_uid,
        None,
        actor_id,
        &format!("Staff note #{note_id} deleted"),
    )
    .await
    {
        warn!(
            guild_id = guild_id.get(),
            note_id,
            error = %err,
            "Failed to record note_deleted audit action after deleting staff note"
        );
    }
    // Metadata only — never persist private staff note content in admin_audit_logs.
    let mut audit = audit_entry_for_user(
        &actor.user,
        guild_id.get(),
        AuditCategory::Moderation,
        "moderation.note_deleted",
        format!("Deleted staff note #{note_id}"),
    )
    .details(serde_json::json!({ "note_id": note_id }));
    if let Some(uid) = target_uid {
        audit = audit.target_member(uid, format!("User {uid}"));
    }
    let _ = db::admin_audit::record(&ctx.data().pool, audit).await;

    let mut log_card = ModLogCard::new(
        format!("🗑️ Staff Note #{note_id} Deleted"),
        Color::DARK_GREY,
    )
    .field("Deleted By", format!("<@{actor_id}>"))
    .field("Original Author", author_label);
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    log_card = log_card.block("Original Note", &preserved);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;
    Ok(NoteDeleteOutcome::Deleted)
}

/// Delete a staff note by its ID (with search autocomplete and confirmation).
#[poise::command(slash_command, guild_only)]
pub async fn delnote(
    ctx: BotContext<'_>,
    #[description = "Note to delete (search by ID, author, or text)"]
    #[min = 1]
    #[autocomplete = "autocomplete_guild_notes"]
    id: i64,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    if !is_staff_moderator(ctx).await {
        ctx.say("Only moderators can delete staff notes.").await?;
        return Ok(());
    }
    let Some(actor) = resolve_live_member(ctx, guild_id, ctx.author().id, None).await else {
        ctx.say("Couldn't verify your server roles right now.")
            .await?;
        return Ok(());
    };

    let state = ctx.data();
    let Some(existing) = db::notes::get_note_by_id(&state.pool, guild_id.get(), id).await? else {
        ctx.say(format!("Couldn't find a staff note with ID `#{id}`."))
            .await?;
        return Ok(());
    };
    if let Some(target_uid) = from_db_id(existing.user_id)
        && let Err(msg) = can_actor_manage_staff_notes_for(
            ctx.cache(),
            guild_id,
            &actor,
            UserId::new(target_uid.get()),
            &state,
        )
    {
        ctx.say(msg).await?;
        return Ok(());
    }

    let inv_id = ctx.id();
    let confirm_id = format!("delnote_confirm_{inv_id}");
    let cancel_id = format!("delnote_cancel_{inv_id}");
    let target_line = from_db_id(existing.user_id)
        .map(|uid| format!("<@{}>", uid.get()))
        .unwrap_or_else(|| "Unknown member".to_string());
    let author_line = from_db_id(existing.author_id)
        .map(|uid| format!("<@{}>", uid.get()))
        .unwrap_or_else(|| existing.author_name.clone());
    let preview = truncate_chars(&existing.content, 300);

    let confirm_card = vec![container(
        Color::RED,
        vec![
            text(format!("### ⚠️ Confirm Deleting Staff Note #{id}")),
            divider(),
            text(safe_v2_text(
                &format!(
                    "**Member:** {target_line} · **Author:** {author_line}\n\n> {preview}\n\n\
                     This permanently deletes the note and records the deletion in `#mod-log`.\n\
                     -# Confirmation expires in 30 seconds."
                ),
                1_200,
            )),
            divider(),
            button_row(vec![
                CreateButton::new(confirm_id.clone())
                    .label(format!("Delete Note #{id}"))
                    .style(ButtonStyle::Danger),
                CreateButton::new(cancel_id.clone())
                    .label("Cancel")
                    .style(ButtonStyle::Secondary),
            ]),
        ],
    )];
    send_v2_deferred(ctx, confirm_card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let c_id = confirm_id.clone();
    let x_id = cancel_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == c_id || cid == x_id
        })
        .timeout(Duration::from_secs(30))
        .stream();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);

    let confirmed_comp = loop {
        let click = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = click else {
            break None;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the moderator who ran `/delnote` can confirm this.",
            );
            continue;
        }
        if comp.guild_id != Some(guild_id) {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "This confirmation only works in the server where you ran `/delnote`.",
            );
            continue;
        }
        if comp.data.custom_id.as_str() == cancel_id {
            let cancelled = vec![container(
                Color::DARK_GREY,
                vec![text(format!(
                    "✅ Deletion cancelled — staff note **#{id}** was kept."
                ))],
            )];
            let _ = update_v2_component(ctx.http(), &comp, cancelled, CreateAllowedMentions::new())
                .await;
            return Ok(());
        }
        break Some(comp);
    };

    let Some(comp) = confirmed_comp else {
        let expired = vec![container(
            Color::DARK_GREY,
            vec![text(format!(
                "⏱️ Confirmation timed out — staff note **#{id}** was kept."
            ))],
        )];
        edit_v2_deferred(ctx, expired, CreateAllowedMentions::new()).await;
        return Ok(());
    };

    let gcfg = state.guild_config(guild_id.get()).await;
    let live_actor = resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
    let Some(live_actor) =
        live_actor.filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
    else {
        let revoked = vec![container(
            Color::ORANGE,
            vec![text(
                "⚠️ **Permissions Changed**\nYour moderator permissions changed, so nothing was deleted.",
            )],
        )];
        let _ = update_v2_component(ctx.http(), &comp, revoked, CreateAllowedMentions::new()).await;
        return Ok(());
    };

    let (color, result_text) =
        match delete_note_and_log(ctx, guild_id, &live_actor, id, None).await? {
            NoteDeleteOutcome::Deleted => (
                Color::DARK_GREEN,
                format!("🗑️ Deleted staff note **#{id}** and logged it to `#mod-log`."),
            ),
            NoteDeleteOutcome::NotFound => (
                Color::BLURPLE,
                format!("ℹ️ Staff note **#{id}** was already deleted."),
            ),
            NoteDeleteOutcome::Forbidden(msg) => {
                (Color::ORANGE, prefix_semantic_glyph(Color::ORANGE, msg))
            }
        };
    let done_card = vec![container(color, vec![text(result_text)])];
    let _ = update_v2_component(ctx.http(), &comp, done_card, CreateAllowedMentions::new()).await;
    Ok(())
}
