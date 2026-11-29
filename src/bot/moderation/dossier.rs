use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateEmbed, CreateEmbedFooter, RoleId, User};

use crate::bot::{BotContext, BotError};
use crate::db;
use crate::db::moderation::ModerationLogFilter;
use crate::serde_snowflake::{format_discord_timestamp, truncate_chars};

use super::auth::is_staff_moderator;

/// View a unified staff dossier for any user (roles, timeout, XP, warnings, notes & recent logs).
#[poise::command(slash_command, guild_only)]
pub async fn dossier(
    ctx: BotContext<'_>,
    #[description = "User to inspect (works for departed members via ID too)"] user: User,
) -> Result<(), BotError> {
    if !is_staff_moderator(ctx).await {
        ctx.send(
            poise::CreateReply::default()
                .content("You need a Moderator role or Administrator permissions to view staff dossiers.")
                .ephemeral(true),
        )
        .await?;
        return Ok(());
    }
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };

    ctx.defer_ephemeral().await?;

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

    let cached_member = ctx
        .cache()
        .guild(guild_id)
        .and_then(|g| g.members.get(&user.id).cloned());
    let resolved_member = match cached_member {
        Some(m) => Some(m),
        None => guild_id.member(ctx.http(), user.id).await.ok(),
    };

    let cached = resolved_member.map(|m| {
        let now_unix = chrono::Utc::now().timestamp();
        let timeout_unix = m
            .communication_disabled_until
            .map(|ts| ts.unix_timestamp())
            .filter(|&ts| ts > now_unix);
        let role_positions: std::collections::HashMap<RoleId, u16> = ctx
            .cache()
            .guild(guild_id)
            .map(|g| g.roles.iter().map(|(&id, r)| (id, r.position)).collect())
            .unwrap_or_default();
        let mut roles_sorted: Vec<(u16, u64)> = m
            .roles
            .iter()
            .map(|rid| (role_positions.get(rid).copied().unwrap_or(0), rid.get()))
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
    let recent_warns = db::warnings::list_user_warnings(pool, gid, uid, 2).await?;
    let note_count = db::notes::count_notes(pool, gid, uid).await?;
    let recent_notes = db::notes::list_notes(pool, gid, uid, 2, 0).await?;
    let (recent_logs, total_logs) = db::moderation::list_actions_filtered(
        pool,
        gid,
        &ModerationLogFilter {
            target_user_id: Some(uid),
            limit: 3,
            offset: 0,
            ..Default::default()
        },
    )
    .await?;

    let (display_name, avatar_url, status_line, roles_text) = match &cached {
        Some(info) => {
            let mut tags = Vec::new();
            if user.bot {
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
            if let Some(ts) = info.timeout_unix {
                tags.push("🔇 Timed Out");
                let joined = info
                    .joined_unix
                    .map(|j| format!("<t:{j}:R>"))
                    .unwrap_or_else(|| "Unknown".into());
                let status = format!(
                    "{} · Timeout ends <t:{ts}:R>\nJoined: {joined} · Created: <t:{}:R>",
                    tags.join(" · "),
                    user.created_at().unix_timestamp()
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
            } else {
                let joined = info
                    .joined_unix
                    .map(|j| format!("<t:{j}:R>"))
                    .unwrap_or_else(|| "Unknown".into());
                let status = format!(
                    "{}\nJoined: {joined} · Created: <t:{}:R>",
                    tags.join(" · "),
                    user.created_at().unix_timestamp()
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
        }
        None => (
            user.display_name().to_string(),
            user.face(),
            format!(
                "🚪 **Not currently in server** · Account created: <t:{}:R>",
                user.created_at().unix_timestamp()
            ),
            "N/A (departed)".to_string(),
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
                    "**#{}** [{} · {st}] {}",
                    w.id,
                    w.warning_type.to_uppercase(),
                    truncate_chars(&w.reason, 90)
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
                    "**#{}** ({}): {}",
                    n.id,
                    format_discord_timestamp(&n.created_at),
                    truncate_chars(&n.content, 90)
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
        "No recorded moderation actions.".to_string()
    } else {
        recent_logs
            .iter()
            .map(|r| {
                format!(
                    "`{}` ({}) — {}",
                    r.action,
                    format_discord_timestamp(&r.created_at),
                    truncate_chars(&r.reason, 85)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let embed = CreateEmbed::new()
        .title(format!("🗂️ Staff Dossier: {display_name}"))
        .description(format!("User: `{}` (`{uid}`)\n{status_line}", user.name))
        .thumbnail(avatar_url)
        .color(if active_warns > 0 {
            Color::ORANGE
        } else {
            Color::DARK_BLUE
        })
        .field(
            "Level / XP",
            format!("Lv. **{level}** ({xp} XP · {rank_str})"),
            true,
        )
        .field("Messages", message_count.to_string(), true)
        .field(
            "Warnings",
            format!("**{active_warns}** active · {total_warns} total"),
            true,
        )
        .field("Roles (top 10)", roles_text, false)
        .field("Recent Warnings", warn_text, false)
        .field(
            format!("Staff Notes ({note_count} total)"),
            note_text,
            false,
        )
        .field(
            format!("Recent Mod Logs ({total_logs} total)"),
            logs_text,
            false,
        )
        .footer(CreateEmbedFooter::new(
            "Use /warnings, /notes, or /modlogs for full paginated history",
        ));

    ctx.send(
        poise::CreateReply::default()
            .embed(embed)
            .ephemeral(true)
            .allowed_mentions(CreateAllowedMentions::new()),
    )
    .await?;
    Ok(())
}
