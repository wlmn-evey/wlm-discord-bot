use std::pin::Pin;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateInteractionResponse, CreateInteractionResponseMessage, CreateModal,
    EditInteractionResponse, GuildId, InputTextStyle, Member, ModalInteraction,
    ModalInteractionCollector, User,
};
use tracing::{error, warn};

use crate::bot::BotContext;
use crate::bot::ui::{
    ModalValues, V2_COLLECTOR_MAX_SECS, edit_v2_deferred, modal_note, modal_text_input,
    revoked_access_card, spawn_ephemeral_click_notice,
};
use crate::db;
use crate::serde_snowflake::truncate_chars;

use super::auth::{member_can_timeout, member_is_staff_moderator, resolve_live_member};
use super::dossier::build_dossier_card;
use super::dossier_timeout::{build_dossier_timeout_modal, process_dossier_timeout_modal};
use super::dossier_warn::{build_warn_modal, process_warn_modal};

const DOSSIER_IDLE_SECS: u64 = 180;
const MODAL_WAIT_SECS: u64 = 120;
const FIELD_NOTE_BODY: &str = "dossier_note_body";

pub(super) struct DossierActionButtons {
    pub note_id: String,
    pub warn_id: String,
    pub timeout_id: String,
    pub allow_timeout: bool,
}

pub(super) enum ModalActionOutcome {
    Refreshed(Option<Box<Member>>),
    NoRefresh,
}

#[derive(Clone, Copy)]
enum PendingModalKind {
    Note,
    Warn,
    Timeout,
}

struct PendingDossierModal<'a> {
    kind: PendingModalKind,
    stream: Pin<Box<dyn Stream<Item = ModalInteraction> + Send + 'a>>,
    deadline: tokio::time::Instant,
}

enum LoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

pub(super) async fn run_dossier_action_loop(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    mut buttons: DossierActionButtons,
) {
    let caller_id = ctx.author().id;
    let state = ctx.data();
    let note_f = buttons.note_id.clone();
    let warn_f = buttons.warn_id.clone();
    let timeout_f = buttons.timeout_id.clone();

    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == note_f || cid == warn_f || cid == timeout_f
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingDossierModal<'_>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => LoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => LoopEvent::Stop,
                comp_opt = comp_stream.next() => match comp_opt {
                    Some(c) => LoopEvent::Component(c),
                    None => LoopEvent::Stop,
                },
                modal_res = tokio::time::timeout_at(pm.deadline, pm.stream.next()) => match modal_res {
                    Ok(Some(m)) => LoopEvent::Modal(m),
                    _ => LoopEvent::ModalExpired,
                },
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => LoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, comp_stream.next()) => match res {
                    Ok(Some(c)) => LoopEvent::Component(c),
                    _ => LoopEvent::Stop,
                },
            },
        };

        match event {
            LoopEvent::Stop => break,
            LoopEvent::ModalExpired => {
                pending_modal = None;
            }
            LoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the staff member who opened this dossier can use its action bar.",
                    );
                    continue;
                }
                if comp.guild_id != Some(guild_id) {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "This dossier action is only valid inside the originating server.",
                    );
                    continue;
                }
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
                else {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your staff permissions changed; please run `/dossier` again.",
                    );
                    revoked = true;
                    break;
                };

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);

                // Drop any previously dismissed modal wait immediately so the user is never blocked.
                pending_modal = None;
                seq = seq.wrapping_add(1);
                let cid = comp.data.custom_id.as_str();

                if cid == buttons.note_id {
                    let modal_id = format!("dossier_note_modal_{}_{seq}", ctx.id());
                    let modal = build_note_modal(&modal_id, user);
                    pending_modal = open_modal_nonblocking(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Note,
                    )
                    .await;
                } else if cid == buttons.warn_id {
                    if user.bot() || user.id == caller_id {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You cannot issue a warning to this account.",
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_warn_modal_{}_{seq}", ctx.id());
                    let modal = build_warn_modal(&modal_id, user);
                    pending_modal = open_modal_nonblocking(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Warn,
                    )
                    .await;
                } else if cid == buttons.timeout_id {
                    if !buttons.allow_timeout {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You need Discord's `MODERATE_MEMBERS` permission to timeout members.",
                        );
                        continue;
                    }
                    if user.bot() || user.id == caller_id {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You cannot timeout yourself or a bot account.",
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_timeout_modal_{}_{seq}", ctx.id());
                    let modal = build_dossier_timeout_modal(&modal_id, user);
                    pending_modal = open_modal_nonblocking(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Timeout,
                    )
                    .await;
                }
            }
            LoopEvent::Modal(modal_sub) => {
                let Some(kind) = pending_modal.take().map(|pm| pm.kind) else {
                    continue;
                };
                if !defer_modal(ctx.http(), &modal_sub).await {
                    continue;
                }
                if modal_sub.guild_id != Some(guild_id) {
                    reply_modal(
                        ctx.http(),
                        &modal_sub,
                        "This modal submission is only valid inside the originating server.",
                    )
                    .await;
                    continue;
                }
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state))
                else {
                    reply_modal(
                        ctx.http(),
                        &modal_sub,
                        "Your staff permissions changed; this action was not applied.",
                    )
                    .await;
                    revoked = true;
                    break;
                };

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);

                let outcome = match kind {
                    PendingModalKind::Note => {
                        process_note_modal(ctx, guild_id, user, &actor, &modal_sub).await
                    }
                    PendingModalKind::Warn => {
                        process_warn_modal(ctx, guild_id, user, &actor, &modal_sub).await
                    }
                    PendingModalKind::Timeout => {
                        process_dossier_timeout_modal(ctx, guild_id, user, &actor, &modal_sub).await
                    }
                };

                if let ModalActionOutcome::Refreshed(fresh_member) = outcome
                    && let Ok(updated) = build_dossier_card(
                        ctx,
                        guild_id,
                        user,
                        Some(&buttons),
                        fresh_member.map(|m| *m),
                    )
                    .await
                {
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
            }
        }
    }

    let still_mod_on_exit = !revoked
        && ctx
            .cache()
            .guild(guild_id)
            .and_then(|g| g.members.get(&caller_id).cloned())
            .is_some_and(|m| member_is_staff_moderator(ctx.cache(), guild_id, &m, &state));

    if !still_mod_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your staff permissions changed; this dossier has been closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok(final_card) = build_dossier_card(ctx, guild_id, user, None, None).await {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
}

