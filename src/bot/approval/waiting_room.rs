use std::time::Duration;

use poise::serenity_prelude as serenity;
use serenity::{
    Color, ComponentInteractionCollector, ComponentInteractionDataKind, CreateAllowedMentions,
    CreateComponent, CreateModal, CreateSelectMenu, CreateSelectMenuKind, CreateSelectMenuOption,
    EditMember, GuildId, InputTextStyle, UserId,
};
use tracing::warn;

use crate::bot::forms::{Form, ListEvent, OpenList, Outcome, Submission, TakenOff, open_from_list};
use crate::bot::moderation::{
    cached_user_is_staff_moderator, check_hierarchy_for_actor, is_staff_moderator,
    member_is_staff_moderator, resolve_live_member,
};
use crate::bot::ui::{
    V2_COLLECTOR_MAX_SECS, container, divider, edit_v2_deferred, modal_note, modal_text_input,
    pagination_row, revoked_access_card, safe_v2_text, select_row, send_v2_deferred,
    spawn_ephemeral_click_notice, text, update_v2_component,
};
use crate::bot::{BotContext, BotError, audit_entry_for_user};
use crate::db;
use crate::db::admin_audit::AuditCategory;
use crate::serde_snowflake::truncate_chars;

use super::pronouns::{build_pronoun_nickname, matches_pronoun_policy, resolve_pronoun_config};
use super::waiting::{NotWaiting, WaitingRule};
use super::{ApprovalInFlightGuard, ApprovalOutcome, approve_member_locked_handle};

const PER_PAGE: usize = 10;
const WAITING_ROOM_IDLE: Duration = Duration::from_secs(120);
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

