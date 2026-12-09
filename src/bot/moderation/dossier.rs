use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, CreateAllowedMentions, CreateButton, CreateComponent, CreateSelectMenu,
    CreateSelectMenuKind, CreateSelectMenuOption, GuildId, Member, RoleId, User,
};

use crate::bot::ui::{
    button_row, container, divider, section_thumb, select_row, send_v2_deferred, text,
    unicode_emoji,
};
use crate::bot::welcome_wagon::member_has_welcome_wagon_permission_with_config;
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::warnings::WarningRow;
use crate::serde_snowflake::truncate_chars;

use super::auth::{
    can_actor_manage_staff_notes_for, can_actor_view_staff_notes_for, check_hierarchy_for_actor,
    is_staff_moderator, member_can_timeout, resolve_live_member,
};
use super::dossier_actions::{DossierActionButtons, run_dossier_action_loop};
use super::dossier_views::{DossierTab, build_dossier_tab_body};
use super::flag_resolve_modal::can_actor_resolve_warning;

/// Build the Components V2 `/dossier` workstation card for `user` (reused for initial render,
/// tab switching, live modal refreshes, and timeout button cleanup).
pub(super) async fn build_dossier_card<'a>(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    tab: DossierTab,
    actions: Option<&DossierActionButtons>,
    fresh_member: Option<Member>,
) -> Result<(Vec<CreateComponent<'a>>, Vec<WarningRow>), BotError> {
    let uid = user.id.get();
    let gid = guild_id.get();
    let gcfg = ctx.data().guild_config(gid).await;

    struct CachedMemberInfo {
        display_name: String,
        avatar_url: String,
        joined_unix: Option<i64>,
        timeout_unix: Option<i64>,
        has_member_role: bool,
        has_unapproved_role: bool,
        has_new_in_town: bool,
        role_mentions: Vec<String>,
    }

    let resolved_member = match fresh_member {
        Some(m) => Some(m),
        None => {
            let cached_member = ctx
                .cache()
                .guild(guild_id)
                .and_then(|g| g.members.get(&user.id).cloned());
            match cached_member {
                Some(m) => Some(m),
                None => guild_id.member(ctx.http(), user.id).await.ok(),
            }
        }
    };
    let in_guild = resolved_member.is_some();

    let ban_info = if !in_guild {
        ctx.http().get_ban(guild_id, user.id).await.ok().flatten()
    } else {
        None
    };

    let actor_member = resolve_live_member(ctx, guild_id, ctx.author().id, None).await;
    let can_view_notes = actor_member.as_ref().is_some_and(|a| {
        can_actor_view_staff_notes_for(ctx.cache(), guild_id, a, user.id, &ctx.data())
    });
    let can_manage_notes = actor_member.as_ref().is_some_and(|a| {
        can_actor_manage_staff_notes_for(ctx.cache(), guild_id, a, user.id, &ctx.data()).is_ok()
    });
    let can_moderate_target = resolved_member.as_ref().is_some_and(|tm| {
        actor_member.as_ref().is_some_and(|am| {
            check_hierarchy_for_actor(ctx.cache(), ctx.framework().bot_id(), guild_id, am, tm)
                .is_ok()
        })
    });

    let cached = resolved_member.map(|m| {
        let now_unix = chrono::Utc::now().timestamp();
        let timeout_unix = m
            .communication_disabled_until
            .map(|ts| ts.unix_timestamp())
            .filter(|&ts| ts > now_unix);
        let role_positions: std::collections::HashMap<RoleId, i16> = ctx
            .cache()
            .guild(guild_id)
            .map(|g| g.roles.iter().map(|r| (r.id, r.position)).collect())
            .unwrap_or_default();
        let mut roles_sorted: Vec<(i16, u64)> = m
            .roles
            .iter()
            .map(|rid| {
                (
                    role_positions.get(rid).copied().unwrap_or(i16::MIN),
                    rid.get(),
                )
            })
            .collect();
        roles_sorted.sort_by_key(|a| std::cmp::Reverse(a.0));
        let role_mentions: Vec<String> = roles_sorted
            .into_iter()
            .take(10)
            .map(|(_, rid)| format!("<@&{rid}>"))
            .collect();
        CachedMemberInfo {
            display_name: m.display_name().to_string(),
            avatar_url: m.face(),
            joined_unix: m.joined_at.map(|ts| ts.unix_timestamp()),
            timeout_unix,
            has_member_role: gcfg
                .approval_member_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            has_unapproved_role: gcfg
                .approval_unapproved_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            has_new_in_town: gcfg
                .welcome_new_in_town_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            role_mentions,
        }
    });

    let pool = &ctx.data().pool;
    let profile = db::levels::get_user(pool, uid, gid).await?;
    let rank = db::levels::get_user_rank(pool, uid, gid).await?;
    let message_count = db::activity::get_message_count(pool, gid, uid).await?;
    let (total_warns, active_warns) = db::warnings::count_user_warnings(pool, gid, uid)
        .await
        .unwrap_or((0, 0));

    let (display_name, avatar_url, status_line, roles_text) = match &cached {
        Some(info) => {
            let mut tags = Vec::new();
            if user.bot() {
                tags.push("🤖 Bot");
            } else if info.has_unapproved_role {
                tags.push("⏳ Unapproved");
            } else if info.has_member_role {
                tags.push("✅ Approved");
            } else if info.role_mentions.is_empty() {
                tags.push("⚠️ Roleless");
            } else {
                tags.push("👤 Member");
            }
            if info.has_new_in_town {
                tags.push("🌱 New In Town");
            }
            let joined = info
                .joined_unix
                .map(|j| format!("<t:{j}:R>"))
                .unwrap_or_else(|| "Unknown".into());
            let timeout_suffix = info
                .timeout_unix
                .map(|ts| {
                    tags.push("🔇 Timed Out");
                    format!(" · Ends <t:{ts}:R>")
                })
                .unwrap_or_default();
            let status = format!(
                "{}{timeout_suffix}\nJoined {joined} · Account created <t:{}:R>",
                tags.join(" · "),
                user.id.created_at().unix_timestamp()
            );
            let roles = if info.role_mentions.is_empty() {
                "None".to_string()
            } else {
                info.role_mentions.join(" ")
            };
            (
                info.display_name.clone(),
                info.avatar_url.clone(),
                status,
                roles,
            )
        }
        None => {
            let status = match &ban_info {
                Some(ban) => {
                    let ban_reason = ban
                        .reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|r| format!("\nBan reason: _{}_", truncate_chars(r, 120)))
                        .unwrap_or_default();
                    format!(
                        "🔨 **Currently Banned** · Account created <t:{}:R>{ban_reason}",
                        user.id.created_at().unix_timestamp()
                    )
                }
                None => format!(
                    "🚪 **Not in the server** · Account created <t:{}:R>",
                    user.id.created_at().unix_timestamp()
                ),
            };
            (
                user.display_name().to_string(),
                user.face(),
                status,
                if ban_info.is_some() {
                    "None (banned)".to_string()
                } else {
                    "None (left server)".to_string()
                },
            )
        }
    };

    let (xp, level) = profile.as_ref().map(|p| (p.xp, p.level)).unwrap_or((0, 1));
    let rank_str = rank
        .map(|r| format!("#{r}"))
        .unwrap_or_else(|| "Unranked".into());
    let legacy_notes = profile
        .as_ref()
        .map(|p| p.notes.trim())
        .filter(|s| !s.is_empty());

    let (tab_children, active_warns_list, accent) = build_dossier_tab_body(
        pool,
        guild_id,
        user,
        tab,
        &roles_text,
        legacy_notes,
        can_view_notes,
    )
    .await?;

    let active_warn_badge = if active_warns > 0 {
        format!("⚠️ **{active_warns}** active")
    } else {
        "✅ **0** active".to_string()
    };
    let mut children = vec![
        section_thumb(
            vec![
                format!("## 🗂️ Staff Dossier: {display_name}"),
                format!("User: `{}` (`{uid}`)\n{status_line}", user.name),
                format!(
                    "**Lv. {level}** (`{xp} XP` · {rank_str}) · **{message_count}** msgs · {active_warn_badge} / **{total_warns}** total warnings"
                ),
            ],
            avatar_url,
            Some("Member avatar".into()),
        ),
        divider(),
    ];
    children.extend(tab_children);

    if let Some(btns) = actions {
        let tk = tab.key();
        children.push(divider());
        children.push(select_row(
            CreateSelectMenu::new(
                btns.tab_id.clone(),
                CreateSelectMenuKind::String {
                    options: vec![
                        CreateSelectMenuOption::new("📋 Overview", "overview")
                            .default_selection(tk == "overview"),
                        CreateSelectMenuOption::new("⚠️ Full Warnings", "warnings")
                            .default_selection(tk == "warnings"),
                        CreateSelectMenuOption::new("📝 Full Staff Notes", "notes")
                            .default_selection(tk == "notes"),
                        CreateSelectMenuOption::new("📜 Recent Mod Logs", "modlogs")
                            .default_selection(tk == "modlogs"),
                    ]
                    .into(),
                },
            )
            .placeholder("Switch dossier section..."),
        ));

        let resolvable: Vec<CreateSelectMenuOption<'a>> = active_warns_list
            .iter()
            .filter(|w| {
                can_actor_resolve_warning(ctx.cache(), &ctx.data(), guild_id, ctx.author().id, w)
            })
            .take(10)
            .map(|w| {
                CreateSelectMenuOption::new(
                    truncate_chars(
                        &format!("#{} [{}] {}", w.id, w.warning_type.to_uppercase(), w.reason),
                        95,
                    ),
                    w.id.to_string(),
                )
                .description("Open resolution form")
            })
            .collect();
        if !resolvable.is_empty() {
            children.push(select_row(
                CreateSelectMenu::new(
                    btns.resolve_id.clone(),
                    CreateSelectMenuKind::String {
                        options: resolvable.into(),
                    },
                )
                .placeholder("Resolve an active warning..."),
            ));
        }

        let mut row_btns = Vec::new();
        if can_manage_notes {
            row_btns.push(
                CreateButton::new(btns.note_id.clone())
                    .label("Add Note")
                    .emoji(unicode_emoji("📝"))
                    .style(ButtonStyle::Primary),
            );
        }
        if can_moderate_target {
            row_btns.push(
                CreateButton::new(btns.warn_id.clone())
                    .label("Warn")
                    .emoji(unicode_emoji("⚠️"))
                    .style(ButtonStyle::Secondary),
            );
            if btns.allow_timeout {
                row_btns.push(
                    CreateButton::new(btns.timeout_id.clone())
                        .label("Timeout")
                        .emoji(unicode_emoji("🔇"))
                        .style(ButtonStyle::Danger),
                );
                if cached.as_ref().is_some_and(|c| c.timeout_unix.is_some()) {
                    row_btns.push(
                        CreateButton::new(btns.untimeout_id.clone())
                            .label("Lift Timeout")
                            .emoji(unicode_emoji("🔊"))
                            .style(ButtonStyle::Success),
                    );
                }
            }
        }
        let is_guild_owner = ctx
            .cache()
            .guild(guild_id)
            .is_some_and(|g| g.owner_id == user.id);
        let approval_configured = gcfg.approval_ready();
        let needs_approval = approval_configured
            && !user.bot()
            && user.id != ctx.author().id
            && !is_guild_owner
            && cached
                .as_ref()
                .is_some_and(|c| c.has_unapproved_role || !c.has_member_role);
        if needs_approval && row_btns.len() < 5 {
            row_btns.push(
                CreateButton::new(btns.approve_id.clone())
                    .label("Approve")
                    .emoji(unicode_emoji("✅"))
                    .style(ButtonStyle::Success),
            );
        }
        let can_grad_target = btns.allow_graduate
            && gcfg.welcome_wagon_ready()
            && !user.bot()
            && user.id != ctx.author().id
            && !is_guild_owner
            && cached.as_ref().is_some_and(|c| c.has_new_in_town);
        if can_grad_target && row_btns.len() < 5 {
            row_btns.push(
                CreateButton::new(btns.graduate_id.clone())
                    .label("Graduate")
                    .emoji(unicode_emoji("🎓"))
                    .style(ButtonStyle::Success),
            );
        }

        if !row_btns.is_empty() {
            children.push(button_row(row_btns));
        }
        children.push(text(
            "-# Switch tabs or take action right here · Controls expire after 3m of inactivity.",
        ));
    } else {
        children.push(text(
            "-# Controls timed out · Run `/dossier` again if you need them.",
        ));
    }

    Ok((vec![container(accent, children)], active_warns_list))
}

