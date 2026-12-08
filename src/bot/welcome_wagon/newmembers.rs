use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, ModalInteraction, RoleId,
};

use crate::bot::moderation::resolve_live_member;
use crate::bot::ui::{
    ModalValues, PendingModal, V2_COLLECTOR_MAX_SECS, defer_modal_ephemeral, edit_v2_deferred,
    reply_modal_ephemeral, revoked_access_card, send_v2_deferred, spawn_ephemeral_click_notice,
    update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;

use super::newmembers_actions::{execute_quick_graduate_batch, load_new_member_entries};
use super::newmembers_render::{
    FIELD_GRAD_ANNOUNCE, FIELD_GRAD_DM, FIELD_GRAD_NOTE, FIELD_GRAD_USERS, FIELD_QUEUE_ACTION,
    FIELD_QUEUE_NOTE, FIELD_QUEUE_USER, NewMemberSort, NewMembersControls,
    build_quick_graduate_modal, build_welcome_queue_action_modal, render_newmembers_card,
};
use super::{has_welcome_wagon_permission, member_has_welcome_wagon_permission_with_config};
use crate::db::onboarding::OnboardingError;
use crate::db::onboarding::welcome_queue;

const NEW_MEMBERS_IDLE_SECS: u64 = 120;
const GRAD_MODAL_WAIT_SECS: u64 = 120;

enum NewMembersEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// See who has the newcomer role, their message counts, and when they were last active.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(
    ctx: BotContext<'_>,
    #[description = "Only show members who have hit the graduation message count"]
    ready_only: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let host_label = crate::bot::role_display_name(
        ctx.cache(),
        guild_id,
        gcfg.welcome_wagon_role_id,
        "Welcome Team",
    );
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content(format!(
                    "Only **{host_label}** staff and admins can use this command."
                ))
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(new_in_town_id) = gcfg
        .welcome_new_in_town_role_id
        .filter(|_| gcfg.welcome_wagon_ready())
    else {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Welcome Wagon isn't configured for this server yet. Ask an admin to enable it and set the Welcome host and Newcomer roles in the Staff Dashboard.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let threshold = gcfg.welcome_graduation_threshold;
    let default_celeb_ch = gcfg.welcome_celebration_channel_id.filter(|&id| id > 0);
    let newcomer_label =
        crate::bot::role_display_name(ctx.cache(), guild_id, Some(new_in_town_id), "Newcomer");

    let role_id = RoleId::new(new_in_town_id);
    let mut enriched =
        load_new_member_entries(&ctx.data().pool, ctx.cache(), guild_id, role_id).await?;
    if enriched.is_empty() {
        ctx.say(format!(
            "Nobody has the <@&{new_in_town_id}> role right now."
        ))
        .await?;
        return Ok(());
    }

    let mut sort = NewMemberSort::MostActive;
    sort.sort_entries(&mut enriched);

    let inv_id = ctx.id();
    let sort_id = format!("newm_sort_{inv_id}");
    let toggle_id = format!("newm_toggle_{inv_id}");
    let grad_id = format!("newm_grad_{inv_id}");
    let queue_id = format!("newm_queue_{inv_id}");
    let prev_id = format!("newm_prev_{inv_id}");
    let ind_id = format!("newm_ind_{inv_id}");
    let next_id = format!("newm_next_{inv_id}");
    let ctrl = NewMembersControls {
        sort_id: &sort_id,
        toggle_id: &toggle_id,
        grad_id: &grad_id,
        queue_id: &queue_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let mut only_ready = ready_only.unwrap_or(false);
    let (components, mut current_page, mut total_pages, mut page_items) = render_newmembers_card(
        &enriched,
        threshold,
        only_ready,
        sort,
        1,
        &newcomer_label,
        Some(ctrl),
    );
    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let ids = [
        sort_id.clone(),
        toggle_id.clone(),
        grad_id.clone(),
        queue_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    ];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_>> = None;
    let mut idle_deadline =
        tokio::time::Instant::now() + Duration::from_secs(NEW_MEMBERS_IDLE_SECS);
    let mut revoked = false;

    let notice = |comp: ComponentInteraction, msg: &'static str| {
        spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, msg);
    };

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => NewMembersEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => NewMembersEvent::Stop,
                c = stream.next() => c.map_or(NewMembersEvent::Stop, NewMembersEvent::Component),
                m = pm.next() => m.map_or(NewMembersEvent::ModalExpired, NewMembersEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => NewMembersEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, stream.next()) => {
                    res.ok().flatten().map_or(NewMembersEvent::Stop, NewMembersEvent::Component)
                }
            },
        };

        match event {
            NewMembersEvent::Stop => break,
            NewMembersEvent::ModalExpired => pending_modal = None,
            NewMembersEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    notice(
                        comp,
                        "Only the person who ran `/newmembers` can use these controls. Run `/newmembers` to open your own!",
                    );
                    continue;
                }
                let current_gcfg = state.guild_config(guild_id.get()).await;
                let still_allowed = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_has_welcome_wagon_permission_with_config(
                                ctx.cache(),
                                guild_id,
                                &m,
                                &state,
                                &current_gcfg,
                            )
                        });
                if !still_allowed {
                    notice(
                        comp,
                        "Your Welcome Wagon permissions changed, so please run `/newmembers` again.",
                    );
                    revoked = true;
                    break;
                }

                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(NEW_MEMBERS_IDLE_SECS);
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();

                if cid == grad_id {
                    if page_items.is_empty() {
                        notice(comp, "No members left on this page to graduate.");
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("newm_grad_modal_{inv_id}_{seq}");
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        build_quick_graduate_modal(
                            &modal_id,
                            &page_items,
                            threshold,
                            default_celeb_ch,
                            &newcomer_label,
                        ),
                        (),
                        GRAD_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == queue_id {
                    if page_items.is_empty() {
                        notice(comp, "No members left on this page.");
                        continue;
                    }
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("newm_queue_modal_{inv_id}_{seq}");
                    pending_modal = PendingModal::open(
                        ctx,
                        &comp,
                        &modal_id,
                        build_welcome_queue_action_modal(&modal_id, &page_items),
                        (),
                        GRAD_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == sort_id {
                    if let ComponentInteractionDataKind::StringSelect { values } = &comp.data.kind
                        && let Some(val) = values.first()
                    {
                        sort = NewMemberSort::from_key(val);
                        sort.sort_entries(&mut enriched);
                        current_page = 1;
                    }
                } else if cid == toggle_id {
                    only_ready = !only_ready;
                    current_page = 1;
                } else if cid == prev_id {
                    current_page = current_page.saturating_sub(1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }

                let (updated, p, tp, items) = render_newmembers_card(
                    &enriched,
                    threshold,
                    only_ready,
                    sort,
                    current_page,
                    &newcomer_label,
                    Some(ctrl),
                );
                current_page = p;
                total_pages = tp;
                page_items = items;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            NewMembersEvent::Modal(modal_sub) => {
                pending_modal = None;
                if !defer_modal_ephemeral(ctx.http(), &modal_sub).await {
                    continue;
                }
                let current_gcfg = state.guild_config(guild_id.get()).await;
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| {
                        member_has_welcome_wagon_permission_with_config(
                            ctx.cache(),
                            guild_id,
                            m,
                            &state,
                            &current_gcfg,
                        )
                    })
                    .filter(|_| modal_sub.guild_id == Some(guild_id))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your Welcome Wagon permissions changed, so nobody was graduated.",
                    )
                    .await;
                    revoked = true;
                    break;
                };
                idle_deadline =
                    tokio::time::Instant::now() + Duration::from_secs(NEW_MEMBERS_IDLE_SECS);

                let vals = ModalValues::extract(&modal_sub.data.components);
                let is_queue_modal = modal_sub.data.custom_id.starts_with("newm_queue_modal_");
                if is_queue_modal {
                    let target_uid = vals
                        .select_values(FIELD_QUEUE_USER)
                        .first()
                        .and_then(|s| s.parse::<u64>().ok());
                    let queue_action = vals
                        .select_values(FIELD_QUEUE_ACTION)
                        .first()
                        .map(String::as_str)
                        .unwrap_or("claim");
                    let note_text = vals.text(FIELD_QUEUE_NOTE).map(str::trim).unwrap_or("");
                    let actor_is_admin = state.config.bot_owner_ids.contains(&actor.user.id.get())
                        || ctx.cache().guild(guild_id).is_some_and(|g| {
                            g.owner_id == actor.user.id
                                || g.member_permissions(&actor).administrator()
                        });

                    let reply_msg = match target_uid {
                        None => "Please choose a newcomer first.".to_string(),
                        Some(target_id) => {
                            let res = match queue_action {
                                "claim" => {
                                    let claimed = welcome_queue::claim_welcome_item(
                                        &state.pool,
                                        guild_id.get(),
                                        target_id,
                                        actor.user.id.get(),
                                        false,
                                    )
                                    .await;
                                    if claimed.is_ok() && !note_text.is_empty() {
                                        let _ = welcome_queue::update_welcome_notes(
                                            &state.pool,
                                            guild_id.get(),
                                            target_id,
                                            note_text,
                                        )
                                        .await;
                                    }
                                    claimed.map(|_| format!("🙋 Claimed <@{target_id}> for welcoming!"))
                                }
                                "unclaim" => welcome_queue::unclaim_welcome_item(
                                    &state.pool,
                                    guild_id.get(),
                                    target_id,
                                    actor.user.id.get(),
                                    actor_is_admin,
                                )
                                .await
                                .map(|_| format!("↩️ Released claim on <@{target_id}>.")),
                                "engage" => {
                                    let engaged = welcome_queue::mark_welcome_engaged(
                                        &state.pool,
                                        guild_id.get(),
                                        target_id,
                                        Some(actor.user.id.get()),
                                    )
                                    .await;
                                    if engaged.is_ok() && !note_text.is_empty() {
                                        let _ = welcome_queue::update_welcome_notes(
                                            &state.pool,
                                            guild_id.get(),
                                            target_id,
                                            note_text,
                                        )
                                        .await;
                                    }
                                    engaged.map(|_| format!("💚 Marked <@{target_id}> as engaged!"))
                                }
                                "revert" => welcome_queue::revert_welcome_engaged(
                                    &state.pool,
                                    guild_id.get(),
                                    target_id,
                                )
                                .await
                                .map(|_| format!("🔄 Reverted <@{target_id}> from engaged back to active queue.")),
                                "note" => welcome_queue::update_welcome_notes(
                                    &state.pool,
                                    guild_id.get(),
                                    target_id,
                                    note_text,
                                )
                                .await
                                .map(|_| format!("📝 Updated volunteer handoff note for <@{target_id}>.")),
                                _ => Err(OnboardingError::Validation("Unknown queue action.".into())),
                            };
                            match res {
                                Ok(msg) => {
                                    let target_label = ctx
                                        .cache()
                                        .guild(guild_id)
                                        .and_then(|g| {
                                            g.members
                                                .get(&serenity::UserId::new(target_id))
                                                .map(|m| m.display_name().to_string())
                                        })
                                        .unwrap_or_else(|| format!("User {target_id}"));
                                    let (audit_action, audit_summary) = match queue_action {
                                        "claim" => (
                                            "onboarding.welcome_queue_claimed",
                                            "Claimed newcomer in Welcome Queue via /newmembers",
                                        ),
                                        "unclaim" => (
                                            "onboarding.welcome_queue_unclaimed",
                                            "Released newcomer claim in Welcome Queue via /newmembers",
                                        ),
                                        "engage" => (
                                            "onboarding.welcome_queue_engaged",
                                            "Marked newcomer as engaged in Welcome Queue via /newmembers",
                                        ),
                                        "revert" => (
                                            "onboarding.welcome_queue_reverted",
                                            "Reverted newcomer from engaged in Welcome Queue via /newmembers",
                                        ),
                                        _ => (
                                            "onboarding.welcome_queue_note_updated",
                                            "Updated Welcome Queue handoff note via /newmembers",
                                        ),
                                    };
                                    let _ = db::admin_audit::record(
                                        &state.pool,
                                        audit_entry_for_user(
                                            &actor.user,
                                            guild_id.get(),
                                            AuditCategory::Onboarding,
                                            audit_action,
                                            audit_summary,
                                        )
                                        .target_member(target_id, &target_label)
                                        .details(
                                            serde_json::json!({
                                                "queue_action": queue_action,
                                                "has_note": !note_text.is_empty(),
                                            }),
                                        ),
                                    )
                                    .await;
                                    msg
                                }
                                Err(OnboardingError::AlreadyClaimedBy(other)) => {
                                    format!("⚠️ <@{target_id}> is already claimed by <@{other}>.")
                                }
                                Err(err) => format!("⚠️ Could not update queue: {err}"),
                            }
                        }
                    };

                    if let Ok(reloaded) =
                        load_new_member_entries(&state.pool, ctx.cache(), guild_id, role_id).await
                    {
                        enriched = reloaded;
                        sort.sort_entries(&mut enriched);
                    }
                    reply_modal_ephemeral(ctx.http(), &modal_sub, reply_msg).await;
                } else {
                    let announce = vals.checkbox(FIELD_GRAD_ANNOUNCE).unwrap_or(false);
                    let send_dm = vals.checkbox(FIELD_GRAD_DM).unwrap_or(false);
                    let note = vals.text(FIELD_GRAD_NOTE);
                    let selected_ids: Vec<u64> = vals
                        .select_values(FIELD_GRAD_USERS)
                        .iter()
                        .filter_map(|s| s.parse::<u64>().ok())
                        .collect();

                    let (removed_uids, reply) = execute_quick_graduate_batch(
                        ctx.http(),
                        ctx.cache(),
                        &state,
                        guild_id,
                        role_id,
                        ctx.channel_id(),
                        &actor,
                        &selected_ids,
                        announce,
                        send_dm,
                        note,
                        "Graduated via /newmembers Quick Graduate",
                    )
                    .await;
                    enriched.retain(|e| !removed_uids.contains(&e.uid));
                    reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;
                }

                let (updated, p, tp, items) = render_newmembers_card(
                    &enriched,
                    threshold,
                    only_ready,
                    sort,
                    current_page,
                    &newcomer_label,
                    Some(ctrl),
                );
                current_page = p;
                total_pages = tp;
                page_items = items;
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
        }
    }

    let exit_gcfg = state.guild_config(guild_id.get()).await;
    let still_allowed_on_exit = !revoked
        && (state.config.bot_owner_ids.contains(&caller_id.get())
            || ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&caller_id).cloned())
                .is_some_and(|m| {
                    member_has_welcome_wagon_permission_with_config(
                        ctx.cache(),
                        guild_id,
                        &m,
                        &state,
                        &exit_gcfg,
                    )
                }));

    if !still_allowed_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your Welcome Wagon permissions changed, so this list was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else {
        let (final_card, _, _, _) = render_newmembers_card(
            &enriched,
            threshold,
            only_ready,
            sort,
            current_page,
            &newcomer_label,
            None,
        );
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
