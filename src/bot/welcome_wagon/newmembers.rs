use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, RoleId, UserId,
};

use crate::bot::forms::{ListEvent, OpenList, TakenOff, open_from_list};
use crate::bot::moderation::resolve_live_member;
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, edit_v2_deferred, revoked_access_card, send_v2_deferred,
    spawn_ephemeral_click_notice, update_v2_component,
};
use crate::bot::{BotContext, BotError};

use super::newmembers_actions::load_new_member_entries;
use super::newmembers_render::{
    NewMemberSort, NewMembersControls, build_quick_graduate_modal,
    build_welcome_queue_action_modal, render_newmembers_card,
};
use super::{has_welcome_wagon_permission, member_has_welcome_wagon_permission_with_config};

const NEW_MEMBERS_IDLE: Duration = Duration::from_secs(120);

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
    let gcfg = ctx.data().try_guild_config(guild_id.get()).await?;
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

    let mut open_list = OpenList::new(ctx, NEW_MEMBERS_IDLE);
    let mut graduated = TakenOff::default();
    let mut revoked = false;

    let notice = |comp: ComponentInteraction, msg: &'static str| {
        spawn_ephemeral_click_notice(ctx.serenity_context().http.clone(), comp, msg);
    };

    loop {
        match open_list.next(&mut stream).await {
            ListEvent::Stop => break,
            ListEvent::Click(comp) => {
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

                open_list.keep_open();
                let cid = comp.data.custom_id.as_str();

                if cid == grad_id {
                    if page_items.is_empty() {
                        notice(comp, "No members left on this page to graduate.");
                        continue;
                    }
                    let form = build_quick_graduate_modal(
                        Some(&open_list),
                        &page_items,
                        threshold,
                        default_celeb_ch,
                        &newcomer_label,
                    );
                    open_from_list(ctx.http(), &comp, form).await;
                    continue;
                }

                if cid == queue_id {
                    if page_items.is_empty() {
                        notice(comp, "No members left on this page.");
                        continue;
                    }
                    let form = build_welcome_queue_action_modal(Some(&open_list), &page_items);
                    open_from_list(ctx.http(), &comp, form).await;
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
            ListEvent::FormDone { dealt_with } => {
                let current_gcfg = state.guild_config(guild_id.get()).await;
                let still_allowed = resolve_live_member(ctx, guild_id, caller_id, None)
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
                    revoked = true;
                    break;
                }
                if let Ok(mut reloaded) =
                    load_new_member_entries(&state.pool, ctx.cache(), guild_id, role_id).await
                {
                    sort.sort_entries(&mut reloaded);
                    enriched = reloaded;
                }
                graduated.add(dealt_with);
                graduated.leave_out(&mut enriched, |e| UserId::new(e.uid));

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