/// Open the full interactive Staff Dossier workstation (shared by `/dossier` and the User Context Menu).
pub(crate) async fn open_dossier_workstation(
    ctx: BotContext<'_>,
    user: User,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("Only moderators or admins can view staff dossiers.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

    let inv_id = ctx.id();
    let gcfg = ctx.data().guild_config(guild_id.get()).await;
    let author_member = ctx.author_member().await;
    let allow_timeout = author_member
        .as_deref()
        .is_some_and(|m| member_can_timeout(ctx.cache(), guild_id, m));
    let allow_graduate = author_member.as_deref().is_some_and(|m| {
        member_has_welcome_wagon_permission_with_config(
            ctx.cache(),
            guild_id,
            m,
            &ctx.data(),
            &gcfg,
        )
    });
    let buttons = DossierActionButtons {
        tab_id: format!("dossier_tab_{inv_id}"),
        resolve_id: format!("dossier_resolve_{inv_id}"),
        note_id: format!("dossier_note_{inv_id}"),
        warn_id: format!("dossier_warn_{inv_id}"),
        timeout_id: format!("dossier_timeout_{inv_id}"),
        untimeout_id: format!("dossier_untimeout_{inv_id}"),
        approve_id: format!("dossier_approve_{inv_id}"),
        graduate_id: format!("dossier_graduate_{inv_id}"),
        allow_timeout,
        allow_graduate,
    };

    let (components, active_warns) = build_dossier_card(
        ctx,
        guild_id,
        &user,
        DossierTab::Overview,
        Some(&buttons),
        None,
    )
    .await?;
    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    run_dossier_action_loop(ctx, guild_id, &user, buttons, active_warns).await;
    Ok(())
}

/// View a member's full staff workstation (overview, warnings, notes, logs, and quick actions).
#[poise::command(slash_command, guild_only)]
pub async fn dossier(
    ctx: BotContext<'_>,
    #[description = "Who to look up (also works by user ID if they left)"] user: User,
) -> Result<(), BotError> {
    open_dossier_workstation(ctx, user).await
}
