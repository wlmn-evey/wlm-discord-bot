use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, ModalInteraction, User,
};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::ui::{
    PendingModal, V2_COLLECTOR_MAX_SECS, defer_modal_ephemeral, edit_v2_deferred,
    reply_modal_ephemeral, revoked_access_card, send_v2_deferred, spawn_ephemeral_click_notice,
    update_v2_component,
};
use crate::bot::{BotContext, BotError};

use super::auth::{
    cached_user_is_staff_moderator, check_hierarchy_for_actor, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};
use super::dossier_warn::{build_warn_modal, execute_warn_modal};
use super::flag_resolve_modal::{
    ResolveSubmitOutcome, build_resolve_flag_modal, can_actor_resolve_warning,
    execute_resolve_flag_modal,
};
use super::warnings::{WarningsControls, WarningsTarget, WarningsView, render_warnings_card};

const WARNINGS_IDLE_SECS: u64 = 120;
const WARNINGS_MODAL_WAIT_SECS: u64 = 120;

#[derive(Clone, Copy)]
enum PendingWarningsModalKind {
    Warn,
    Resolve(i64),
}

enum WarningsLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// Check your own warnings, or look up anyone's if you're a moderator.
#[poise::command(slash_command, guild_only)]
pub async fn warnings(
    ctx: BotContext<'_>,
    #[description = "Who to check (mods only; defaults to you)"] user: Option<User>,
    #[description = "Page number (10 per page)"]
    #[min = 1]
    #[max = 100]
    page: Option<i64>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    let is_mod = is_staff_moderator(ctx).await;
    if let Some(ref target) = user
        && target.id != ctx.author().id
        && !is_mod
    {
        ctx.send(
            poise::CreateReply::default()
                .content("You can only view your own warnings.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    ctx.defer_ephemeral().await?;

    let target_user = user.unwrap_or_else(|| ctx.author().clone());
    let viewing_other = target_user.id != ctx.author().id;
    let resolved_target_member = match ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&target_user.id).cloned())
    {
        Some(m) => Some(m),
        None => guild_id.member(ctx.http(), target_user.id).await.ok(),
    };
    let (display_name, avatar_url) = resolved_target_member
        .as_ref()
        .map(|m| (m.display_name().to_string(), m.face()))
        .unwrap_or_else(|| (target_user.display_name().to_string(), target_user.face()));
    let target = WarningsTarget {
        user: &target_user,
        display_name: &display_name,
        avatar_url: &avatar_url,
    };
    let state = ctx.data();
    let caller_id = ctx.author().id;
    let is_owner = state.config.bot_owner_ids.contains(&caller_id.get())
        || ctx
            .cache()
            .guild(guild_id)
            .is_some_and(|g| g.owner_id == caller_id);
    let author_member = ctx.author_member().await;
    let can_warn = is_mod
        && !target_user.bot()
        && viewing_other
        && resolved_target_member.as_ref().is_some_and(|tm| {
            author_member.as_deref().is_some_and(|am| {
                check_hierarchy_for_actor(ctx.cache(), ctx.framework().bot_id(), guild_id, am, tm)
                    .is_ok()
            })
        });
    let can_resolve = is_mod && (viewing_other || is_owner);

    let inv_id = ctx.id();
    let filter_id = format!("warns_filter_{inv_id}");
    let resolve_id = format!("warns_resolve_{inv_id}");
    let warn_id = format!("warns_add_{inv_id}");
    let prev_id = format!("warns_prev_{inv_id}");
    let ind_id = format!("warns_ind_{inv_id}");
    let next_id = format!("warns_next_{inv_id}");
    let make_ctrl = |still_mod: bool| WarningsControls {
        filter_id: &filter_id,
        resolve_id: &resolve_id,
        warn_id: &warn_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
        can_warn: still_mod && can_warn,
        can_resolve: still_mod && can_resolve,
    };

    let mut view = WarningsView {
        is_mod,
        active_only: None,
        page: page.unwrap_or(1).clamp(1, 100),
    };
    let (card, p, mut total_pages, mut visible_rows) = render_warnings_card(
        &state.pool,
        guild_id,
        &target,
        view,
        Some(make_ctrl(view.is_mod)),
    )
    .await?;
    view.page = p;
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;

    let notice = |comp: ComponentInteraction, msg: &'static str| {
        spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, msg);
    };
    let ids = (
        filter_id.clone(),
        resolve_id.clone(),
        warn_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    );
    let mut comp_stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == ids.0 || cid == ids.1 || cid == ids.2 || cid == ids.3 || cid == ids.4
        })
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_, PendingWarningsModalKind>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(WARNINGS_IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => WarningsLoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => WarningsLoopEvent::Stop,
                c = comp_stream.next() => c.map_or(WarningsLoopEvent::Stop, WarningsLoopEvent::Component),
                m = pm.next() => m.map_or(WarningsLoopEvent::ModalExpired, WarningsLoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => WarningsLoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, comp_stream.next()) => {
                    res.ok().flatten().map_or(WarningsLoopEvent::Stop, WarningsLoopEvent::Component)
                }
            },
        };

        match event {
            WarningsLoopEvent::Stop => break,
            WarningsLoopEvent::ModalExpired => pending_modal = None,
            WarningsLoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    notice(
                        comp,
                        "Only the person who ran `/warnings` can use these controls.",
                    );
                    continue;
                }
                if comp.guild_id != Some(guild_id) {
                    continue;
                }
                let mut just_demoted = false;
                let mut live_actor_member = None;
                if view.is_mod {
                    let gcfg = state.guild_config(guild_id.get()).await;
                    live_actor_member =
                        resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref()).await;
                    let live_mod = live_actor_member.as_ref().is_some_and(|m| {
                        member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg)
                    });
                    if !live_mod {
                        view.is_mod = false;
                        just_demoted = true;
                        if viewing_other {
                            notice(
                                comp,
                                "Your moderator permissions changed, so please run `/warnings` again.",
                            );
                            revoked = true;
                            break;
                        }
                    }
                }

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(WARNINGS_IDLE_SECS);
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();

                if cid == warn_id {
                    if !view.is_mod || !can_warn {
                        notice(comp, "Only moderators can give warnings.");
                        if just_demoted
                            && let Ok((updated, p, tp, rows)) = render_warnings_card(
                                &state.pool,
                                guild_id,
                                &target,
                                view,
                                Some(make_ctrl(false)),
                            )
                            .await
                        {
                            view.page = p;
                            total_pages = tp;
                            visible_rows = rows;
                            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                        }
                        continue;
                    }
                    let target_member = ctx
                        .cache()
                        .guild(guild_id)
                        .and_then(|g| g.members.get(&target_user.id).cloned())
                        .or_else(|| resolved_target_member.clone());
                    match (live_actor_member.as_ref(), target_member.as_ref()) {
                        (Some(actor), Some(tm)) => {
                            if let Err(err_msg) = check_hierarchy_for_actor(
                                ctx.cache(),
                                ctx.framework().bot_id(),
                                guild_id,
                                actor,
                                tm,
                            ) {
                                notice(comp, err_msg);
                                continue;
                            }
                        }
                        (_, None) => {
                            notice(comp, "That person isn't in the server anymore.");
                            continue;
                        }
                        (None, _) => {
                            notice(comp, "Couldn't verify your roles right now.");
                            continue;
                        }
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("warns_add_modal_{inv_id}_{seq}");
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        build_warn_modal(&modal_id, &target_user),
                        PendingWarningsModalKind::Warn,
                        WARNINGS_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == resolve_id {
                    if !view.is_mod || !can_resolve {
                        notice(
                            comp,
                            if !view.is_mod {
                                "Only moderators can resolve warnings."
                            } else {
                                "You can't resolve your own warning. Ask another moderator to review it."
                            },
                        );
                        if just_demoted
                            && let Ok((updated, p, tp, rows)) = render_warnings_card(
                                &state.pool,
                                guild_id,
                                &target,
                                view,
                                Some(make_ctrl(false)),
                            )
                            .await
                        {
                            view.page = p;
                            total_pages = tp;
                            visible_rows = rows;
                            edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                        }
                        continue;
                    }
                    let selected_id = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => {
                            values.first().and_then(|v| v.parse::<i64>().ok())
                        }
                        _ => None,
                    };
                    let Some(wid) = selected_id else { continue };
                    let Some(row) = visible_rows.iter().find(|r| r.id == wid && r.is_active) else {
                        notice(comp, "That warning is already resolved.");
                        continue;
                    };
                    if !can_actor_resolve_warning(ctx.cache(), &state, guild_id, caller_id, row) {
                        notice(
                            comp,
                            "You can't resolve your own warning. Ask another moderator to review it.",
                        );
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("warns_res_modal_{inv_id}_{seq}");
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        build_resolve_flag_modal(modal_id.clone(), row),
                        PendingWarningsModalKind::Resolve(wid),
                        WARNINGS_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == filter_id {
                    if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                        && let Some(val) = values.first()
                    {
                        view.active_only = match val.as_str() {
                            "active" => Some(true),
                            "resolved" => Some(false),
                            _ => None,
                        };
                        view.page = 1;
                    }
                } else if cid == prev_id {
                    view.page = (view.page - 1).max(1);
                } else if cid == next_id {
                    view.page = (view.page + 1).min(total_pages);
                }

                match render_warnings_card(
                    &state.pool,
                    guild_id,
                    &target,
                    view,
                    Some(make_ctrl(view.is_mod)),
                )
                .await
                {
                    Ok((updated, p, tp, rows)) => {
                        view.page = p;
                        total_pages = tp;
                        visible_rows = rows;
                        let _ = update_v2_component(
                            ctx.http(),
                            &comp,
                            updated,
                            CreateAllowedMentions::new(),
                        )
                        .await;
                    }
                    Err(err) => {
                        warn!(error = %err, "Failed to refresh /warnings card");
                        notice(
                            comp,
                            "Couldn't refresh warnings right now. Try again in a moment.",
                        );
                    }
                }
            }
            WarningsLoopEvent::Modal(modal_sub) => {
                let Some(kind) = pending_modal.take().map(|pm| pm.tag) else {
                    continue;
                };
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
                        "Your moderator permissions changed, so nothing was applied.",
                    )
                    .await;
                    view.is_mod = false;
                    revoked = true;
                    break;
                };
                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(WARNINGS_IDLE_SECS);

                let (reply, should_refresh) = match kind {
                    PendingWarningsModalKind::Warn => {
                        match execute_warn_modal(
                            ActionCtx::from_command(ctx, &state),
                            guild_id,
                            &target_user,
                            &actor,
                            &modal_sub,
                        )
                        .await
                        {
                            Ok(msg) => (format!("{msg} Warnings refreshed."), true),
                            Err(msg) => (msg, false),
                        }
                    }
                    PendingWarningsModalKind::Resolve(wid) => match execute_resolve_flag_modal(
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
                            (format!("{message} Warnings refreshed."), true)
                        }
                        ResolveSubmitOutcome::AlreadyResolved { message } => (message, true),
                        ResolveSubmitOutcome::Failed { message } => (message, false),
                    },
                };
                reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
                if should_refresh
                    && let Ok((updated, p, tp, rows)) = render_warnings_card(
                        &state.pool,
                        guild_id,
                        &target,
                        view,
                        Some(make_ctrl(view.is_mod)),
                    )
                    .await
                {
                    view.page = p;
                    total_pages = tp;
                    visible_rows = rows;
                    edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
                }
            }
        }
    }

    if view.is_mod {
        let exit_gcfg = state.guild_config(guild_id.get()).await;
        if !cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state, &exit_gcfg) {
            view.is_mod = false;
            revoked = true;
        }
    }

    if revoked && viewing_other {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else if let Ok((final_card, _, _, _)) =
        render_warnings_card(&state.pool, guild_id, &target, view, None).await
    {
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
