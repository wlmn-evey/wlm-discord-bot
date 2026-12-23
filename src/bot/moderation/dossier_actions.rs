use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateInteractionResponse, CreateInteractionResponseFollowup, EditInteractionResponse, GuildId,
    Member, User,
};
use tracing::warn;

use crate::bot::BotContext;
use crate::bot::forms::{Form, ListEvent, OpenList, open_from_list};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, edit_v2_deferred, revoked_access_card, spawn_ephemeral_click_notice,
};
use crate::bot::welcome_wagon::member_has_welcome_wagon_permission_with_config;
use crate::db::warnings::WarningRow;

use super::auth::{
    cached_user_is_staff_moderator, can_actor_manage_staff_notes_for, check_hierarchy_for_actor,
    member_can_timeout, member_is_staff_moderator, resolve_live_member,
};
use super::dossier::build_dossier_card;
use super::dossier_timeout::{build_timeout_modal, build_untimeout_modal};
use super::dossier_views::{
    DossierTab, build_note_modal, handle_dossier_approve, handle_dossier_graduate,
};
use super::dossier_warn::build_warn_modal;
use super::flag_resolve_modal::{build_resolve_flag_modal, can_actor_resolve_warning};

const DOSSIER_IDLE: Duration = Duration::from_secs(180);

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
    let mut open_card = OpenList::new(ctx, DOSSIER_IDLE);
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
        match open_card.next(&mut comp_stream).await {
            ListEvent::Stop => break,
            ListEvent::Click(comp) => {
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

                open_card.keep_open();
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);
                buttons.allow_graduate = member_has_welcome_wagon_permission_with_config(
                    ctx.cache(),
                    guild_id,
                    &actor,
                    &state,
                    &gcfg,
                );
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
                    let id = Form::Resolve { flag_id: wid }.id(Some(&open_card));
                    let form = build_resolve_flag_modal(id, row);
                    open_from_list(ctx.http(), &comp, form).await;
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
                    let form = build_note_modal(Some(&open_card), user);
                    open_from_list(ctx.http(), &comp, form).await;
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
                    let form = build_warn_modal(Some(&open_card), user);
                    open_from_list(ctx.http(), &comp, form).await;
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
                    let form = build_timeout_modal(Some(&open_card), user);
                    open_from_list(ctx.http(), &comp, form).await;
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
                    let form = build_untimeout_modal(Some(&open_card), user);
                    open_from_list(ctx.http(), &comp, form).await;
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
            ListEvent::FormDone { .. } => {
                let gcfg = state.guild_config(guild_id.get()).await;
                let Some(actor) = resolve_live_member(ctx, guild_id, caller_id, None)
                    .await
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                else {
                    revoked = true;
                    break;
                };
                buttons.allow_timeout = member_can_timeout(ctx.cache(), guild_id, &actor);
                buttons.allow_graduate = member_has_welcome_wagon_permission_with_config(
                    ctx.cache(),
                    guild_id,
                    &actor,
                    &state,
                    &gcfg,
                );
                // Discord's own update about a timeout can arrive after this does, so ask for the
                // member again instead of trusting the cache.
                let fresh = guild_id.member(ctx.http(), user.id).await.ok();
                if fresh.is_some() {
                    resolved_member.clone_from(&fresh);
                }
                match build_dossier_card(ctx, guild_id, user, tab, Some(&buttons), fresh).await {
                    Ok((updated, warns)) => {
                        active_warns = warns;
                        edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                    }
                    Err(err) => warn!(error = %err, "Failed to refresh /dossier after a form"),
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
