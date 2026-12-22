use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateInteractionResponse, CreateInteractionResponseFollowup,
    EditInteractionResponse, GuildId, Member, ModalInteraction, User,
};
use tracing::warn;

use crate::bot::BotContext;
use crate::bot::action::ActionCtx;
use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, defer_modal_ephemeral, edit_v2_deferred,
    reply_modal_ephemeral, revoked_access_card, spawn_ephemeral_click_notice,
};
use crate::bot::welcome_wagon::member_has_welcome_wagon_permission_with_config;
use crate::db::warnings::WarningRow;

use super::auth::{
    cached_user_is_staff_moderator, can_actor_manage_staff_notes_for, check_hierarchy_for_actor,
    member_can_timeout, member_is_staff_moderator, resolve_live_member,
};
use super::dossier::build_dossier_card;
use super::dossier_timeout::{
    build_dossier_timeout_modal, build_dossier_untimeout_modal, process_dossier_timeout_modal,
    process_dossier_untimeout_modal,
};
use super::dossier_views::{
    DossierTab, build_note_modal, handle_dossier_approve, handle_dossier_graduate,
    save_note_from_modal,
};
use super::dossier_warn::{build_warn_modal, process_warn_modal};
use super::flag_resolve_modal::{
    ResolveSubmitOutcome, build_resolve_flag_modal, can_actor_resolve_warning,
    execute_resolve_flag_modal,
};

const DOSSIER_IDLE_SECS: u64 = 180;
const MODAL_WAIT_SECS: u64 = 120;

