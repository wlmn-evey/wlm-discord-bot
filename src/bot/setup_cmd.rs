use std::cmp::Reverse;
use std::collections::HashMap;

use poise::serenity_prelude as serenity;
use serenity::{Color, CreateAllowedMentions, CreateButton, GuildMemberFlags, Permissions, RoleId};

use crate::bot::approval::{
    ExistingMemberPolicy, is_staff_member, matches_pronoun_policy, member_top_role_rank,
    resolve_effective_grandfather_cutoff, resolve_pronoun_config,
};
use crate::bot::ui::{
    button_row, container, divider, safe_v2_text, send_v2_deferred, text, unicode_emoji,
};
use crate::bot::{BotContext, BotError};
use crate::db;

/// Member-count threshold at or above which `/setup` strongly recommends Existing-Server Mode
/// (`new_joins_only` / `audit_only` with grandfathering protection).
pub const EXISTING_SERVER_RECOMMEND_THRESHOLD: u64 = 50;

/// Recommend an onboarding mode label based on live server size.
pub fn recommend_onboarding_mode(member_count: u64) -> (&'static str, &'static str) {
    if member_count >= EXISTING_SERVER_RECOMMEND_THRESHOLD {
        (
            "existing_server",
            "Existing-Server Mode recommended (keep `new_joins_only` or `audit_only` with grandfathering so existing members are never disrupted)",
        )
    } else {
        (
            "new_server",
            "Small/new server — either New-Server or Existing-Server Mode works cleanly",
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotHierarchyPreflight {
    pub bot_top_role_name: Option<String>,
    pub bot_top_position: Option<i16>,
    pub total_non_everyone_roles: usize,
    pub roles_above_bot: usize,
    pub manageable_roles: usize,
    pub is_compressed: bool,
}

/// Pure helper computing bot role-hierarchy placement and compression status.
pub fn compute_bot_hierarchy_preflight(
    guild_id: u64,
    bot_roles: &[RoleId],
    all_roles: &[(RoleId, &str, i16)],
) -> BotHierarchyPreflight {
    let positions: HashMap<RoleId, i16> =
        all_roles.iter().map(|(id, _, pos)| (*id, *pos)).collect();
    let bot_top = member_top_role_rank(bot_roles, &positions);
    let bot_top_role = bot_top.and_then(|(_, Reverse(rid))| {
        all_roles
            .iter()
            .find(|(id, _, _)| id.get() == rid)
            .map(|(_, name, pos)| ((*name).to_string(), *pos))
    });
    let non_everyone: Vec<_> = all_roles
        .iter()
        .filter(|(id, _, _)| id.get() != guild_id)
        .collect();
    let total_non_everyone_roles = non_everyone.len();

    let (roles_above_bot, manageable_roles) = match bot_top {
        Some(top) => {
            let mut above = 0usize;
            let mut below = 0usize;
            for (id, _, pos) in &non_everyone {
                if bot_roles.contains(id) {
                    continue;
                }
                let rank = (*pos, Reverse(id.get()));
                if rank >= top {
                    above += 1;
                } else {
                    below += 1;
                }
            }
            (above, below)
        }
        None => (total_non_everyone_roles, 0),
    };

    let bot_top_position = bot_top_role.as_ref().map(|(_, p)| *p);
    let is_compressed = match bot_top_position {
        None => total_non_everyone_roles > 0,
        Some(pos) => {
            (total_non_everyone_roles > 2 && pos <= 1)
                || (manageable_roles == 0 && total_non_everyone_roles > 1)
        }
    };

    BotHierarchyPreflight {
        bot_top_role_name: bot_top_role.map(|(n, _)| n),
        bot_top_position,
        total_non_everyone_roles,
        roles_above_bot,
        manageable_roles,
        is_compressed,
    }
}

/// Run an onboarding preflight check (hierarchy, permissions, coverage & dashboard link).
#[poise::command(
    slash_command,
    guild_only,
    default_member_permissions = "ADMINISTRATOR"
)]
pub async fn setup(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let state = ctx.data();
    let gid = guild_id.get();
    let is_owner = state.config.bot_owner_ids.contains(&ctx.author().id.get());
    let is_admin = is_owner
        || ctx
            .author_member()
            .await
            .and_then(|m| {
                ctx.cache()
                    .guild(guild_id)
                    .map(|g| g.owner_id == m.user.id || g.member_permissions(&m).administrator())
            })
            .unwrap_or(false);

    if !is_admin {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::RED,
                vec![text(
                    "### 🔒 Admin Only\nOnly server administrators can run `/setup`.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    }

    let gcfg = state.guild_config(gid).await;
    let bot_id = ctx.framework().bot_id();
    let bot_name = state.bot_display_name(Some(gid)).await;
    let (pronoun_re, _) = resolve_pronoun_config(&state, guild_id).await;
    let policy = ExistingMemberPolicy::from_config(&gcfg.approval_existing_member_policy);
    let grandfather_cutoff = resolve_effective_grandfather_cutoff(&state.pool, gid, &gcfg).await;

    let qa_enabled = db::qa::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);
    let suggestions_enabled = db::suggestions::get_settings(&state.pool, gid)
        .await
        .map(|s| s.enabled)
        .unwrap_or(false);
    let ask_mod_enabled = crate::bot::is_ask_mod_ready(&state.pool, gid).await;
    let xp_enabled = db::xp_ledger::get_xp_settings(&state.pool, gid)
        .await
        .map(|s| s.message_xp_enabled || s.voice_xp_enabled || s.reaction_xp_enabled)
        .unwrap_or(false);
    let rehearsal_url = gcfg
        .rehearsal_mode
        .then(|| crate::bot::dashboard_guild_url(&state, gid, "rehearsal"))
        .flatten();
    let rehearsal_diag_line = if gcfg.rehearsal_mode {
        let (staged_res, shadow_res) = tokio::join!(
            db::rehearsal::count_pending_staged_actions(&state.pool, gid),
            db::rehearsal::summarize_shadow_events(&state.pool, gid),
        );
        let staged_pending = staged_res.unwrap_or(0);
        let shadow_total = shadow_res.map(|s| s.total_events).unwrap_or(0);
        Some(crate::bot::rehearsal::format_rehearsal_diagnostic_line(
            shadow_total,
            staged_pending,
            rehearsal_url.as_deref(),
        ))
    } else {
        None
    };

    struct PreflightSnapshot {
        guild_name: String,
        total_members: u64,
        cached_members: usize,
        hierarchy: Option<BotHierarchyPreflight>,
        missing_core_perms: Vec<&'static str>,
        missing_thread_perms: Vec<&'static str>,
        missing_mod_perms: Vec<&'static str>,
        bot_cached: bool,
        non_staff_humans: usize,
        holding_member_role: usize,
        matching_pronouns: usize,
        hierarchy_conflicts: Vec<String>,
    }

    let snap = ctx.cache().guild(guild_id).map(|g| {
        let total_members = u64::from(g.member_count.get());
        let cached_members = g.members.len();
        let bot_member = g.members.get(&bot_id);

        let all_roles_meta: Vec<(RoleId, &str, i16)> = g
            .roles
            .iter()
            .map(|r| (r.id, r.name.as_str(), r.position))
            .collect();
        let hierarchy =
            bot_member.map(|bm| compute_bot_hierarchy_preflight(gid, &bm.roles, &all_roles_meta));

        let mut missing_core_perms = Vec::new();
        let mut missing_thread_perms = Vec::new();
        let mut missing_mod_perms = Vec::new();

        if let Some(bm) = bot_member {
            let gp = g.member_permissions(bm);
            for (label, perm) in [
                ("Manage Roles", Permissions::MANAGE_ROLES),
                ("Manage Channels", Permissions::MANAGE_CHANNELS),
                ("Manage Nicknames", Permissions::MANAGE_NICKNAMES),
                ("Manage Messages", Permissions::MANAGE_MESSAGES),
                ("Embed Links", Permissions::EMBED_LINKS),
            ] {
                if !gp.contains(perm) {
                    missing_core_perms.push(label);
                }
            }
            for (label, perm) in [
                (
                    "Create Private Threads",
                    Permissions::CREATE_PRIVATE_THREADS,
                ),
                ("Create Public Threads", Permissions::CREATE_PUBLIC_THREADS),
                ("Manage Threads", Permissions::MANAGE_THREADS),
                (
                    "Send Messages in Threads",
                    Permissions::SEND_MESSAGES_IN_THREADS,
                ),
            ] {
                if !gp.contains(perm) {
                    missing_thread_perms.push(label);
                }
            }
            for (label, perm) in [
                ("Moderate Members", Permissions::MODERATE_MEMBERS),
                ("Kick Members", Permissions::KICK_MEMBERS),
                ("Ban Members", Permissions::BAN_MEMBERS),
                ("View Audit Log", Permissions::VIEW_AUDIT_LOG),
            ] {
                if !gp.contains(perm) {
                    missing_mod_perms.push(label);
                }
            }
        }

        // Check configured system roles against bot's top role.
        let mut hierarchy_conflicts = Vec::new();
        if let Some(bm) = bot_member {
            let role_positions: HashMap<RoleId, i16> =
                g.roles.iter().map(|r| (r.id, r.position)).collect();
            let bot_top = member_top_role_rank(&bm.roles, &role_positions);
            for (slot, opt_rid) in [
                ("Member", gcfg.approval_member_role_id),
                ("Unapproved", gcfg.approval_unapproved_role_id),
                ("Newcomer", gcfg.welcome_new_in_town_role_id),
                ("Splatted", gcfg.tomato_splatted_role_id),
            ] {
                if let Some(rid_raw) = opt_rid
                    && let Some(role) = g.roles.get(&RoleId::new(rid_raw))
                {
                    let role_rank = (role.position, Reverse(role.id.get()));
                    if bot_top.is_none_or(|top| top <= role_rank) {
                        hierarchy_conflicts.push(format!("{slot} (<@&{rid_raw}>)"));
                    }
                }
            }
        }

        let member_role = gcfg.approval_member_role_id.map(RoleId::new);
        let mut non_staff_humans = 0usize;
        let mut holding_member_role = 0usize;
        let mut matching_pronouns = 0usize;

        for m in g.members.iter() {
            if m.user.bot()
                || m.user.id == g.owner_id
                || m.pending()
                || m.flags.contains(GuildMemberFlags::IS_GUEST)
            {
                continue;
            }
            if is_staff_member(
                &state.config,
                &gcfg,
                m.user.id.get(),
                &m.roles,
                g.member_permissions(m),
            ) {
                continue;
            }
            non_staff_humans += 1;
            if member_role.is_some_and(|mr| m.roles.contains(&mr)) {
                holding_member_role += 1;
            }
            let effective = m.nick.as_deref().or(m.user.global_name.as_deref());
            if effective.is_some_and(|n| matches_pronoun_policy(n, &pronoun_re)) {
                matching_pronouns += 1;
            }
        }

        PreflightSnapshot {
            guild_name: g.name.to_string(),
            total_members,
            cached_members,
            hierarchy,
            missing_core_perms,
            missing_thread_perms,
            missing_mod_perms,
            bot_cached: bot_member.is_some(),
            non_staff_humans,
            holding_member_role,
            matching_pronouns,
            hierarchy_conflicts,
        }
    });

    let Some(snap) = snap else {
        send_v2_deferred(
            ctx,
            vec![container(
                Color::ORANGE,
                vec![text(
                    "### ⚠️ Server Cache Warming Up\nPlease try `/setup` again in a few seconds.",
                )],
            )],
            CreateAllowedMentions::new(),
        )
        .await?;
        return Ok(());
    };

    let (_, mode_advice) = recommend_onboarding_mode(snap.total_members);
    let setup_badge = if gcfg.is_setup_completed() {
        "✅ Setup completed"
    } else {
        "⏳ Setup in progress"
    };

    let mut warnings_count = 0usize;

    let hierarchy_section = match &snap.hierarchy {
        Some(h) => {
            let top_label = match (&h.bot_top_role_name, h.bot_top_position) {
                (Some(name), Some(pos)) => format!("**@{name}** (pos `{pos}`)"),
                _ => "*(no assigned role)*".to_string(),
            };
            let mut lines = vec![format!(
                "• **Bot Top Role:** {top_label} · **{}** roles above bot · **{}** roles manageable below",
                h.roles_above_bot, h.manageable_roles
            )];
            if h.is_compressed {
                warnings_count += 1;
                lines.push(
                    "⚠️ **Role hierarchy compressed:** Move the bot's role higher in *Server Settings → Roles* above any member, onboarding, reward, or cosmetic roles it should manage."
                        .to_string(),
                );
            }
            if !snap.hierarchy_conflicts.is_empty() {
                warnings_count += snap.hierarchy_conflicts.len();
                lines.push(format!(
                    "❌ **Configured roles at/above bot:** {}",
                    snap.hierarchy_conflicts.join(", ")
                ));
            }
            lines.join("\n")
        }
        None => {
            warnings_count += 1;
            "⚠️ Bot member record still loading — hierarchy could not be inspected yet.".to_string()
        }
    };

    let mut perm_lines = Vec::new();
    if !snap.bot_cached {
        perm_lines.push("⚠️ Bot permissions still loading.".to_string());
    } else {
        if snap.missing_core_perms.is_empty() {
            perm_lines.push(
                "✅ **Core:** Manage Roles, Channels, Nicknames, Messages & Embed Links"
                    .to_string(),
            );
        } else {
            warnings_count += snap.missing_core_perms.len();
            perm_lines.push(format!(
                "⚠️ **Missing Core:** {}",
                snap.missing_core_perms.join(", ")
            ));
        }
        if snap.missing_thread_perms.is_empty() {
            perm_lines.push(
                "✅ **Threads & Forums:** Create Private/Public Threads, Manage & Send in Threads"
                    .to_string(),
            );
        } else {
            warnings_count += snap.missing_thread_perms.len();
            perm_lines.push(format!(
                "⚠️ **Missing Threads (needed for Ask a Mod / Q&A / Suggestions):** {}",
                snap.missing_thread_perms.join(", ")
            ));
        }
        if !snap.missing_mod_perms.is_empty() {
            perm_lines.push(format!(
                "ℹ️ **Optional Mod Perms Missing:** {}",
                snap.missing_mod_perms.join(", ")
            ));
        }
    }

    let slot_ch = |id: Option<u64>| {
        id.map(|c| format!("<#{c}>"))
            .unwrap_or_else(|| "*not set*".to_string())
    };
    let slot_role = |id: Option<u64>| {
        id.map(|r| format!("<@&{r}>"))
            .unwrap_or_else(|| "*not set*".to_string())
    };

    let cutoff_text = match (policy, grandfather_cutoff) {
        (ExistingMemberPolicy::NewJoinsOnly, Some(dt)) => {
            format!("grandfathered ≤ <t:{}:f>", dt.timestamp())
        }
        (ExistingMemberPolicy::NewJoinsOnly, None) => {
            "grandfathered safely (cutoff defaults to bot join)".to_string()
        }
        (ExistingMemberPolicy::AuditOnly, _) => {
            "dry-run audit only (zero role removals/DMs)".to_string()
        }
        (ExistingMemberPolicy::EnforceAll, _) => {
            "⚠️ enforcing on all non-staff members".to_string()
        }
    };

    let member_cov = if gcfg.approval_member_role_id.is_some() {
        format!(
            "**{} / {}** non-staff members hold {}",
            snap.holding_member_role,
            snap.non_staff_humans,
            slot_role(gcfg.approval_member_role_id)
        )
    } else {
        format!(
            "Member role not set yet (**{}** non-staff members scanned)",
            snap.non_staff_humans
        )
    };
    let pronoun_cov = format!(
        "**{} / {}** match current pronoun format",
        snap.matching_pronouns, snap.non_staff_humans
    );

    let slots_lines = [
        format!(
            "• **Approval:** {} · Waiting Room: {} · Member: {} · Unapproved: {}",
            if gcfg.approval_ready() { "✅ Ready" } else if gcfg.approval_enabled { "⚠️ Incomplete" } else { "⚪ Off" },
            slot_ch(gcfg.approval_waiting_room_channel_id),
            slot_role(gcfg.approval_member_role_id),
            slot_role(gcfg.approval_unapproved_role_id),
        ),
        format!(
            "• **Moderation:** Mod Log: {} · Flag Alerts: {}",
            slot_ch(gcfg.mod_log_channel_id),
            slot_ch(gcfg.flag_alert_channel_id),
        ),
        format!(
            "• **Modules:** Welcome Wagon `{}` · Tomato `{}` · SAM `{}` · XP `{}` · Q&A `{}` · Suggestions `{}` · Ask a Mod `{}`",
            if gcfg.welcome_wagon_ready() { "on" } else { "off" },
            if gcfg.tomato_enabled { "on" } else { "off" },
            if gcfg.sam_enabled { "on" } else { "off" },
            if xp_enabled { "on" } else { "off" },
            if qa_enabled { "on" } else { "off" },
            if suggestions_enabled { "on" } else { "off" },
            if ask_mod_enabled { "on" } else { "off" },
        ),
    ]
    .join("\n");

    let accent = if warnings_count == 0 {
        Color::DARK_GREEN
    } else {
        Color::GOLD
    };

    let rehearsal_banner = rehearsal_diag_line
        .as_deref()
        .map(|line| format!("\n{line}"))
        .unwrap_or_default();

    let mut children = vec![
        text(format!(
            "## 🛠️ {bot_name} Setup Preflight — {}\n{setup_badge} · **{}** members ({} synced) · Mode: `{}`{rehearsal_banner}\n*{}*",
            snap.guild_name,
            snap.total_members,
            snap.cached_members,
            gcfg.onboarding_mode,
            mode_advice
        )),
        divider(),
        text(format!(
            "**Role Hierarchy**\n{}",
            safe_v2_text(&hierarchy_section, 900)
        )),
        text(format!(
            "**Bot Permissions**\n{}",
            safe_v2_text(&perm_lines.join("\n"), 900)
        )),
        divider(),
        text(format!(
            "**Configured Slots & Modules**\n{}",
            safe_v2_text(&slots_lines, 900)
        )),
        text(format!(
            "**Member Approval Coverage**\n• {member_cov}\n• {pronoun_cov}\n• **Policy:** `{}` ({cutoff_text})",
            policy.as_str()
        )),
    ];

    if let Some(config_url) = crate::bot::dashboard_guild_url(&state, gid, "configuration") {
        let mut buttons = vec![
            CreateButton::new_link(config_url)
                .label("Open Setup & Settings")
                .emoji(unicode_emoji("⚙️")),
        ];
        if let Some(ref reh_url) = rehearsal_url {
            buttons.push(
                CreateButton::new_link(reh_url.clone())
                    .label("Open Rehearsal Studio")
                    .emoji(unicode_emoji("🧪")),
            );
        }
        children.push(divider());
        children.push(button_row(buttons));
        children.push(text(
            "-# Use the Staff Dashboard wizard to map existing roles/channels, configure grandfathering, and toggle optional modules.",
        ));
    } else {
        children.push(text(
            "-# Open the Staff Dashboard Setup & Settings page to map existing roles/channels and toggle optional modules.",
        ));
    }

    send_v2_deferred(
        ctx,
        vec![container(accent, children)],
        CreateAllowedMentions::new(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommends_existing_server_mode_for_established_guilds() {
        assert_eq!(recommend_onboarding_mode(2_500).0, "existing_server");
        assert_eq!(recommend_onboarding_mode(50).0, "existing_server");
        assert_eq!(recommend_onboarding_mode(12).0, "new_server");
    }

    #[test]
    fn hierarchy_preflight_detects_compressed_bot_role() {
        let gid = 1_000;
        let roles = vec![
            (RoleId::new(1_000), "@everyone", 0),
            (RoleId::new(10), "BotRole", 1),
            (RoleId::new(20), "Member", 2),
            (RoleId::new(30), "VIP", 5),
            (RoleId::new(40), "Admin", 10),
        ];
        let compressed = compute_bot_hierarchy_preflight(gid, &[RoleId::new(10)], &roles);
        assert!(compressed.is_compressed);
        assert_eq!(compressed.roles_above_bot, 3);
        assert_eq!(compressed.manageable_roles, 0);

        let elevated_roles = vec![
            (RoleId::new(1_000), "@everyone", 0),
            (RoleId::new(20), "Member", 2),
            (RoleId::new(30), "VIP", 5),
            (RoleId::new(10), "BotRole", 8),
            (RoleId::new(40), "Admin", 10),
        ];
        let healthy = compute_bot_hierarchy_preflight(gid, &[RoleId::new(10)], &elevated_roles);
        assert!(!healthy.is_compressed);
        assert_eq!(healthy.roles_above_bot, 1);
        assert_eq!(healthy.manageable_roles, 2);
    }
}
