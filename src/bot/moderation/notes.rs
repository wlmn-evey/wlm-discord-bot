use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionCollector,
    ComponentInteractionDataKind, CreateAllowedMentions, CreateButton, CreateComponent,
    CreateInteractionResponseFollowup, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, GuildId, ModalInteraction, User,
};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, button_row, container, defer_modal_ephemeral, divider,
    edit_v2_deferred, open_command_modal, pagination_row, reply_modal_ephemeral,
    revoked_access_card, safe_v2_text, section_thumb, select_row, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::{format_discord_timestamp, tail_chars, truncate_chars};

use super::auth::{
    cached_user_is_staff_moderator, can_actor_manage_staff_notes_for,
    can_actor_view_staff_notes_for, invoker_display_name, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};
use super::dossier_views::{build_note_modal, save_note_from_modal};
use super::notes_delete::{NoteDeleteOutcome, delete_note_and_log};

const NOTES_PER_PAGE: i64 = 10;
const NOTES_IDLE_SECS: u64 = 120;
const NOTES_MODAL_WAIT_SECS: u64 = 120;

fn resolve_target_identity(
    cache: &serenity::Cache,
    guild_id: GuildId,
    user: &User,
) -> (String, String) {
    cache
        .guild(guild_id)
        .and_then(|g| {
            g.members
                .get(&user.id)
                .map(|m| (m.display_name().to_string(), m.face()))
        })
        .unwrap_or_else(|| (user.display_name().to_string(), user.face()))
}

/// Add a private staff note to someone's profile (even if they left).
#[poise::command(slash_command, guild_only)]
pub async fn note(
    ctx: BotContext<'_>,
    #[description = "Who to leave a note on"] user: User,
    #[description = "Note text (leave blank to open a multi-line form)"]
    #[max_length = 450]
    text: Option<String>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can add staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(invoker) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Couldn't verify your server roles right now.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    if let Err(msg) =
        can_actor_manage_staff_notes_for(ctx.cache(), guild_id, &invoker, user.id, &ctx.data())
    {
        ctx.send(poise::CreateReply::default().content(msg).ephemeral(true))
            .await?;
        return Ok(());
    }

    if let Some(raw) = text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let safe_text = truncate_chars(raw, 450);
        let author_name = invoker_display_name(ctx).await;
        let (target_name, _) = resolve_target_identity(ctx.cache(), guild_id, &user);

        let inserted = db::notes::add_note(
            &ctx.data().pool,
            guild_id.get(),
            user.id.get(),
            ctx.author().id.get(),
            &author_name,
            &safe_text,
        )
        .await?;

        db::moderation::record_action(
            &ctx.data().pool,
            guild_id.get(),
            "note",
            Some(user.id.get()),
            None,
            ctx.author().id.get(),
            &format!("Staff note #{} added", inserted.id),
        )
        .await?;
        // Metadata only — never persist private staff note content in admin_audit_logs.
        let _ = db::admin_audit::record(
            &ctx.data().pool,
            audit_entry(
                ctx,
                guild_id.get(),
                AuditCategory::Moderation,
                "moderation.note_added",
                format!("Added staff note #{} to {target_name}", inserted.id),
            )
            .target_member(user.id.get(), &target_name)
            .details(serde_json::json!({ "note_id": inserted.id })),
        )
        .await;

        ctx.say(format!(
            "📝 Added staff note **#{}** to **{target_name}**.",
            inserted.id
        ))
        .await?;
        return Ok(());
    }

    let modal_id = format!("note_cmd_modal_{}", ctx.id());
    let modal = build_note_modal(&modal_id, &user);
    let Some(modal_sub) = open_command_modal(ctx, &modal_id, modal, NOTES_MODAL_WAIT_SECS).await?
    else {
        return Ok(());
    };

    if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
        return Ok(());
    }

    let state = ctx.data();
    let gcfg = state.guild_config(guild_id.get()).await;
    let live_actor =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref()).await;
    let Some(actor) = live_actor
        .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
        .filter(|_| modal_sub.guild_id == Some(guild_id))
    else {
        reply_modal_ephemeral(
            ctx.http(),
            &modal_sub,
            "Your moderator permissions changed, so nothing was saved.",
        )
        .await;
        return Ok(());
    };

    let (target_name, _) = resolve_target_identity(ctx.cache(), guild_id, &user);
    let reply = match save_note_from_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        &user,
        &actor,
        &modal_sub,
    )
    .await
    {
        Ok(note_id) => format!("📝 Added staff note **#{note_id}** to **{target_name}**."),
        Err(msg) => msg,
    };
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

