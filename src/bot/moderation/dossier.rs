use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, CreateAllowedMentions, CreateButton, CreateComponent, GuildId, Member,
    RoleId, User,
};

use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, section_thumb, send_v2_deferred, text,
    unicode_emoji,
};
use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

use super::auth::{is_staff_moderator, member_can_timeout};
use super::dossier_actions::{DossierActionButtons, run_dossier_action_loop};

/// Build the Components V2 `/dossier` card for `user` (reused for initial render, live modal refreshes,
/// and timeout button cleanup). When `fresh_member` is provided (e.g., returned by Discord after
/// applying a timeout), it is used immediately instead of potentially stale guild cache state.
pub(super) async fn build_dossier_card<'a>(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    user: &User,
    actions: Option<&DossierActionButtons>,
    fresh_member: Option<Member>,
) -> Result<Vec<CreateComponent<'a>>, BotError> {
    let uid = user.id.get();
    let gid = guild_id.get();
    let cfg = &ctx.data().config;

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
            has_member_role: cfg
                .approval_member_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            has_unapproved_role: cfg
                .approval_unapproved_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            has_new_in_town: cfg
                .welcome_new_in_town_role_id
                .is_some_and(|r| m.roles.contains(&RoleId::new(r))),
            role_mentions,
        }
    });

    let pool = &ctx.data().pool;
    let profile = db::levels::get_user(pool, uid, gid).await?;
    let rank = db::levels::get_user_rank(pool, uid, gid).await?;
    let message_count = db::activity::get_message_count(pool, uid).await?;
    let (total_warns, active_warns) = db::warnings::count_user_warnings(pool, gid, uid)
        .await
        .unwrap_or((0, 0));
    let recent_warns = db::warnings::list_user_warnings(pool, gid, uid, 3).await?;
    let note_count = db::notes::count_notes(pool, gid, uid).await?;
    let recent_notes = db::notes::list_notes(pool, gid, uid, 3, 0).await?;
    let (recent_logs, total_logs) = db::moderation::list_actions_filtered(
        pool,
        gid,
        &ModerationLogFilter {
            target_user_id: Some(uid),
            limit: 4,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;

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
        None => (
            user.display_name().to_string(),
            user.face(),
            format!(
                "🚪 **Not in the server** · Account created <t:{}:R>",
                user.id.created_at().unix_timestamp()
            ),
            "None (left server)".to_string(),
        ),
    };

    let (xp, level) = profile.as_ref().map(|p| (p.xp, p.level)).unwrap_or((0, 1));
    let rank_str = rank
        .map(|r| format!("#{r}"))
        .unwrap_or_else(|| "Unranked".into());

    let warn_text = if recent_warns.is_empty() {
        "None".to_string()
    } else {
        recent_warns
            .iter()
            .map(|w| {
                let st = if w.is_active { "ACTIVE" } else { "RESOLVED" };
                format!(
                    "• **#{}** `[{} · {st}]` {}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    truncate_chars(&w.reason, 95)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let legacy_notes = profile
        .as_ref()
        .map(|p| p.notes.trim())
        .filter(|s| !s.is_empty());

    let note_text = if recent_notes.is_empty() {
        match legacy_notes {
            Some(leg) => format!("*(Legacy note)* {}", truncate_chars(leg, 200)),
            None => "None".to_string(),
        }
    } else {
        let mut formatted = recent_notes
            .iter()
            .map(|n| {
                format!(
                    "• **#{}** ({}): {}",
                    n.id,
                    format_discord_timestamp(&n.created_at),
                    truncate_chars(&n.content, 95)
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if legacy_notes.is_some() {
            formatted.push_str("\n*(+ legacy notes visible in `/notes`)*");
        }
        formatted
    };

    let logs_text = if recent_logs.is_empty() {
        "No mod actions recorded.".to_string()
    } else {
        recent_logs
            .iter()
            .map(|r| {
                format!(
                    "• `{}` ({}): {}",
                    r.action,
                    format_discord_timestamp(&r.created_at),
                    truncate_chars(&r.reason, 90)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let accent = if active_warns > 0 {
        Color::ORANGE
    } else {
        Color::from_rgb(59, 130, 246)
    };

    let mut children = vec![
        section_thumb(
            vec![
                format!("## 🗂️ Staff Dossier: {display_name}"),
                format!("User: `{}` (`{uid}`)\n{status_line}", user.name),
                format!(
                    "**Lv. {level}** (`{xp} XP` · {rank_str}) · **{message_count}** msgs · **{active_warns}** active / **{total_warns}** total warnings"
                ),
            ],
            avatar_url,
            Some("Member avatar".into()),
        ),
        divider(),
        text(format!(
            "**Roles (top 10):** {}",
            safe_v2_text(&roles_text, 450)
        )),
        text(format!(
            "**Recent Warnings**\n{}",
            safe_v2_text(&warn_text, 650)
        )),
        text(format!(
            "**Staff Notes ({note_count} total)**\n{}",
            safe_v2_text(&note_text, 650)
        )),
        text(format!(
            "**Recent Mod Logs ({total_logs} total)**\n{}",
            safe_v2_text(&logs_text, 650)
        )),
    ];

    if let Some(btns) = actions {
        let mut row_btns = vec![
            CreateButton::new(btns.note_id.clone())
                .label("Add Note")
                .emoji(unicode_emoji("📝"))
                .style(ButtonStyle::Primary),
        ];
        if in_guild && !user.bot() && user.id != ctx.author().id {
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
        children.push(divider());
        children.push(button_row(row_btns));
        children.push(text(
            "-# Actions update this card live · Use `/warnings`, `/notes`, or `/modlogs` for the full history.",
        ));
    } else {
        children.push(text(
            "-# Buttons timed out · Run `/dossier` again if you need them.",
        ));
    }

    Ok(vec![container(accent, children)])
}

/// View a member's staff summary, with buttons to add a note, warn, or time them out.
#[poise::command(slash_command, guild_only)]
pub async fn dossier(
    ctx: BotContext<'_>,
    #[description = "Who to look up (also works by user ID if they left)"] user: User,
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
    let allow_timeout = ctx
        .author_member()
        .await
        .is_some_and(|m| member_can_timeout(ctx.cache(), guild_id, &m));
    let buttons = DossierActionButtons {
        note_id: format!("dossier_note_{inv_id}"),
        warn_id: format!("dossier_warn_{inv_id}"),
        timeout_id: format!("dossier_timeout_{inv_id}"),
        untimeout_id: format!("dossier_untimeout_{inv_id}"),
        allow_timeout,
    };

    let components = build_dossier_card(ctx, guild_id, &user, Some(&buttons), None).await?;
    send_v2_deferred(ctx, components, CreateAllowedMentions::new()).await?;

    run_dossier_action_loop(ctx, guild_id, &user, buttons).await;
    Ok(())
}
