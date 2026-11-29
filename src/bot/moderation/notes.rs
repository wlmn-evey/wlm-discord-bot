use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateButton, CreateComponent, GuildId, ModalInteraction, User,
};
use tracing::warn;

use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, button_row, container, defer_modal_ephemeral, divider,
    edit_v2_deferred, open_command_modal, pagination_row, reply_modal_ephemeral,
    revoked_access_card, safe_v2_text, section_thumb, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::{format_discord_timestamp, from_db_id, tail_chars, truncate_chars};

use super::auth::{
    cached_user_is_staff_moderator, invoker_display_name, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};
use super::dossier_actions::{build_note_modal, save_note_from_modal};
use super::mod_log::{ModLogCard, send_mod_log_v2};

const NOTES_PER_PAGE: i64 = 10;
const NOTES_IDLE_SECS: u64 = 120;
const NOTES_MODAL_WAIT_SECS: u64 = 120;

fn resolve_target_identity(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
) -> (String, String) {
    ctx.cache()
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

    if let Some(raw) = text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        ctx.defer_ephemeral().await?;
        let safe_text = truncate_chars(raw, 450);
        let author_name = invoker_display_name(ctx).await;
        let (target_name, _) = resolve_target_identity(ctx, guild_id, &user);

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
            &safe_text,
        )
        .await?;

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
    let live_actor =
        resolve_live_member(ctx, guild_id, ctx.author().id, modal_sub.member.as_deref()).await;
    let Some(actor) = live_actor
        .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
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

    let (target_name, _) = resolve_target_identity(ctx, guild_id, &user);
    let reply = match save_note_from_modal(ctx, guild_id, &user, &actor, &modal_sub).await {
        Ok(note_id) => format!("📝 Added staff note **#{note_id}** to **{target_name}**."),
        Err(msg) => msg,
    };
    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
    Ok(())
}

async fn render_notes_card<'a>(
    pool: &sqlx::SqlitePool,
    guild_id: GuildId,
    user: &User,
    target_name: &str,
    avatar_url: &str,
    page: i64,
    controls: Option<(&str, &str, &str, &str)>,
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
        safe_v2_text(&sections.join("\n\n"), 3_200)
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

    if let Some((add_id, prev_id, ind_id, next_id)) = controls {
        children.push(divider());
        children.push(button_row(vec![
            CreateButton::new(add_id.to_string())
                .label("Add Note")
                .emoji(unicode_emoji("📝"))
                .style(ButtonStyle::Primary),
        ]));
        if total_pages > 1 {
            children.push(pagination_row(
                prev_id,
                ind_id,
                next_id,
                current_page,
                total_pages,
            ));
        }
        children.push(text(
            "-# Use `/delnote <id>` to delete a note · Controls expire after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/notes` again for buttons."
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

/// Read private staff notes for someone (even if they left).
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

    ctx.defer_ephemeral().await?;

    let (target_name, avatar_url) = resolve_target_identity(ctx, guild_id, &user);
    let inv_id = ctx.id();
    let add_id = format!("notes_add_{inv_id}");
    let prev_id = format!("notes_prev_{inv_id}");
    let ind_id = format!("notes_ind_{inv_id}");
    let next_id = format!("notes_next_{inv_id}");

    let state = ctx.data();
    let (card, mut current_page, mut total_pages) = render_notes_card(
        &state.pool,
        guild_id,
        &user,
        &target_name,
        &avatar_url,
        page.unwrap_or(1).clamp(1, 100),
        Some((&add_id, &prev_id, &ind_id, &next_id)),
    )
    .await?;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let (a_f, p_f, n_f) = (add_id.clone(), prev_id.clone(), next_id.clone());
    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == a_f || cid == p_f || cid == n_f
        })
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
                        "Only the moderator who opened `/notes` can use these buttons.",
                    );
                    continue;
                }
                let still_mod = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_is_staff_moderator(ctx.cache(), guild_id, &m, &state)
                        });
                if !still_mod {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your moderator permissions changed, so please run `/notes` again.",
                    );
                    revoked = true;
                    break;
                }

                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(NOTES_IDLE_SECS);
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();
                if cid == add_id {
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("notes_add_modal_{inv_id}_{seq}");
                    let modal = build_note_modal(&modal_id, &user);
                    pending_modal =
                        PendingModal::open(ctx, &comp, &modal_id, modal, (), NOTES_MODAL_WAIT_SECS)
                            .await;
                    continue;
                }

                if cid == prev_id {
                    current_page = (current_page - 1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }
                match render_notes_card(
                    &state.pool,
                    guild_id,
                    &user,
                    &target_name,
                    &avatar_url,
                    current_page,
                    Some((&add_id, &prev_id, &ind_id, &next_id)),
                )
                .await
                {
                    Ok((updated, p, tp)) => {
                        current_page = p;
                        total_pages = tp;
                        let _ = update_v2_component(
                            ctx.http(),
                            &comp,
                            updated,
                            CreateAllowedMentions::new(),
                        )
                        .await;
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed to refresh /notes page");
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "Couldn't refresh notes right now. Try again in a moment.",
                        );
                    }
                }
            }
            NotesLoopEvent::Modal(modal_sub) => {
                pending_modal = None;
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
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
                match save_note_from_modal(ctx, guild_id, &user, &actor, &modal_sub).await {
                    Ok(note_id) => {
                        reply_modal_ephemeral(
                            ctx.http(),
                            &modal_sub,
                            format!("📝 Added note **#{note_id}** and refreshed the list above."),
                        )
                        .await;
                        current_page = 1;
                        if let Ok((updated, p, tp)) = render_notes_card(
                            &state.pool,
                            guild_id,
                            &user,
                            &target_name,
                            &avatar_url,
                            current_page,
                            Some((&add_id, &prev_id, &ind_id, &next_id)),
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

    let still_mod_on_exit =
        !revoked && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state);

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

/// Delete a staff note by its ID.
#[poise::command(slash_command, guild_only)]
pub async fn delnote(
    ctx: BotContext<'_>,
    #[description = "ID of the note to delete"] id: i64,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators can delete staff notes.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let Some(deleted) = db::notes::delete_note(&ctx.data().pool, guild_id.get(), id).await? else {
        ctx.say(format!("Couldn't find a staff note with ID `#{id}`."))
            .await?;
        return Ok(());
    };

    let target_uid = from_db_id(deleted.user_id).map(|n| n.get());
    let preserved = truncate_chars(&deleted.content, 300);
    let author_label = from_db_id(deleted.author_id)
        .map(|id| format!("<@{}>", id.get()))
        .unwrap_or_else(|| deleted.author_name.clone());
    db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note_deleted",
        target_uid,
        None,
        ctx.author().id.get(),
        &format!("Deleted staff note #{id} (by {author_label}): {preserved}"),
    )
    .await?;

    let mut log_card = ModLogCard::new(format!("🗑️ Staff Note #{id} Deleted"), Color::DARK_GREY)
        .field("Deleted By", format!("<@{}>", ctx.author().id.get()))
        .field("Original Author", author_label);
    if let Some(uid) = target_uid {
        log_card = log_card.field("Member", format!("<@{uid}>"));
    }
    log_card = log_card.block("Original Note", &preserved);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    ctx.say(format!("🗑️ Deleted staff note **#{id}**.")).await?;
    Ok(())
}
