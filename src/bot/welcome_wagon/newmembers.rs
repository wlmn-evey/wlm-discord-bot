use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteraction, ComponentInteractionCollector, CreateAllowedMentions,
    CreateButton, CreateComponent, CreateModal, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, ModalInteraction, RoleId, UserId,
};
use tracing::{error, info};

use crate::bot::moderation::resolve_live_member;
use crate::bot::ui::{
    ModalValues, PendingModal, V2_COLLECTOR_MAX_SECS, button_row, container, defer_modal_ephemeral,
    divider, edit_v2_deferred, modal_checkbox, modal_note, modal_select_menu, pagination_row,
    reply_modal_ephemeral, revoked_access_card, safe_v2_text, send_v2_deferred,
    spawn_ephemeral_click_notice, text, unicode_emoji, update_v2_component, v2_channel_message,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::serde_snowflake::truncate_chars;

use super::commands::build_graduation_celebration_v2;
use super::{has_welcome_wagon_permission, member_has_welcome_wagon_permission};

const NEW_MEMBERS_PER_PAGE: usize = 12;
const NEW_MEMBERS_IDLE_SECS: u64 = 120;
const GRAD_MODAL_WAIT_SECS: u64 = 120;
const FIELD_GRAD_USERS: &str = "ww_grad_users";
const FIELD_GRAD_ANNOUNCE: &str = "ww_grad_announce";

#[derive(Clone)]
struct NewMemberEntry {
    uid: u64,
    name: String,
    avatar_url: String,
    msg_count: i64,
    joined: Option<i64>,
}

#[derive(Clone, Copy)]
struct NewMembersControls<'a> {
    toggle_id: &'a str,
    grad_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
}

fn render_newmembers_card<'a>(
    all_members: &[NewMemberEntry],
    threshold: i64,
    ready_only: bool,
    page: usize,
    controls: Option<NewMembersControls<'_>>,
) -> (Vec<CreateComponent<'a>>, usize, usize, Vec<NewMemberEntry>) {
    let total_all = all_members.len();
    let ready_count = all_members
        .iter()
        .filter(|m| m.msg_count >= threshold)
        .count();
    let filtered: Vec<&NewMemberEntry> = all_members
        .iter()
        .filter(|m| !ready_only || m.msg_count >= threshold)
        .collect();

    let total_pages = filtered.len().div_ceil(NEW_MEMBERS_PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * NEW_MEMBERS_PER_PAGE;
    let slice = &filtered[start.min(filtered.len())..];
    let page_items: Vec<NewMemberEntry> = slice
        .iter()
        .take(NEW_MEMBERS_PER_PAGE)
        .map(|m| (*m).clone())
        .collect();

    let body = if page_items.is_empty() {
        if ready_only {
            let msg_word = if threshold == 1 {
                "message"
            } else {
                "messages"
            };
            if total_all == 1 {
                format!("Your **1** New In Town member hasn't hit **{threshold} {msg_word}** yet.")
            } else {
                format!(
                    "None of the **{total_all}** New In Town members have hit **{threshold} {msg_word}** yet."
                )
            }
        } else {
            "Nobody has the **New In Town** role right now.".to_string()
        }
    } else {
        let joined = page_items
            .iter()
            .map(|m| {
                let badge = if m.msg_count >= threshold { "✅ " } else { "" };
                let joined_str = m
                    .joined
                    .map(|ts| format!(" · joined <t:{ts}:R>"))
                    .unwrap_or_default();
                format!(
                    "{badge}**{}** (<@{}>) · **{}/{threshold}** msgs{joined_str}",
                    m.name, m.uid, m.msg_count
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&joined, 3_300)
    };

    let mode_tag = if ready_only {
        "Ready for Graduation"
    } else {
        "All New Members"
    };
    let mut children = vec![
        text(format!(
            "## 🌱 New In Town: {mode_tag}\n**{ready_count} / {total_all}** ready · Goal: **{threshold} msgs**"
        )),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        let mut row = vec![
            CreateButton::new(ctrl.toggle_id.to_string())
                .label(if ready_only { "Show All" } else { "Ready Only" })
                .style(if ready_only {
                    ButtonStyle::Primary
                } else {
                    ButtonStyle::Secondary
                }),
        ];
        if !page_items.is_empty() {
            row.push(
                CreateButton::new(ctrl.grad_id.to_string())
                    .label("Quick Graduate")
                    .emoji(unicode_emoji("🎓"))
                    .style(ButtonStyle::Success),
            );
        }
        children.push(divider());
        children.push(button_row(row));
        if total_pages > 1 {
            children.push(pagination_row(
                ctrl.prev_id,
                ctrl.ind_id,
                ctrl.next_id,
                current_page as i64,
                total_pages as i64,
            ));
        }
        children.push(text(
            "-# Tap Quick Graduate or run `/graduate @member` · Buttons expire after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/newmembers` again for Quick Graduate."
        )));
    }

    (
        vec![container(Color::DARK_GREEN, children)],
        current_page,
        total_pages,
        page_items,
    )
}

fn build_quick_graduate_modal<'a>(
    modal_id: &'a str,
    candidates: &[NewMemberEntry],
    threshold: i64,
) -> CreateModal<'a> {
    let options: Vec<CreateSelectMenuOption<'a>> = candidates
        .iter()
        .take(25)
        .map(|m| {
            let desc = if m.msg_count >= threshold {
                format!("Ready ({}/{} msgs)", m.msg_count, threshold)
            } else {
                format!("{}/{} msgs so far", m.msg_count, threshold)
            };
            CreateSelectMenuOption::new(truncate_chars(&m.name, 95), m.uid.to_string())
                .description(desc)
        })
        .collect();
    let max_pick = (options.len().min(10)) as u8;
    CreateModal::new(modal_id, "Quick Graduate").components(vec![
        modal_note("Pick who you'd like to graduate from **New In Town**."),
        modal_select_menu(
            "Members to Graduate",
            "Choose one or more members from this page.",
            CreateSelectMenu::new(
                FIELD_GRAD_USERS,
                CreateSelectMenuKind::String {
                    options: options.into(),
                },
            )
            .placeholder("Select members...")
            .min_values(1)
            .max_values(max_pick.max(1))
            .required(true),
        ),
        modal_checkbox(
            "Celebrate in Chat",
            "Post a public congrats message in this channel for each graduate.",
            FIELD_GRAD_ANNOUNCE,
            false,
        ),
    ])
}