async fn open_modal_nonblocking<'a>(
    ctx: BotContext<'a>,
    comp: &ComponentInteraction,
    modal_id: &str,
    modal: CreateModal<'_>,
    kind: PendingModalKind,
) -> Option<PendingDossierModal<'a>> {
    let expected = modal_id.to_string();
    let caller_id = ctx.author().id;
    let stream = ModalInteractionCollector::new(ctx.serenity_context())
        .filter(move |m| m.data.custom_id.as_str() == expected && m.user.id == caller_id)
        .timeout(Duration::from_secs(MODAL_WAIT_SECS + 5))
        .stream();

    if let Err(err) = comp
        .create_response(ctx.http(), CreateInteractionResponse::Modal(modal))
        .await
    {
        warn!(modal_id, error = %err, "Failed to open dossier V2 modal");
        return None;
    }

    Some(PendingDossierModal {
        kind,
        stream: Box::pin(stream),
        deadline: tokio::time::Instant::now() + Duration::from_secs(MODAL_WAIT_SECS),
    })
}

async fn defer_modal(http: &serenity::Http, modal: &ModalInteraction) -> bool {
    modal
        .create_response(
            http,
            CreateInteractionResponse::Defer(
                CreateInteractionResponseMessage::new().ephemeral(true),
            ),
        )
        .await
        .is_ok()
}

pub(super) async fn reply_modal(
    http: &serenity::Http,
    modal: &ModalInteraction,
    text: impl Into<String>,
) {
    let _ = modal
        .edit_response(
            http,
            EditInteractionResponse::new()
                .content(text.into())
                .allowed_mentions(CreateAllowedMentions::new()),
        )
        .await;
}

fn build_note_modal<'a>(modal_id: &'a str, user: &User) -> CreateModal<'a> {
    CreateModal::new(modal_id, "Add Staff Note").components(vec![
        modal_note(format!(
            "Recording a private staff note for **{}** (`{}`).",
            user.display_name(),
            user.id.get()
        )),
        modal_text_input(
            "Staff Note",
            "Visible only to staff in /dossier, /notes, and the Staff Dashboard.",
            FIELD_NOTE_BODY,
            InputTextStyle::Paragraph,
            Some("Enter concise context for other moderators...".into()),
            None,
            true,
            450,
        ),
    ])
}

async fn process_note_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> ModalActionOutcome {
    let vals = ModalValues::extract(&modal_sub.data.components);
    let Some(raw) = vals.text(FIELD_NOTE_BODY) else {
        reply_modal(ctx.http(), modal_sub, "Staff note content cannot be blank.").await;
        return ModalActionOutcome::NoRefresh;
    };
    let safe_text = truncate_chars(raw, 450);
    let author_name = live_actor.display_name().to_string();

    let inserted = match db::notes::add_note(
        &ctx.data().pool,
        guild_id.get(),
        user.id.get(),
        live_actor.user.id.get(),
        &author_name,
        &safe_text,
    )
    .await
    {
        Ok(row) => row,
        Err(err) => {
            error!(user_id = user.id.get(), error = %err, "Failed to save dossier staff note");
            reply_modal(
                ctx.http(),
                modal_sub,
                "Database error saving staff note; please try again.",
            )
            .await;
            return ModalActionOutcome::NoRefresh;
        }
    };

    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "note",
        Some(user.id.get()),
        None,
        live_actor.user.id.get(),
        &safe_text,
    )
    .await;

    reply_modal(
        ctx.http(),
        modal_sub,
        format!(
            "📝 Added staff note **#{}** and refreshed the dossier above.",
            inserted.id
        ),
    )
    .await;
    ModalActionOutcome::Refreshed(None)
}