/// Everyone who is waiting, except for the people who were let in from this list just now.
async fn collect_waiting_members(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    rule: &WaitingRule<'_>,
    approved: &mut TakenOff,
) -> Vec<WaitingMemberEntry> {
    let state = ctx.data();
    let (re, _) = resolve_pronoun_config(&state, guild_id).await;

    let mut entries: Vec<WaitingMemberEntry> = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            g.members
                .iter()
                .filter_map(|m| {
                    let waiting = rule.check(&g, m).ok()?;
                    let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
                    Some(WaitingMemberEntry {
                        user_id: m.user.id,
                        display_name: m.display_name().to_string(),
                        username: m.user.name.to_string(),
                        joined_unix: m.joined_at.map(|ts| ts.unix_timestamp()),
                        is_stranded: waiting.stranded,
                        matches_pronouns: effective.is_some_and(|n| matches_pronoun_policy(n, &re)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    approved.leave_out(&mut entries, |e| e.user_id);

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

fn build_quick_approve_modal(
    list: &OpenList,
    entry: &WaitingMemberEntry,
    hint: Option<&str>,
) -> CreateModal<'static> {
    let hint_note = hint
        .map(|h| format!("\nFormat tip: {h}"))
        .unwrap_or_default();
    let id = Form::Approve {
        user: entry.user_id,
    }
    .id(Some(list));
    CreateModal::new(id, "Quick Approve Member").components(vec![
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
            "Goes with the pronouns above. Use it if their name is too long for a nickname.",
            FIELD_WR_PREF_NAME,
            InputTextStyle::Short,
            Some("Optional short name".into()),
            None,
            false,
            24,
        ),
    ])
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

    let state = ctx.data();
    let mut rule = WaitingRule::load(&state, guild_id).await?;
    let mut approved = TakenOff::default();
    let mut entries = collect_waiting_members(ctx, guild_id, &rule, &mut approved).await;
    let (card, mut current_page, mut total_pages) = render_waiting_card(&entries, 1, Some(ctrl));
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    if entries.is_empty() {
        return Ok(());
    }

    let caller_id = ctx.author().id;
    let ids = [approve_id.clone(), prev_id.clone(), next_id.clone()];
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| ids.iter().any(|id| id == i.data.custom_id.as_str()))
        .timeout(Duration::from_secs(V2_COLLECTOR_MAX_SECS))
        .stream();

    let mut open_list = OpenList::new(ctx, WAITING_ROOM_IDLE);
    let mut revoked = false;

    loop {
        match open_list.next(&mut stream).await {
            ListEvent::Stop => break,
            ListEvent::Click(comp) => {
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

                open_list.keep_open();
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
                    let (_, hint) = resolve_pronoun_config(&state, guild_id).await;
                    let form = build_quick_approve_modal(&open_list, entry, hint.as_deref());
                    open_from_list(ctx.http(), &comp, form).await;
                    continue;
                }

                if cid == prev_id {
                    current_page = current_page.saturating_sub(1).max(1);
                } else if cid == next_id {
                    current_page = (current_page + 1).min(total_pages);
                }
                rule.refresh().await;
                entries = collect_waiting_members(ctx, guild_id, &rule, &mut approved).await;
                let (updated, p, tp) = render_waiting_card(&entries, current_page, Some(ctrl));
                current_page = p;
                total_pages = tp;
                let _ =
                    update_v2_component(ctx.http(), &comp, updated, CreateAllowedMentions::new())
                        .await;
            }
            ListEvent::FormDone { dealt_with } => {
                let gcfg = state.guild_config(guild_id.get()).await;
                let still_mod = resolve_live_member(ctx, guild_id, caller_id, None)
                    .await
                    .is_some_and(|m| {
                        member_is_staff_moderator(ctx.cache(), guild_id, &m, &state, &gcfg)
                    });
                if !still_mod {
                    revoked = true;
                    break;
                }
                approved.add(dealt_with);
                rule.refresh().await;
                entries = collect_waiting_members(ctx, guild_id, &rule, &mut approved).await;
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

/// It takes the switch, the waiting room's channel and both roles to let someone in.
const NOT_SET_UP: &str = "Pronoun approval is switched off or not fully set up right now, so nobody was approved. An admin can check it in **Setup & Settings**.";

/// Why approving someone would do nothing, or shouldn't be done from an old form.
fn why_not(reason: NotWaiting, name: &str) -> String {
    match reason {
        NotWaiting::NotUsed => NOT_SET_UP.into(),
        NotWaiting::Bot => "Bots don't need approval.".into(),
        NotWaiting::Owner => "The server's owner doesn't need approval.".into(),
        NotWaiting::StillScreening => format!(
            "**{name}** hasn't accepted the server's rules in Discord yet, so they can't be approved until they do."
        ),
        NotWaiting::Guest => format!(
            "**{name}** is a guest with temporary access, so they can't be given the full Member role."
        ),
        NotWaiting::AlreadyIn => format!("ℹ️ **{name}** is already approved."),
        NotWaiting::Restricted => format!(
            "**{name}** has a restricted role now, so they weren't approved. To let them in anyway, use `/approve`."
        ),
        NotWaiting::NotInWaitingRoom => format!(
            "**{name}** isn't in the waiting room anymore, so nothing was changed. To give them the Member role anyway, use `/approve`."
        ),
    }
}

/// Approves the member named on the Quick Approve form. `Err` means nobody was approved.
pub(crate) async fn submit_quick_approve(
    form: Submission<'_>,
    user_id: UserId,
) -> Result<Outcome, String> {
    let Submission {
        ctx,
        guild_id,
        actor,
        ..
    } = form;
    let state = ctx.data();
    let off_the_list = |reply| Outcome {
        reply,
        dealt_with: vec![user_id],
    };
    let member = ctx.live_member(guild_id, user_id).await?;
    let cant_check = "Couldn't check who is waiting right now. Please try again in a moment.";
    let rule = WaitingRule::load(state, guild_id).await.map_err(|err| {
        warn!(%guild_id, error = %err, "Couldn't check who is waiting");
        cant_check
    })?;
    if !rule.settings().approval_ready() {
        return Err(NOT_SET_UP.into());
    }
    let checked = ctx
        .cache()
        .guild(guild_id)
        .map(|guild| rule.check(&guild, &member))
        .ok_or(cant_check)?;
    if let Err(reason) = checked {
        return Ok(off_the_list(Err(why_not(reason, member.display_name()))));
    }

    let vals = form.values();
    let (pronouns, preferred_name) = (vals.text(FIELD_WR_PRONOUNS), vals.text(FIELD_WR_PREF_NAME));
    if pronouns.is_none() && preferred_name.is_some() {
        return Err("Add their pronouns to set a preferred name, or leave both blank to approve them with their current name.".into());
    }
    if pronouns.is_some() {
        check_hierarchy_for_actor(ctx.cache(), ctx.bot_id(), guild_id, actor, &member)?;
    }

    let Some(_guard) = ApprovalInFlightGuard::try_acquire(
        &state.approvals_in_flight,
        guild_id.get(),
        user_id.get(),
    ) else {
        return Err("⏳ I'm already approving that member. Give it a second!".into());
    };

    let (re, hint) = resolve_pronoun_config(state, guild_id).await;
    let new_nick = match pronouns {
        Some(pronouns) => {
            let fallback_name = member
                .user
                .global_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&member.user.name);
            Some(build_pronoun_nickname(
                fallback_name,
                member.nick.as_deref(),
                preferred_name,
                pronouns,
                &re,
                hint.as_deref(),
            )?)
        }
        None => None,
    };
    let nick_saved = match &new_nick {
        Some(nick) => guild_id
            .edit_member(ctx.http(), user_id, EditMember::new().nickname(nick))
            .await
            .inspect_err(|err| {
                warn!(user_id = user_id.get(), error = %err, "Failed to update nickname in /waitingroom approve");
            })
            .is_ok(),
        None => false,
    };
    let nick_failed = new_nick.is_some() && !nick_saved;
    let saved_nick = new_nick.filter(|_| nick_saved);

    let approval = approve_member_locked_handle(
        ctx.http(),
        ctx.cache(),
        guild_id,
        user_id,
        &member.roles,
        Some(actor.user.id.get()),
        None,
        state,
    )
    .await;
    let approved = match approval {
        Ok(ApprovalOutcome::AlreadyApproved) => {
            why_not(NotWaiting::AlreadyIn, member.display_name())
        }
        Ok(ApprovalOutcome::Approved {
            granted_new_in_town,
        }) => {
            let _ = db::admin_audit::record(
                &state.pool,
                audit_entry_for_user(
                    &actor.user,
                    guild_id.get(),
                    AuditCategory::Onboarding,
                    "onboarding.member_approved",
                    "Approved member via /waitingroom",
                )
                .target_member(user_id.get(), member.display_name())
                .details(serde_json::json!({
                    "granted_new_in_town": granted_new_in_town,
                    "nickname_updated": saved_nick.is_some(),
                    "source": "waitingroom",
                })),
            )
            .await;
            let newcomer = if granted_new_in_town {
                let gcfg = state.guild_config(guild_id.get()).await;
                let label = crate::bot::role_display_name(
                    ctx.cache(),
                    guild_id,
                    gcfg.welcome_new_in_town_role_id,
                    "Newcomer",
                );
                format!(" and added to **{label}**")
            } else {
                String::new()
            };
            format!("✅ Approved **{}**{newcomer}.", member.display_name())
        }
        Err(reason) => {
            let nick_note = match &saved_nick {
                Some(nick) => format!(" Their nickname is already set to `{nick}`."),
                None => String::new(),
            };
            return Err(format!("❌ {reason}{nick_note}"));
        }
    };

    let shown_name = saved_nick
        .as_deref()
        .or(member.nick.as_deref())
        .or(member.user.global_name.as_deref());
    let mut reply = approved;
    if let Some(nick) = &saved_nick {
        reply.push_str(&format!(" Nickname set to `{nick}`."));
    }
    if nick_failed {
        reply.push_str("\n⚠️ Their nickname wasn't changed. Check my Manage Nicknames permission and that my role is above theirs.");
    }
    if !shown_name.is_some_and(|name| matches_pronoun_policy(name, &re)) {
        reply.push_str("\n⚠️ Heads up: their display name doesn't match the pronoun format yet, so the hourly check may revert them unless they run `/pronouns`.");
    }
    Ok(off_the_list(if nick_failed {
        Err(reply)
    } else {
        Ok(reply)
    }))
}
