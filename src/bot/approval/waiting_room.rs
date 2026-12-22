use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteraction, ComponentInteractionCollector, ComponentInteractionDataKind,
    CreateAllowedMentions, CreateComponent, CreateModal, CreateSelectMenu, CreateSelectMenuKind,
    CreateSelectMenuOption, EditMember, GuildId, InputTextStyle, ModalInteraction, RoleId, UserId,
};
use tracing::warn;

use crate::bot::action::ActionCtx;
use crate::bot::moderation::{
    cached_user_is_staff_moderator, check_hierarchy_for_actor, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};
use crate::bot::ui::{
    ModalValues, PendingModal, V2_COLLECTOR_MAX_SECS, container, defer_modal_ephemeral, divider,
    edit_v2_deferred, modal_note, modal_text_input, pagination_row, reply_modal_ephemeral,
    revoked_access_card, safe_v2_text, select_row, send_v2_deferred, spawn_ephemeral_click_notice,
    text, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::truncate_chars;

use super::pronouns::{build_pronoun_nickname, matches_pronoun_policy, resolve_pronoun_config};
use super::{ApprovalInFlightGuard, ApprovalOutcome, approve_member_locked_handle};

const PER_PAGE: usize = 10;
const IDLE_SECS: u64 = 120;
const MODAL_WAIT_SECS: u64 = 120;
const FIELD_WR_PRONOUNS: &str = "wr_approve_pronouns";
const FIELD_WR_PREF_NAME: &str = "wr_approve_pref_name";

#[derive(Clone)]
struct WaitingMemberEntry {
    user_id: UserId,
    display_name: String,
    username: String,
    joined_unix: Option<i64>,
    is_stranded: bool,
    matches_pronouns: bool,
}

async fn collect_waiting_members(
    ctx: BotContext<'_>,
    guild_id: GuildId,
) -> Vec<WaitingMemberEntry> {
    let cfg = &ctx.data().config;
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let unapproved_role = gcfg.approval_unapproved_role_id.map(RoleId::new);
    let member_role = gcfg.approval_member_role_id.map(RoleId::new);
    let policy = super::ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    let grandfather_cutoff =
        super::resolve_effective_grandfather_cutoff(&ctx.data().pool, guild_id.get(), &gcfg).await;
    let (re, _) = resolve_pronoun_config(&ctx.data(), guild_id).await;

    let mut entries: Vec<WaitingMemberEntry> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.members
                .iter()
                .filter(|m| {
                    !m.user.bot()
                        && m.user.id != g.owner_id
                        && !m.pending()
                        && !m.flags.contains(serenity::GuildMemberFlags::IS_GUEST)
                })
                .filter_map(|m| {
                    let has_unapp = unapproved_role.is_some_and(|r| m.roles.contains(&r));
                    let has_member = member_role.is_some_and(|r| m.roles.contains(&r));
                    if !has_unapp && has_member {
                        return None;
                    }
                    if !has_unapp && member_role.is_none() {
                        return None;
                    }
                    let has_restricted = m.roles.iter().any(|rid| {
                        super::is_restricted_role(
                            rid.get(),
                            g.roles.get(rid).map(|r| r.name.as_str()),
                            &gcfg,
                        )
                    });
                    if has_restricted {
                        return None;
                    }
                    let is_staff = super::is_staff_member(
                        cfg,
                        &gcfg,
                        m.user.id.get(),
                        &m.roles,
                        g.member_permissions(m),
                    );
                    let joined_dt = m
                        .joined_at
                        .and_then(|ts| chrono::DateTime::from_timestamp(ts.unix_timestamp(), 0));
                    let is_stranded = if has_unapp {
                        false
                    } else if super::is_member_stranded_roleless(
                        has_unapp,
                        has_member,
                        m.roles.is_empty(),
                        is_staff,
                        has_restricted,
                        joined_dt,
                        policy,
                        grandfather_cutoff,
                    ) {
                        true
                    } else {
                        return None;
                    };
                    let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
                    let matches_pronouns =
                        effective.is_some_and(|n| matches_pronoun_policy(n, &re));
                    Some(WaitingMemberEntry {
                        user_id: m.user.id,
                        display_name: m.display_name().to_string(),
                        username: m.user.name.to_string(),
                        joined_unix: m.joined_at.map(|ts| ts.unix_timestamp()),
                        is_stranded,
                        matches_pronouns,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    // Longest-waiting members first!
    entries.sort_by_key(|e| (e.joined_unix.unwrap_or(i64::MAX), e.user_id.get()));
    entries
}

#[derive(Clone, Copy)]
struct WaitingControls<'a> {
    approve_id: &'a str,
    prev_id: &'a str,
    ind_id: &'a str,
    next_id: &'a str,
}

fn render_waiting_card<'a>(
    entries: &[WaitingMemberEntry],
    page: usize,
    controls: Option<WaitingControls<'_>>,
) -> (Vec<CreateComponent<'a>>, usize, usize) {
    let total = entries.len();
    let stranded = entries.iter().filter(|e| e.is_stranded).count();
    let total_pages = total.div_ceil(PER_PAGE).max(1);
    let current_page = page.clamp(1, total_pages);
    let start = (current_page - 1) * PER_PAGE;
    let slice: Vec<&WaitingMemberEntry> = entries.iter().skip(start).take(PER_PAGE).collect();

    let body = if slice.is_empty() {
        "✅ The waiting room is completely clear! Everyone has been approved.".to_string()
    } else {
        let lines = slice
            .iter()
            .map(|e| {
                let status = if e.is_stranded {
                    "⚠️ Roleless"
                } else {
                    "⏳ Unapproved"
                };
                let pron = if e.matches_pronouns {
                    " · ✅ has pronouns"
                } else {
                    " · needs pronouns"
                };
                let joined = e
                    .joined_unix
                    .map(|u| format!("joined <t:{u}:R>"))
                    .unwrap_or_else(|| "join time unknown".into());
                format!(
                    "• **{}** (<@{}>) · {status}{pron} · {joined}",
                    e.display_name,
                    e.user_id.get()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        safe_v2_text(&lines, 3_100)
    };

    let subtitle = if stranded > 0 {
        format!("**{total}** waiting ({stranded} roleless / stranded) · oldest first")
    } else {
        let word = if total == 1 { "person" } else { "people" };
        format!("**{total}** {word} waiting · oldest first")
    };

    let heading_glyph = if total > 0 { "⏳" } else { "✅" };
    let mut children = vec![
        text(format!("## {heading_glyph} Waiting Room Queue\n{subtitle}")),
        divider(),
        text(body),
    ];

    if let Some(ctrl) = controls {
        if !slice.is_empty() {
            let opts: Vec<CreateSelectMenuOption<'a>> = slice
                .iter()
                .map(|e| {
                    let desc = if e.matches_pronouns {
                        "Already has pronouns in nickname"
                    } else if e.is_stranded {
                        "Roleless: approve and optionally set pronouns"
                    } else {
                        "Approve and optionally set pronouns"
                    };
                    CreateSelectMenuOption::new(
                        truncate_chars(&format!("{} (@{})", e.display_name, e.username), 95),
                        e.user_id.get().to_string(),
                    )
                    .description(desc)
                })
                .collect();
            children.push(divider());
            children.push(select_row(
                CreateSelectMenu::new(
                    ctrl.approve_id.to_string(),
                    CreateSelectMenuKind::String {
                        options: opts.into(),
                    },
                )
                .placeholder("Quick-approve a member..."),
            ));
        }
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
            "-# Pick someone above to approve them right here · Controls expire after 2m.",
        ));
    } else {
        children.push(text(format!(
            "-# Page {current_page} of {total_pages} · Run `/waitingroom` again to approve members."
        )));
    }

    let accent = if total > 0 {
        Color::GOLD
    } else {
        Color::DARK_GREEN
    };
    (vec![container(accent, children)], current_page, total_pages)
}

fn build_quick_approve_modal<'a>(
    modal_id: &'a str,
    entry: &WaitingMemberEntry,
    hint: Option<&str>,
) -> CreateModal<'a> {
    let hint_note = hint
        .map(|h| format!("\nFormat tip: {h}"))
        .unwrap_or_default();
    CreateModal::new(modal_id, "Quick Approve Member").components(vec![
        modal_note(format!(
            "Approving **{}** (`{}`). Leave pronouns blank to approve with their current name.{hint_note}",
            entry.display_name,
            entry.user_id.get()
        )),
        modal_text_input(
            "Pronouns (optional)",
            "e.g. she/her, they/them, any, none, or multiple sets like she/her, they/them.",
            FIELD_WR_PRONOUNS,
            InputTextStyle::Short,
            Some("Leave blank to keep their current nickname".into()),
            None,
            false,
            28,
        ),
        modal_text_input(
            "Preferred Name (optional)",
            "Short name to use if their current username is too long for Discord's 32-char limit.",
            FIELD_WR_PREF_NAME,
            InputTextStyle::Short,
            Some("Optional short name".into()),
            None,
            false,
            24,
        ),
    ])
}

enum WaitingLoopEvent {
    Component(ComponentInteraction),
    Modal(ModalInteraction),
    ModalExpired,
    Stop,
}

/// View everyone waiting for approval (plus stranded roleless members) and approve them in place.
#[poise::command(slash_command, guild_only)]
pub async fn waitingroom(ctx: BotContext<'_>) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators or admins can view the waiting room queue.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        ctx.send(
            poise::CreateReply::default()
                .content(
                    "Pronoun approval isn't configured for this server yet. Enable it and set the Waiting Room, Unapproved, and Member roles in the Staff Dashboard first.",
                )
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    ctx.defer_ephemeral().await?;

    let inv_id = ctx.id();
    let approve_id = format!("wr_approve_{inv_id}");
    let prev_id = format!("wr_prev_{inv_id}");
    let ind_id = format!("wr_ind_{inv_id}");
    let next_id = format!("wr_next_{inv_id}");
    let ctrl = WaitingControls {
        approve_id: &approve_id,
        prev_id: &prev_id,
        ind_id: &ind_id,
        next_id: &next_id,
    };

    let mut entries = collect_waiting_members(ctx, guild_id).await;
    let (card, mut current_page, mut total_pages) = render_waiting_card(&entries, 1, Some(ctrl));
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    if entries.is_empty() {
        return Ok(());
    }

    let state = ctx.data();
    let caller_id = ctx.author().id;
    let ids = [approve_id.clone(), prev_id.clone(), next_id.clone()];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut seq = 0u32;
    let mut pending_modal: Option<PendingModal<'_, UserId>> = None;
    let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(IDLE_SECS);
    let mut revoked = false;

    loop {
        let event = match pending_modal.as_mut() {
            Some(pm) => tokio::select! {
                _ = state.shutdown.cancelled() => WaitingLoopEvent::Stop,
                _ = tokio::time::sleep_until(idle_deadline) => WaitingLoopEvent::Stop,
                c = stream.next() => c.map_or(WaitingLoopEvent::Stop, WaitingLoopEvent::Component),
                m = pm.next() => m.map_or(WaitingLoopEvent::ModalExpired, WaitingLoopEvent::Modal),
            },
            None => tokio::select! {
                _ = state.shutdown.cancelled() => WaitingLoopEvent::Stop,
                res = tokio::time::timeout_at(idle_deadline, stream.next()) => {
                    res.ok().flatten().map_or(WaitingLoopEvent::Stop, WaitingLoopEvent::Component)
                }
            },
        };

        match event {
            WaitingLoopEvent::Stop => break,
            WaitingLoopEvent::ModalExpired => pending_modal = None,
            WaitingLoopEvent::Component(comp) => {
                if comp.user.id != caller_id {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Only the staff member who ran `/waitingroom` can use these controls.",
                    );
                    continue;
                }
                let gcfg = state.guild_config(guild_id.get()).await;
                let still_mod = comp.guild_id == Some(guild_id)
                    && resolve_live_member(ctx, guild_id, caller_id, comp.member.as_deref())
                        .await
                        .is_some_and(|m| {
                            member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &gcfg)
                        });
                if !still_mod {
                    spawn_ephemeral_click_notice(
                        ctx.serenity_context().http.clone(),
                        comp,
                        "Your moderator permissions changed, so please run `/waitingroom` again.",
                    );
                    revoked = true;
                    break;
                }

                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(IDLE_SECS);
                pending_modal = None;
                let cid = comp.data.custom_id.as_str();

                if cid == approve_id {
                    let selected_uid = match &comp.data.kind {
                        ComponentInteractionDataKind::StringSelect { values } => values
                            .first()
                            .and_then(|v| v.parse::<u64>().ok())
                            .map(UserId::new),
                        _ => None,
                    };
                    let Some(uid) = selected_uid else {
                        continue;
                    };
                    let Some(entry) = entries.iter().find(|e| e.user_id == uid) else {
                        spawn_ephemeral_click_notice(
                            ctx.serenity_context().http.clone(),
                            comp,
                            "That person is no longer in the waiting list.",
                        );
                        continue;
                    };
                    seq = seq.wrapping_add(1);
                    let modal_id = format!("wr_modal_{inv_id}_{seq}");
                    let (_, hint) = resolve_pronoun_config(&state, guild_id).await;
                    let modal = build_quick_approve_modal(&modal_id, entry, hint.as_deref());
                    pending_modal =
                        PendingModal::open(ctx, &comp, &modal_id, modal, uid, MODAL_WAIT_SECS)
                            .await;
                    continue;
                }

                if cid == prev_id {
                    current_page = current_page.saturating_sub(1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }
                entries = collect_waiting_members(ctx, guild_id).await;
                let (updated, p, tp) = render_waiting_card(&entries, current_page, Some(ctrl));
                current_page = p;
                total_pages = tp;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            WaitingLoopEvent::Modal(modal_sub) => {
                let Some(target_uid) = pending_modal.take().map(|pm| pm.tag) else {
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
                    .filter(|_| modal_sub.guild_id == Some(guild_id))
                    .filter(|m| member_is_staff_moderator(ctx.cache(), guild_id, m, &state, &gcfg))
                else {
                    reply_modal_ephemeral(
                        ctx.http(),
                        &modal_sub,
                        "Your moderator permissions changed, so nothing was applied.",
                    )
                    .await;
                    revoked = true;
                    break;
                };
                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(IDLE_SECS);
                let reply = process_waiting_room_approve(
                    ActionCtx::from_command(ctx, &state),
                    guild_id,
                    target_uid,
                    &actor,
                    &modal_sub,
                )
                .await;
                reply_modal_ephemeral(ctx.http(), &modal_sub, reply).await;

                entries = collect_waiting_members(ctx, guild_id).await;
                let (updated, p, tp) = render_waiting_card(&entries, current_page, Some(ctrl));
                current_page = p;
                total_pages = tp;
                edit_v2_deferred(ctx, updated, CreateAllowedMentions::new()).await;
            }
        }
    }

    let gcfg = state.guild_config(guild_id.get()).await;
    let still_mod =
        !revoked && cached_user_is_staff_moderator(ctx.cache(), guild_id, caller_id, &state, &gcfg);
    if !still_mod {
        edit_v2_deferred(
            ctx,
            revoked_access_card("Your moderator permissions changed, so this view was closed."),
            CreateAllowedMentions::new(),
        )
        .await;
    } else {
        let (final_card, _, _) = render_waiting_card(&entries, current_page, None);
        edit_v2_deferred(ctx, final_card, CreateAllowedMentions::new()).await;
    }
    Ok(())
}

async fn process_waiting_room_approve(
    ctx: ActionCtx<'_>,
    guild_id: GuildId,
    target_uid: UserId,
    actor: &serenity::Member,
    modal_sub: &ModalInteraction,
) -> String {
    let Ok(member) = guild_id.member(ctx.http(), target_uid).await else {
        return "That person isn't in the server anymore.".into();
    };
    if member.user.bot() {
        return "Bots don't need approval.".into();
    }
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    if !gcfg.approval_ready() {
        return "Pronoun approval isn't configured for this server anymore.".into();
    }
    if let (Some(mr), Some(ur)) = (
        gcfg.approval_member_role_id.map(RoleId::new),
        gcfg.approval_unapproved_role_id.map(RoleId::new),
    ) && member.roles.contains(&mr)
        && !member.roles.contains(&ur)
    {
        return format!("ℹ️ **{}** is already approved.", member.display_name());
    }

    let vals = ModalValues::extract(&modal_sub.data.components);
    let raw_pronouns = vals.text(FIELD_WR_PRONOUNS);
    let raw_pref = vals.text(FIELD_WR_PREF_NAME);

    if raw_pronouns.is_some()
        && let Err(msg) =
            check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &member)
    {
        return msg.to_string();
    }

    let Some(_guard) = ApprovalInFlightGuard::try_acquire(
        &ctx.data().approvals_in_flight,
        guild_id.get(),
        target_uid.get(),
    ) else {
        return "⏳ I'm already approving that member. Give it a second!".into();
    };

    let (re, hint) = resolve_pronoun_config(ctx.data(), guild_id).await;
    let mut nick_note = String::new();
    let mut nick_warning = String::new();
    let mut updated_nick: Option<String> = None;

    if let Some(p) = raw_pronouns {
        let fallback_name = member
            .user
            .global_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&member.user.name);
        match build_pronoun_nickname(
            fallback_name,
            member.nick.as_deref(),
            raw_pref,
            p,
            &re,
            hint.as_deref(),
        ) {
            Ok(nick) => {
                if let Err(err) = guild_id
                    .edit_member(ctx.http(), target_uid, EditMember::new().nickname(&nick))
                    .await
                {
                    warn!(user_id = target_uid.get(), error = %err, "Failed to update nickname in /waitingroom approve");
                    nick_warning = "⚠️ Couldn't update their nickname (check my Manage Nicknames permission and role order), so I approved their roles anyway.\n".into();
                } else {
                    nick_note = format!(" (nickname set to `{nick}`)");
                    updated_nick = Some(nick);
                }
            }
            Err(err) => return err,
        }
    }

    let effective_after = updated_nick
        .as_deref()
        .or(member.nick.as_deref())
        .or(member.user.global_name.as_deref());
    let missing_pronouns_after = !effective_after.is_some_and(|n| matches_pronoun_policy(n, &re));

    match approve_member_locked_handle(
        ctx.http(),
        ctx.cache(),
        guild_id,
        target_uid,
        &member.roles,
        Some(actor.user.id.get()),
        None,
        ctx.data(),
    )
    .await
    {
        Ok(ApprovalOutcome::AlreadyApproved) => {
            format!(
                "{nick_warning}ℹ️ **{}** is already approved.",
                member.display_name()
            )
        }
        Ok(ApprovalOutcome::Approved {
            granted_new_in_town,
        }) => {
            let _ = db::admin_audit::record(
                &ctx.data().pool,
                audit_entry_for_user(
                    &actor.user,
                    guild_id.get(),
                    AuditCategory::Onboarding,
                    "onboarding.member_approved",
                    "Approved member via /waitingroom",
                )
                .target_member(target_uid.get(), member.display_name())
                .details(serde_json::json!({
                    "granted_new_in_town": granted_new_in_town,
                    "nickname_updated": updated_nick.is_some(),
                    "source": "waitingroom",
                })),
            )
            .await;
            let nit_label = crate::bot::role_display_name(
                ctx.cache(),
                guild_id,
                gcfg.welcome_new_in_town_role_id,
                "Newcomer",
            );
            let nit = if granted_new_in_town {
                format!(" and added to **{nit_label}**")
            } else {
                String::new()
            };
            let warn_line = if missing_pronouns_after {
                "\n⚠️ Heads up: their display name doesn't match the pronoun format yet, so the hourly check may revert them unless they run `/pronouns`."
            } else {
                ""
            };
            format!(
                "{nick_warning}✅ Approved **{}**{nick_note}{nit}. Queue refreshed.{warn_line}",
                member.display_name()
            )
        }
        Err(msg) => format!("{nick_warning}❌ {msg}"),
    }
}