pub(super) struct DossierActionButtons {
    pub tab_id: String,
    pub resolve_id: String,
    pub note_id: String,
    pub warn_id: String,
    pub timeout_id: String,
    pub untimeout_id: String,
    pub approve_id: String,
    pub graduate_id: String,
    pub allow_timeout: bool,
    pub allow_graduate: bool,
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
    Untimeout,
    ResolveWarn(i64),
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
    mut active_warns: Vec<WarningRow>,
) {
    let caller_id = ctx.author().id;
    let state = ctx.data();
    let ids = [
        buttons.tab_id.clone(),
        buttons.resolve_id.clone(),
        buttons.note_id.clone(),
        buttons.warn_id.clone(),
        buttons.timeout_id.clone(),
        buttons.untimeout_id.clone(),
        buttons.approve_id.clone(),
        buttons.graduate_id.clone(),
    ];

    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut tab = DossierTab::Overview;
    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_, PendingModalKind>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
    let mut revoked = false;
    // Retain a REST-resolved snapshot of the target member when absent from Serenity's cache so
    // Warn / Timeout / Untimeout buttons still work without false "isn't in the server anymore" errors.
    let mut resolved_member: Option<Member> = match ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned())
    {
        Some(m) => Some(m),
        None => guild_id.member(ctx.http(), user.id).await.ok(),
    };

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => LoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => LoopEvent::Stop,
                c = comp_stream.next() => c.map_or(LoopEvent::Stop, LoopEvent::Component),
                m = pm.next() => m.map_or(LoopEvent::ModalExpired, LoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => LoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, comp_stream.next()) => {
                    res.ok().flatten().map_or(LoopEvent::Stop, LoopEvent::Component)
                }
            },
        };

        match event {
            LoopEvent::Stop => break,
            LoopEvent::ModalExpired => pending_modal = None,
            LoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the moderator who opened this dossier can use its controls.",
                    );
                    continue;
                }
                if comp.guild_id != Some(guild_id) {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "This button only works in the server where you opened the dossier.",
                    );
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                else {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your staff permissions changed, so please run `/dossier` again.",
                    );
                    revoked = true;
                    break;
                };

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);
                buttons.allow_graduate = member_has_welcome_wagon_permission_with_config(
                    ctx.cache(),
                    guild_id,
                    &actor,
                    &state,
                    &gcfg,
                );
                pending_modal = None;
                seq = seq.wrapping_add(1);
                let cid = comp.data.custom_id.as_str();

                if cid == buttons.tab_id {
                    if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                        && let Some(val) = values.first()
                    {
                        tab = DossierTab::from_key(val);
                    }
                    // Acknowledge immediately before multi-query DB/REST rebuild so Discord never times out.
                    let _ = comp
                        .create_response(ctx.http(), CreateInteractionResponse::Acknowledge)
                        .await;
                    match build_dossier_card(ctx, guild_id, user, tab, Some(&buttons), None).await {
                        Ok((updated, warns)) => {
                            active_warns = warns;
                            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                        }
                        Err(err) => {
                            warn!(error = %err, "Failed to switch /dossier tab");
                            let _ = comp
                                .create_followup(
                                    ctx.http(),
                                    CreateInteractionResponseFollowup::new()
                                        .content("Couldn't refresh that dossier section right now. Try again in a moment.")
                                        .ephemeral(true),
                                )
                                .await;
                        }
                    }
                } else if cid == buttons.resolve_id {
                    let selected_id = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => {
                            values.first().and_then(|v| v.parse::<i64>().ok())
                        }
                        _ => None,
                    };
                    let Some(wid) = selected_id else {
                        continue;
                    };
                    let Some(row) = active_warns.iter().find(|w| w.id == wid && w.is_active) else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That warning is already resolved.",
                        );
                        continue;
                    };
                    if !can_actor_resolve_warning(ctx.cache(), &state, guild_id, caller_id, row) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You can't resolve your own warning. Ask another moderator to review it.",
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_res_modal_{}_{seq}", ctx.id());
                    let modal = build_resolve_flag_modal(modal_id.clone(), row);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::ResolveWarn(wid),
                        MODAL_WAIT_SECS,
                    )
                    .await;
                } else if cid == buttons.note_id {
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
                    let modal_id = format!("dossier_note_modal_{}_{seq}", ctx.id());
                    let modal = build_note_modal(&modal_id, user);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Note,
                        MODAL_WAIT_SECS,
                    )
                    .await;
                } else if cid == buttons.warn_id {
                    if user.bot() || user.id == caller_id {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You can't warn this account.",
                        );
                        continue;
                    }
                    let target_member = ctx
                        .cache()
                        .guild(guild_id)
                        .and_then(|g| g.members.get(&user.id).cloned())
                        .or_else(|| resolved_member.clone());
                    let Some(target_member) = target_member else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That person isn't in the server anymore.",
                        );
                        continue;
                    };
                    if let Err(err_msg) = check_hierarchy_for_actor(
                        ctx.cache(),
                        ctx.framework().bot_id(),
                        guild_id,
                        &actor,
                        &target_member,
                    ) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            err_msg,
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_warn_modal_{}_{seq}", ctx.id());
                    let modal = build_warn_modal(&modal_id, user);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Warn,
                        MODAL_WAIT_SECS,
                    )
                    .await;
                } else if cid == buttons.timeout_id {
                    if !buttons.allow_timeout {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You need Moderate Members permission to time people out.",
                        );
                        continue;
                    }
                    if user.bot() || user.id == caller_id {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You can't time out yourself or a bot.",
                        );
                        continue;
                    }
                    let target_member = ctx
                        .cache()
                        .guild(guild_id)
                        .and_then(|g| g.members.get(&user.id).cloned())
                        .or_else(|| resolved_member.clone());
                    let Some(target_member) = target_member else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That person isn't in the server anymore.",
                        );
                        continue;
                    };
                    if let Err(err_msg) = check_hierarchy_for_actor(
                        ctx.cache(),
                        ctx.framework().bot_id(),
                        guild_id,
                        &actor,
                        &target_member,
                    ) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            err_msg,
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_timeout_modal_{}_{seq}", ctx.id());
                    let modal = build_dossier_timeout_modal(&modal_id, user);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Timeout,
                        MODAL_WAIT_SECS,
                    )
                    .await;
                } else if cid == buttons.untimeout_id {
                    if !buttons.allow_timeout {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "You need Moderate Members permission to lift timeouts.",
                        );
                        continue;
                    }
                    let target_member = ctx
                        .cache()
                        .guild(guild_id)
                        .and_then(|g| g.members.get(&user.id).cloned())
                        .or_else(|| resolved_member.clone());
                    let Some(target_member) = target_member else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That person isn't in the server anymore.",
                        );
                        continue;
                    };
                    if let Err(err_msg) = check_hierarchy_for_actor(
                        ctx.cache(),
                        ctx.framework().bot_id(),
                        guild_id,
                        &actor,
                        &target_member,
                    ) {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            err_msg,
                        );
                        continue;
                    }
                    let modal_id = format!("dossier_untimeout_modal_{}_{seq}", ctx.id());
                    let modal = build_dossier_untimeout_modal(&modal_id, user);
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        modal,
                        PendingModalKind::Untimeout,
                        MODAL_WAIT_SECS,
                    )
                    .await;
                } else if cid == buttons.approve_id {
                    if comp.defer_ephemeral(ctx.http()).await.is_err() {
                        continue;
                    }
                    let reply = handle_dossier_approve(ctx, guild_id, user, &actor).await;
                    let _ = comp
                        .edit_response(
                            ctx.http(),
                            EditInteractionResponse::new()
                                .content(reply)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                    let fresh = guild_id.member(ctx.http(), user.id).await.ok();
                    if let Ok((updated, warns)) =
                        build_dossier_card(ctx, guild_id, user, tab, Some(&buttons), fresh).await
                    {
                        active_warns = warns;
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
                } else if cid == buttons.graduate_id {
                    if !buttons.allow_graduate {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "Only Welcome Wagon staff and admins can graduate members.",
                        );
                        continue;
                    }
                    if comp.defer_ephemeral(ctx.http()).await.is_err() {
                        continue;
                    }
                    let reply = handle_dossier_graduate(ctx, guild_id, user, &actor).await;
                    let _ = comp
                        .edit_response(
                            ctx.http(),
                            EditInteractionResponse::new()
                                .content(reply)
                                .allowed_mentions(CreateAllowedMentions::new()),
                        )
                        .await;
                    let fresh = guild_id.member(ctx.http(), user.id).await.ok();
                    if let Ok((updated, warns)) =
                        build_dossier_card(ctx, guild_id, user, tab, Some(&buttons), fresh).await
                    {
                        active_warns = warns;
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
                }
            }
            LoopEvent::Modal(modal_sub) => {
                let Some(kind) = pending_modal.take().map(|pm| pm.tag) else {
                    continue;
                };
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                if modal_sub.guild_id != Some(guild_id) {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "This form only works in the server where you opened the dossier.",
                    )
                    .await;
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your staff permissions changed, so nothing was applied.",
                    )
                    .await;
                    revoked = true;
                    break;
                };

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(DOSSIER_IDLE_SECS);
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);
                buttons.allow_graduate = member_has_welcome_wagon_permission_with_config(
                    ctx.cache(),
                    guild_id,
                    &actor,
                    &state,
                    &gcfg,
                );

                let outcome = match kind {
                    PendingModalKind::Note => {
                        process_note_modal(ctx, guild_id, user, &actor, &modal_sub).await
                    }
                    PendingModalKind::Warn => {
                        process_warn_modal(
                            ActionCtx::from_command(ctx, &state),
                            guild_id,
                            user,
                            &actor,
                            &modal_sub,
                        )
                        .await
                    }
                    PendingModalKind::Timeout => {
                        process_dossier_timeout_modal(
                            ActionCtx::from_command(ctx, &state),
                            guild_id,
                            user,
                            &actor,
                            &modal_sub,
                            true,
                        )
                        .await
                    }
                    PendingModalKind::Untimeout => {
                        process_dossier_untimeout_modal(
                            ActionCtx::from_command(ctx, &state),
                            guild_id,
                            user,
                            &actor,
                            &modal_sub,
                        )
                        .await
                    }
                    PendingModalKind::ResolveWarn(wid) => {
                        match execute_resolve_flag_modal(
                            ctx.serenity_context(),
                            &state,
                            guild_id,
                            wid,
                            &actor,
                            &modal_sub,
                            false,
                        )
                        .await
                        {
                            ResolveSubmitOutcome::Resolved { message } => {
                                reply_modal_ephemeral(
                                    ctx.http(),
                                    &modal_sub,
                                    format!("{message} Dossier refreshed."),
                                )
                                .await;
                                ModalActionOutcome::Refreshed(None)
                            }
                            ResolveSubmitOutcome::AlreadyResolved { message } => {
                                reply_modal_ephemeral(ctx.http(), &modal_sub, message).await;
                                ModalActionOutcome::Refreshed(None)
                            }
                            ResolveSubmitOutcome::Failed { message } => {
                                reply_modal_ephemeral(ctx.http(), &modal_sub, message).await;
                                ModalActionOutcome::NoRefresh
                            }
                        }
                    }
                };

                if let ModalActionOutcome::Refreshed(fresh_member) = outcome {
                    if let Some(ref fm) = fresh_member {
                        resolved_member = Some((**fm).clone());
                    }
                    if let Ok((updated, warns)) = build_dossier_card(
                        ctx,
                        guild_id,
                        user,
                        tab,
                        Some(&buttons),
                        fresh_member.map(|m| *m),
                    )
                    .await
                    {
                        active_warns = warns;
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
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
            revoked_access_card("Your staff permissions changed, so this dossier has been closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _)) =
        build_dossier_card(ctx, guild_id, user, tab, None, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
}

pub(super) async fn reply_modal(
    http: &serenity::Http,
    modal: &ModalInteraction,
    text: impl Into<String>,
) {
    reply_modal_ephemeral(http, modal, text).await;
}

async fn process_note_modal(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    live_actor: &Member,
    modal_sub: &ModalInteraction,
) -> ModalActionOutcome {
    let state = ctx.data();
    match save_note_from_modal(
        ActionCtx::from_command(ctx, &state),
        guild_id,
        user,
        live_actor,
        modal_sub,
    )
    .await
    {
        Ok(note_id) => {
            reply_modal(
                ctx.http(),
                modal_sub,
                format!("📝 Added note **#{note_id}** and refreshed the dossier above."),
            )
            .await;
            ModalActionOutcome::Refreshed(None)
        }
        Err(msg) => {
            reply_modal(ctx.http(), modal_sub, msg).await;
            ModalActionOutcome::NoRefresh
        }
    }
}