enum NewMembersEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// See who has the New In Town role and their message counts.
#[poise::command(slash_command, guild_only)]
pub async fn newmembers(
    ctx: BotContext<'_>,
    #[description = "Only show members who have hit the graduation message count"]
    ready_only: Option<bool>,
) -> Result<(), BotError> {
    if !has_welcome_wagon_permission(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only Welcome Wagon staff and admins can use this command.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }

    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let Some(new_in_town_id) = ctx.data().config.welcome_new_in_town_role_id else {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "The New In Town role isn't set up yet. Ask an admin to configure it first.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let settings = db::settings::get_guild_settings(&ctx.data().pool, guild_id.get())
        .await
        .ok()
        .flatten();
    let threshold = settings
        .as_ref()
        .and_then(|s| s.welcome_graduation_threshold)
        .unwrap_or(ctx.data().config.welcome_graduation_threshold);

    let role_id = RoleId::new(new_in_town_id);
    let counts = db::activity::get_all_message_counts(&ctx.data().pool).await?;
    let mut enriched: Vec<NewMemberEntry> = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| {
            guild
                .members
                .iter()
                .filter(|m| !m.user.bot() && m.roles.contains(&role_id))
                .map(|m| {
                    let uid = m.user.id.get();
                    NewMemberEntry {
                        uid,
                        name: m.display_name().to_string(),
                        avatar_url: m.face(),
                        msg_count: counts.get(&uid).copied().unwrap_or(0),
                        joined: m.joined_at.map(|ts| ts.unix_timestamp()),
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    if enriched.is_empty() {
        ctx.say("Nobody has the **New In Town** role right now.")
            .await?;
        return Ok(());
    }
    enriched.sort_by(|a, b| {
        b.msg_count
            .cmp(&a.msg_count)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let inv_id = ctx.id();
    let toggle_id = format!("newm_toggle_{inv_id}");
    let grad_id = format!("newm_grad_{inv_id}");
    let prev_id = format!("newm_prev_{inv_id}");
    let ind_id = format!("newm_ind_{inv_id}");
    let next_id = format!("newm_next_{inv_id}");
    let ctrl = NewMembersControls {
        toggle_id: &toggle_id,
        grad_id: &grad_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let mut only_ready = ready_only.unwrap_or(false);
    let (components, mut current_page, mut total_pages, mut page_items) =
        render_newmembers_card(&enriched, threshold, only_ready, 1, Some(ctrl));
    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let ids = (
        toggle_id.clone(),
        grad_id.clone(),
        prev_id.clone(),
        next_id.clone(),
    );
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| {
            let cid = i.data.custom_id.as_str();
            cid == ids.0 || cid == ids.1 || cid == ids.2 || cid == ids.3
        })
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
                        "Only the person who ran `/newmembers` can use these buttons. Run `/newmembers` to open your own!",
                    );
                    continue;
                }
                let still_allowed = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_has_welcome_wagon_permission(ctx.cache(), guild_id, &m, &state)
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
                        build_quick_graduate_modal(&modal_id, &page_items, threshold),
                        (),
                        GRAD_MODAL_WAIT_SECS,
                    )
                    .await;
                    continue;
                }

                if cid == toggle_id {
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
                    current_page,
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
                let live_actor =
                    resolve_live_member(ctx, guild_id, caller_id, modal_sub.member.as_deref())
                        .await;
                let Some(actor) = live_actor
                    .filter(|m| {
                        member_has_welcome_wagon_permission(ctx.cache(), guild_id, m, &state)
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
                let announce = vals.checkbox(FIELD_GRAD_ANNOUNCE).unwrap_or(false);
                let selected_ids: Vec<u64> = vals
                    .select_values(FIELD_GRAD_USERS)
                    .iter()
                    .filter_map(|s| s.parse::<u64>().ok())
                    .collect();

                let mut graduated_names = Vec::new();
                let mut failed_count = 0usize;
                for uid in selected_ids {
                    let Some(entry) = enriched.iter().find(|e| e.uid == uid).cloned() else {
                        continue;
                    };
                    let user_id = UserId::new(uid);
                    let still_has_role = guild_id
                        .member(ctx.http(), user_id)
                        .await
                        .is_ok_and(|m| m.roles.contains(&role_id));
                    if !still_has_role {
                        enriched.retain(|e| e.uid != uid);
                        continue;
                    }
                    if let Err(err) = ctx
                        .http()
                        .remove_member_role(
                            guild_id,
                            user_id,
                            role_id,
                            Some("Graduated by Welcome Wagon."),
                        )
                        .await
                    {
                        error!(user_id = uid, error = %err, "Failed to graduate member via Quick Graduate");
                        failed_count += 1;
                        continue;
                    }
                    let _ = db::graduations::remove_from_queue(&state.pool, uid as i64).await;
                    let _ = db::moderation::record_action(
                        &state.pool,
                        guild_id.get(),
                        "graduate",
                        Some(uid),
                        Some(ctx.channel_id().get()),
                        actor.user.id.get(),
                        "Graduated via /newmembers Quick Graduate",
                    )
                    .await;
                    info!(
                        graduated = %entry.name,
                        by = %actor.user.name,
                        "Member graduated via Quick Graduate modal"
                    );
                    if announce {
                        let card = build_graduation_celebration_v2(
                            user_id,
                            &entry.name,
                            entry.avatar_url.clone(),
                        );
                        let _ = ctx
                            .channel_id()
                            .send_message(
                                ctx.http(),
                                v2_channel_message(
                                    card,
                                    CreateAllowedMentions::new().users(vec![user_id]),
                                ),
                            )
                            .await;
                    }
                    enriched.retain(|e| e.uid != uid);
                    graduated_names.push(format!("**{}**", entry.name));
                }

                let reply = if graduated_names.is_empty() && failed_count > 0 {
                    "Couldn't remove the New In Town role. Check my Manage Roles permission and role position."
                        .to_string()
                } else if graduated_names.is_empty() {
                    "Everyone you picked was already graduated, so I refreshed the list above."
                        .to_string()
                } else if failed_count > 0 {
                    let other_word = if failed_count == 1 { "other" } else { "others" };
                    format!(
                        "🎓 Graduated {} (couldn't update {failed_count} {other_word}; check role permissions).",
                        graduated_names.join(", ")
                    )
                } else {
                    format!(
                        "🎓 Graduated {} and refreshed the list above!",
                        graduated_names.join(", ")
                    )
                };
                reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;

                let (updated, p, tp, items) = render_newmembers_card(
                    &enriched,
                    threshold,
                    only_ready,
                    current_page,
                    Some(ctrl),
                );
                current_page = p;
                total_pages = tp;
                page_items = items;
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
        }
    }

    let still_allowed_on_exit = !revoked
        && (state.config.bot_owner_ids.contains(&caller_id.get())
            || ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&caller_id).cloned())
                .is_some_and(|m| {
                    member_has_welcome_wagon_permission(ctx.cache(), guild_id, &m, &state)
                }));

    if !still_allowed_on_exit {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your Welcome Wagon permissions changed, so this list was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else {
        let (final_card, _, _, _) =
            render_newmembers_card(&enriched, threshold, only_ready, current_page, None);
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}