#[derive(Clone, Copy)]
struct NotesControlIds<'a> {
    add_id: &'a str,
    del_id: &'a str,
    del_confirm_id: &'a str,
    del_cancel_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
}

impl<'a> NotesControlIds<'a> {
    fn with<'b>(
        self,
        can_manage: bool,
        pending_delete: Option<(i64, &'b str)>,
    ) -> NotesControls<'a, 'b> {
        NotesControls {
            add_id: self.add_id,
            del_id: self.del_id,
            del_confirm_id: self.del_confirm_id,
            del_cancel_id: self.del_cancel_id,
            prev_id: self.prev_id,
            ind_id: self.ind_id,
            next_id: self.next_id,
            can_manage,
            pending_delete,
        }
    }
}

#[derive(Clone, Copy)]
struct NotesControls<'a, 'b> {
    add_id: &'a str,
    del_id: &'a str,
    del_confirm_id: &'a str,
    del_cancel_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
    can_manage: bool,
    pending_delete: Option<(i64, &'b str)>,
}

async fn render_notes_card<'a>(
    pool: &sqlx::PgPool,
    guild_id: GuildId,
    user: &User,
    target_name: &str,
    avatar_url: &str,
    page: i64,
    controls: Option<NotesControls<'_, '_>>,
) -> Result<(Vec<CreateComponent<'a>>, i64, i64), BotError> {
    let total = db::notes::count_notes(pool, guild_id.get(), user.id.get()).await?;
    let total_pages = ((total + NOTES_PER_PAGE - 1) / NOTES_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let offset = (current_page - 1) * NOTES_PER_PAGE;

    let rows =
        db::notes::list_notes(pool, guild_id.get(), user.id.get(), NOTES_PER_PAGE, offset).await?;
    let legacy_notes = db::levels::get_user(pool, user.id.get(), guild_id.get())
        .await?
        .map(|p| p.notes)
        .filter(|s| !s.trim().is_empty());

    let mut sections = Vec::new();
    if !rows.is_empty() {
        let formatted = rows
            .iter()
            .map(|n| {
                let ts = format_discord_timestamp(&n.created_at);
                format!(
                    "**#{}** ({ts} by <@{}>): {}",
                    n.id,
                    n.author_id,
                    truncate_chars(&n.content, 260)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        sections.push(formatted);
    }
    if current_page == 1
        && let Some(legacy) = legacy_notes
    {
        sections.push(format!("**Older Notes**\n{}", tail_chars(&legacy, 1000)));
    }

    let body = if sections.is_empty() {
        format!("No staff notes recorded for **{target_name}** yet.")
    } else {
        safe_v2_text(&sections.join("\n\n"), 3_100)
    };

    let note_word = if total == 1 { "note" } else { "notes" };
    let mut children = vec![
        section_thumb(
            vec![
                format!("## 📝 Staff Notes: {target_name}"),
                format!(
                    "`{}` (`{}`) · **{total}** {note_word}",
                    user.name,
                    user.id.get()
                ),
            ],
            avatar_url.to_string(),
            Some("Member avatar".into()),
        ),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        if ctrl.can_manage || total_pages > 1 {
            children.push(divider());
        }
        if ctrl.can_manage {
            if let Some((pending_id, pending_preview)) = ctrl.pending_delete {
                children.push(text(safe_v2_text(
                    &format!(
                        "⚠️ **Confirm permanent deletion of staff note #{pending_id}?**\n> {pending_preview}\n-# This permanently removes the note and logs the deletion to `#mod-log`."
                    ),
                    500,
                )));
                children.push(button_row(vec![
                    CreateButton::new(ctrl.del_confirm_id.to_string())
                        .label(format!("Confirm Delete #{pending_id}"))
                        .style(ButtonStyle::Danger),
                    CreateButton::new(ctrl.del_cancel_id.to_string())
                        .label("Cancel")
                        .style(ButtonStyle::Secondary),
                ]));
            } else {
                children.push(button_row(vec![
                    CreateButton::new(ctrl.add_id.to_string())
                        .label("Add Note")
                        .emoji(unicode_emoji("📝"))
                        .style(ButtonStyle::Primary),
                ]));
                if !rows.is_empty() {
                    let del_opts: Vec<CreateSelectMenuOption<'a>> = rows
                        .iter()
                        .take(10)
                        .map(|n| {
                            CreateSelectMenuOption::new(
                                truncate_chars(&format!("Delete #{}: {}", n.id, n.content), 95),
                                n.id.to_string(),
                            )
                            .description("Opens confirmation before deleting this note")
                        })
                        .collect();
                    children.push(select_row(
                        CreateSelectMenu::new(
                            ctrl.del_id.to_string(),
                            CreateSelectMenuKind::String {
                                options: del_opts.into(),
                            },
                        )
                        .placeholder("Delete a note..."),
                    ));
                }
            }
        }
        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(if ctrl.can_manage {
            "-# Add or delete notes right here · Controls expire after 2m."
        } else {
            "-# Read-only view (cannot modify notes for this staff member) · Controls expire after 2m."
        }));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/notes` again for controls."
        )));
    }

    Ok((
        vec![container(Color::BLUE, children)],
        current_page,
        total_pages,
    ))
}

enum NotesLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// Read private staff notes for someone (even if they left), with inline add/delete controls.
#[poise::command(slash_command, guild_only)]
pub async fn notes(
    ctx: BotContext<'_>,
    #[description = "Who to check notes for"] user: User,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can view staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(invoker) = ctx.author_member().await else {
        ctx.send(
            poise::CreateReply::default()
                .content("Couldn't verify your server roles right now.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };
    let state = ctx.data();
    if !can_actor_view_staff_notes_for(ctx.cache(), guild_id, &invoker, user.id, &state) {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "You can't view staff notes on yourself or equal/higher-ranked staff. Only Administrators can view those.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let (target_name, avatar_url) = resolve_target_identity(ctx.cache(), guild_id, &user);
    let inv_id = ctx.id();
    let add_id = format!("notes_add_{inv_id}");
    let del_id = format!("notes_del_{inv_id}");
    let del_confirm_id = format!("notes_del_confirm_{inv_id}");
    let del_cancel_id = format!("notes_del_cancel_{inv_id}");
    let prev_id = format!("notes_prev_{inv_id}");
    let ind_id = format!("notes_ind_{inv_id}");
    let next_id = format!("notes_next_{inv_id}");
    let mut can_manage =
        can_actor_manage_staff_notes_for(ctx.cache(), guild_id, &invoker, user.id, &state).is_ok();
    let mut pending_delete: Option<(i64, String)> = None;
    let ctrl_ids = NotesControlIds {
        add_id: &add_id,
        del_id: &del_id,
        del_confirm_id: &del_confirm_id,
        del_cancel_id: &del_cancel_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let (card, mut current_page, mut total_pages) = render_notes_card(
        &state.pool,
        guild_id,
        &user,
        &target_name,
        &avatar_url,
        page.unwrap_or(1).clamp(1, 100),
        Some(ctrl_ids.with(can_manage, None)),
    )
    .await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let ids = [
        add_id.clone(),
        del_id.clone(),
        del_confirm_id.clone(),
        del_cancel_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    ];
    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(NOTES_IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => NotesLoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => NotesLoopEvent::Stop,
                c = comp_stream.next() => c.map_or(NotesLoopEvent::Stop, NotesLoopEvent::Component),
                m = pm.next() => m.map_or(NotesLoopEvent::ModalExpired, NotesLoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => NotesLoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, comp_stream.next()) => {
                    res.ok().flatten().map_or(NotesLoopEvent::Stop, NotesLoopEvent::Component)
                }
            },
        };

        match event {
            NotesLoopEvent::Stop => break,
            NotesLoopEvent::ModalExpired => pending_modal = None,
            NotesLoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the moderator who opened `/notes` can use these controls.",
                    );
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
                let Some(actor) = live_actor
                    .filter(|_| comp.guild_id == Some(guild_id))
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                    .filter(|m| {
                        can_actor_view_staff_notes_for(ctx.cache(), guild_id, m, user.id, &state)
                    })
                else {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your moderator permissions changed, so please run `/notes` again.",
                    );
                    revoked = true;
                    break;
                };

                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(NOTES_IDLE_SECS);
                can_manage = can_actor_manage_staff_notes_for(
                    ctx.cache(),
                    guild_id,
                    &actor,
                    user.id,
                    &state,
                )
                .is_ok();
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();
                if cid == add_id {
                    if let Err(err_msg) = can_actor_manage_staff_notes_for(
                        ctx.cache(),
                        guild_id,
                        &actor,
                        user.id,
                        &state,
                    ) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            err_msg,
                        );
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("notes_add_modal_{inv_id}_{seq}");
                    let modal = build_note_modal(&modal_id, &user);
                    pending_modal =
                        PendingModal::open(ctx, &comp, &modal_id, modal, (), NOTES_MODAL_WAIT_SECS)
                            .await;
                    continue;
                }

                let mut acked = false;
                let mut delete_feedback: Option<String> = None;
                if cid == del_id {
                    let selected_id = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => {
                            values.first().and_then(|v| v.parse::<i64>().ok())
                        }
                        _ => None,
                    };
                    if let Some(nid) = selected_id {
                        let _ = comp
                            .create_response(
                                ctx.http(),
                                serenity::CreateInteractionResponse::Acknowledge,
                            )
                            .await;
                        acked = true;
                        if let Err(err_msg) = can_actor_manage_staff_notes_for(
                            ctx.cache(),
                            guild_id,
                            &actor,
                            user.id,
                            &state,
                        ) {
                            pending_delete = None;
                            delete_feedback = Some(err_msg.to_string());
                        } else {
                            match db::notes::get_note_by_id(&state.pool, guild_id.get(), nid).await
                            {
                                Ok(Some(note_row)) if note_row.user_id == user.id.get() as i64 => {
                                    pending_delete =
                                        Some((nid, truncate_chars(&note_row.content, 200)));
                                }
                                Ok(_) => {
                                    pending_delete = None;
                                    delete_feedback = Some(format!(
                                        "ℹ️ Staff note **#{nid}** was already deleted."
                                    ));
                                }
                                Err(err) => {
                                    warn!(note_id = nid, error = %err, "Failed to load note for delete confirmation");
                                    pending_delete = None;
                                    delete_feedback = Some(
                                        "Couldn't load that staff note right now. Please try again."
                                            .to_string(),
                                    );
                                }
                            }
                        }
                    }
                } else if cid == del_confirm_id {
                    let _ = comp
                        .create_response(
                            ctx.http(),
                            serenity::CreateInteractionResponse::Acknowledge,
                        )
                        .await;
                    acked = true;
                    if let Some((nid, _)) = pending_delete.take() {
                        match delete_note_and_log(ctx, guild_id, &actor, nid, Some(user.id.get()))
                            .await
                        {
                            Ok(NoteDeleteOutcome::Deleted) => {
                                delete_feedback = Some(format!(
                                    "🗑️ Deleted staff note **#{nid}** and logged it to `#mod-log`."
                                ));
                            }
                            Ok(NoteDeleteOutcome::NotFound) => {
                                delete_feedback =
                                    Some(format!("ℹ️ Staff note **#{nid}** was already deleted."));
                            }
                            Ok(NoteDeleteOutcome::Forbidden(msg)) => {
                                delete_feedback = Some(msg.to_string());
                            }
                            Err(err) => {
                                warn!(note_id = nid, error = %err, "Failed to delete staff note inline");
                                delete_feedback = Some(
                                    "Couldn't delete that staff note right now. Please try again."
                                        .to_string(),
                                );
                            }
                        }
                    }
                } else if cid == del_cancel_id {
                    pending_delete = None;
                } else if cid == prev_id {
                    pending_delete = None;
                    current_page = (current_page - 1).max(1);
                } else if cid == next_id {
                    pending_delete = None;
                    current_page = (current_page + 1).min(total_pages);
                }

                let pending_ref = pending_delete
                    .as_ref()
                    .map(|(nid, text)| (*nid, text.as_str()));
                match render_notes_card(
                    &state.pool,
                    guild_id,
                    &user,
                    &target_name,
                    &avatar_url,
                    current_page,
                    Some(ctrl_ids.with(can_manage, pending_ref)),
                )
                .await
                {
                    Ok((updated, p, tp)) => {
                        current_page = p;
                        total_pages = tp;
                        if acked {
                            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                        } else {
                            let _ = update_v2_component(
                                ctx.http(),
                                &comp,
                                updated,
                                CreateAllowedMentions::new(),
                            )
                            .await;
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed to refresh /notes page");
                        if !acked {
                            spawn_ephemeral_click_notice(
                                ctx.serenity_context().http.clone(),
                                comp,
                                "Couldn't refresh notes right now. Try again in a moment.",
                            );
                            continue;
                        }
                    }
                }
                if let Some(feedback) = delete_feedback {
                    let _ = comp
                        .create_followup(
                            ctx.http(),
                            CreateInteractionResponseFollowup::new()
                                .content(feedback)
                                .ephemeral(true)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                }
            }
            NotesLoopEvent::Modal(modal_sub) => {
                pending_modal = None;
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                    .filter(|_| modal_sub.guild_id == Some(guild_id))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your moderator permissions changed, so nothing was saved.",
                    )
                    .await;
                    revoked = true;
                    break;
                };
                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(NOTES_IDLE_SECS);
                match save_note_from_modal(
                    ActionCtx::from_command(ctx, &state),
                    guild_id,
                    &user,
                    &actor,
                    &modal_sub,
                )
                .await
                {
                    Ok(note_id) => {
                        reply_modal_ephemeral(
                            ctx.http(),
                            &modal_sub,
                            format!("📝 Added note **#{note_id}** and refreshed the list above."),
                        )
                        .await;
                        current_page = 1;
                        pending_delete = None;
                        if let Ok((updated, p, tp)) = render_notes_card(
                            &state.pool,
                            guild_id,
                            &user,
                            &target_name,
                            &avatar_url,
                            current_page,
                            Some(ctrl_ids.with(can_manage, None)),
                        )
                        .await
                        {
                            current_page = p;
                            total_pages = tp;
                            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                        }
                    }
                    Err(msg) => reply_modal_ephemeral(ctx.http(), &modal_sub, msg).await,
                }
            }
        }
    }

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_mod_on_exit = !revoked
        && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state, &exit_gcfg);

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _)) = render_notes_card(
        &state.pool,
        guild_id,
        &user,
        &target_name,
        &avatar_url,
        current_page,
        None,
    )
    .await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
