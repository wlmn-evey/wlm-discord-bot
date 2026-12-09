use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use poise::serenity_prelude as serenity;
use serenity::{
    ButtonStyle, Color, ComponentInteractionCollector, CreateAllowedMentions, CreateButton,
    GuildId, Permissions, Role, RoleId, UserId,
};
use tracing::{error, info};

use crate::bot::ui::{
    button_row, container, divider, edit_v2_deferred, revoked_access_card, safe_v2_text,
    send_v2_deferred, spawn_ephemeral_click_notice, text,
};
use crate::bot::{BotContext, BotError, audit_entry};
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{
    DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES, from_db_id, normalize_reason,
    truncate_discord_audit_reason,
};

use super::auth::invoker_display_name;
use super::mod_log::{ModLogCard, send_mod_log_v2};
use super::role_order::{
    ActorCeiling, RoleMovePlacement, RoleOrderCapacity, RoleOrderInfo, RoleRank,
    allocate_positions_for_order, analyze_role_order_capacity_with_ceiling,
    compute_recommended_manageable_order, compute_role_move_order, role_rank,
};

#[derive(Debug, Clone, Copy, poise::ChoiceParameter)]
pub enum RoleMoveChoice {
    #[name = "Above another role"]
    Above,
    #[name = "Below another role"]
    Below,
    #[name = "Top (just below ceiling)"]
    Top,
    #[name = "Bottom (just above @everyone)"]
    Bottom,
}

struct LiveRoleSnapshot {
    gcfg: Arc<ResolvedGuildConfig>,
    bot_can_manage_roles: bool,
    bot_top_role_id: Option<RoleId>,
    bot_top_rank: Option<RoleRank>,
    actor_is_admin: bool,
    actor_can_manage_roles: bool,
    splatted_role_id: Option<u64>,
    supporter_role_id: Option<u64>,
    order_infos: Vec<RoleOrderInfo>,
    pos_by_id: HashMap<u64, i16>,
    name_by_id: HashMap<u64, String>,
    member_counts: HashMap<u64, usize>,
    bot_capacity: RoleOrderCapacity,
    actor_capacity: RoleOrderCapacity,
}

fn staff_hierarchy_perms() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_NICKNAMES
}

async fn fetch_live_role_snapshot(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    actor_id: UserId,
) -> Result<LiveRoleSnapshot, &'static str> {
    let state = ctx.data();
    let gid = guild_id.get();
    let bot_uid = ctx.framework().bot_id();

    let (live_roles_res, live_bot_res, live_actor_res) = tokio::join!(
        guild_id.roles(ctx.http()),
        guild_id.member(ctx.http(), bot_uid),
        guild_id.member(ctx.http(), actor_id),
    );
    let live_roles = live_roles_res
        .map_err(|_| "Could not load live roles from Discord right now. Try again in a moment.")?;
    let live_bot = live_bot_res.ok();
    let live_actor = live_actor_res.ok();

    let gcfg = state.guild_config(gid).await;
    let splatted_role_id = gcfg.tomato_splatted_role_id;
    let env_supporter_fallback = if state.config.guild_id == Some(gid) {
        state.config.supporter_role_id
    } else {
        None
    };
    let supporter_role_id = db::donations::get_settings(
        &state.pool,
        gid,
        &state.config.givebutter_donation_url,
        env_supporter_fallback,
    )
    .await
    .ok()
    .and_then(|s| s.supporter_role_id)
    .and_then(from_db_id)
    .map(|nz| nz.get())
    .or(env_supporter_fallback);

    let level_rewards = db::levels::list_level_role_rewards(&state.pool, gid)
        .await
        .unwrap_or_default();
    let mut max_reward_by_role: HashMap<u64, i64> = HashMap::new();
    for reward in level_rewards {
        if let Some(rid) = from_db_id(reward.role_id) {
            max_reward_by_role
                .entry(rid.get())
                .and_modify(|lvl| *lvl = (*lvl).max(reward.level))
                .or_insert(reward.level);
        }
    }

    let (guild_owner_id, cached_bot_roles, cached_actor_roles, member_counts) = ctx
        .cache()
        .guild(guild_id)
        .map(|g| {
            let b_roles: Vec<RoleId> = g
                .members
                .get(&bot_uid)
                .map(|m| m.roles.iter().copied().collect())
                .unwrap_or_default();
            let a_roles: Vec<RoleId> = g
                .members
                .get(&actor_id)
                .map(|m| m.roles.iter().copied().collect())
                .unwrap_or_default();
            let mut counts: HashMap<u64, usize> = HashMap::new();
            counts.insert(gid, g.members.len());
            for m in g.members.iter() {
                for rid in &m.roles {
                    *counts.entry(rid.get()).or_insert(0) += 1;
                }
            }
            (g.owner_id, b_roles, a_roles, counts)
        })
        .ok_or("Server metadata is still syncing. Try again in a moment.")?;

    let bot_role_ids: Vec<RoleId> = match live_bot {
        Some(m) => m.roles.iter().copied().collect(),
        None => cached_bot_roles,
    };
    let actor_role_ids: Vec<RoleId> = match live_actor {
        Some(m) => m.roles.iter().copied().collect(),
        None => cached_actor_roles,
    };

    let everyone_role_id = RoleId::new(gid);
    let everyone_perms = live_roles
        .get(&everyone_role_id)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);

    let mut bot_perms = everyone_perms;
    for rid in &bot_role_ids {
        if let Some(r) = live_roles.get(rid) {
            bot_perms |= r.permissions;
        }
    }
    let bot_can_manage_roles = bot_uid == guild_owner_id
        || bot_perms.administrator()
        || bot_perms.contains(Permissions::MANAGE_ROLES);

    let bot_top = bot_role_ids
        .iter()
        .filter_map(|rid| {
            live_roles
                .get(rid)
                .map(|r| (r.position, Reverse(r.id.get()), r.id))
        })
        .max_by_key(|&(pos, rev, _)| (pos, rev));
    let bot_top_role_id = bot_top.map(|(_, _, rid)| rid);
    let bot_top_rank = bot_top.map(|(pos, rev, _)| (pos, rev));
    let bot_role_set: HashSet<RoleId> = bot_role_ids.iter().copied().collect();

    let mut actor_perms = everyone_perms;
    for rid in &actor_role_ids {
        if let Some(r) = live_roles.get(rid) {
            actor_perms |= r.permissions;
        }
    }
    let is_bot_owner = state.config.bot_owner_ids.contains(&actor_id.get());
    let actor_unrestricted = is_bot_owner || actor_id == guild_owner_id;
    let actor_is_admin = actor_unrestricted || actor_perms.administrator();
    let actor_can_manage_roles = actor_is_admin || actor_perms.contains(Permissions::MANAGE_ROLES);
    let actor_ceiling = if actor_unrestricted {
        ActorCeiling::Owner
    } else {
        actor_role_ids
            .iter()
            .filter_map(|rid| {
                live_roles
                    .get(rid)
                    .map(|r| (r.position, Reverse(r.id.get())))
            })
            .max()
            .map_or(ActorCeiling::NoRoles, ActorCeiling::Rank)
    };

    let mut sorted_roles: Vec<&Role> = live_roles.iter().collect();
    sorted_roles.sort_by_key(|r| Reverse(role_rank(r.position, r.id.get())));

    let staff_perms = staff_hierarchy_perms();
    let mut order_infos = Vec::with_capacity(sorted_roles.len());
    let mut pos_by_id = HashMap::with_capacity(sorted_roles.len());
    let mut name_by_id = HashMap::with_capacity(sorted_roles.len());
    for role in sorted_roles {
        let rid = role.id.get();
        let is_everyone = role.id == everyone_role_id;
        let is_bot = bot_top_role_id == Some(role.id) || bot_role_set.contains(&role.id);
        let is_staff = role.permissions.intersects(staff_perms)
            || gcfg.flag_moderator_role_ids.contains(&rid)
            || gcfg.welcome_wagon_role_id == Some(rid);
        let is_onboarding = gcfg.approval_member_role_id == Some(rid)
            || gcfg.approval_unapproved_role_id == Some(rid)
            || gcfg.welcome_new_in_town_role_id == Some(rid);
        let role_kind = if is_everyone {
            "everyone"
        } else if splatted_role_id == Some(rid) {
            "splatted"
        } else if is_bot {
            "bot"
        } else if is_staff {
            "staff"
        } else if is_onboarding {
            "onboarding"
        } else if max_reward_by_role.contains_key(&rid) {
            "reward"
        } else if supporter_role_id == Some(rid) {
            "booster"
        } else if role.managed() {
            if role.colour.0 != 0 { "booster" } else { "bot" }
        } else {
            "cosmetic"
        };

        pos_by_id.insert(rid, role.position);
        name_by_id.insert(rid, role.name.to_string());
        order_infos.push(RoleOrderInfo {
            id: rid,
            name: role.name.to_string(),
            position: role.position,
            color: role.colour.0,
            permissions: role.permissions,
            managed: role.managed(),
            hoist: role.hoist(),
            is_everyone,
            role_kind: role_kind.to_string(),
            max_reward_level: max_reward_by_role.get(&rid).copied(),
        });
    }

    let bot_capacity = analyze_role_order_capacity_with_ceiling(
        gid,
        &order_infos,
        bot_top_rank,
        ActorCeiling::Owner,
    );
    let actor_capacity =
        analyze_role_order_capacity_with_ceiling(gid, &order_infos, bot_top_rank, actor_ceiling);

    Ok(LiveRoleSnapshot {
        gcfg,
        bot_can_manage_roles,
        bot_top_role_id,
        bot_top_rank,
        actor_is_admin,
        actor_can_manage_roles,
        splatted_role_id,
        supporter_role_id,
        order_infos,
        pos_by_id,
        name_by_id,
        member_counts,
        bot_capacity,
        actor_capacity,
    })
}

fn role_tag_label(
    info: &RoleOrderInfo,
    bot_top_role_id: Option<RoleId>,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
    supporter_role_id: Option<u64>,
) -> String {
    let mut tags = Vec::new();
    if bot_top_role_id.is_some_and(|r| r.get() == info.id) {
        tags.push("Bot Ceiling");
    } else if info.role_kind == "bot" {
        tags.push("Bot");
    }
    if gcfg.flag_moderator_role_ids.contains(&info.id) {
        tags.push("Flag Mod");
    } else if gcfg.welcome_wagon_role_id == Some(info.id) {
        tags.push("Welcome Wagon");
    } else if info.role_kind == "staff" {
        tags.push("Staff");
    }
    if splatted_role_id == Some(info.id) {
        tags.push("🍅 Splatted");
    }
    if supporter_role_id == Some(info.id) {
        tags.push("💖 Supporter");
    }
    if gcfg.approval_member_role_id == Some(info.id) {
        tags.push("Member");
    }
    if gcfg.welcome_new_in_town_role_id == Some(info.id) {
        tags.push("New In Town");
    }
    if gcfg.approval_unapproved_role_id == Some(info.id) {
        tags.push("Waiting Room");
    }
    if let Some(lvl) = info.max_reward_level {
        let mut out = tags.join(" · ");
        if !out.is_empty() {
            out.push_str(" · ");
        }
        out.push_str(&format!("Lvl {lvl}"));
        return out;
    }
    tags.join(" · ")
}

fn summarize_position_changes(changes: &[(u64, i16)], name_by_id: &HashMap<u64, String>) -> String {
    let preview = changes
        .iter()
        .take(6)
        .map(|(rid, pos)| {
            let name = name_by_id.get(rid).map(String::as_str).unwrap_or("role");
            format!("@{name} -> #{pos}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    if changes.len() > 6 {
        format!("Reordered {} roles ({preview}, …)", changes.len())
    } else {
        format!("Reordered {} role(s): {preview}", changes.len())
    }
}

/// Inspect the server's live role hierarchy, tied positions, and Bot Hierarchy Ceiling.
#[poise::command(slash_command, guild_only, rename = "hierarchy")]
pub async fn role_hierarchy(ctx: BotContext<'_>) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    // Enforce runtime Manage Roles / Administrator / Owner authorization inside the subcommand
    // itself (not solely via Discord client menu visibility) before burning REST lookups (`HYG-06`).
    let actor_id = ctx.author().id;
    let is_bot_owner = ctx.data().config.is_bot_owner(actor_id.get());
    if !is_bot_owner {
        let cached_allowed = ctx
            .author_member()
            .await
            .and_then(|m| {
                ctx.cache().guild(guild_id).map(|g| {
                    let perms = g.member_permissions(&m);
                    g.owner_id == m.user.id
                        || perms.administrator()
                        || perms.contains(Permissions::MANAGE_ROLES)
                })
            })
            .unwrap_or(false);
        if !cached_allowed {
            ctx.say("You'll need Discord's **Manage Roles** permission (or Administrator) to inspect the server role hierarchy.")
                .await?;
            return Ok(());
        }
    }

    let snap = match fetch_live_role_snapshot(ctx, guild_id, actor_id).await {
        Ok(s) => s,
        Err(msg) => {
            ctx.say(msg).await?;
            return Ok(());
        }
    };
    if !snap.actor_can_manage_roles {
        ctx.say("You'll need Discord's **Manage Roles** permission (or Administrator) to inspect the server role hierarchy.")
            .await?;
        return Ok(());
    }

    let bot_top_name = snap
        .bot_top_role_id
        .and_then(|rid| snap.name_by_id.get(&rid.get()))
        .cloned()
        .unwrap_or_else(|| "Unknown".to_string());
    let bot_pos_label = snap
        .bot_top_rank
        .map(|(pos, _)| format!("#{pos}"))
        .unwrap_or_else(|| "n/a".to_string());

    let mut lines = Vec::new();
    let max_display = 30usize;
    for (idx, info) in snap.order_infos.iter().take(max_display).enumerate() {
        let is_bot_top = snap.bot_top_role_id.is_some_and(|r| r.get() == info.id);
        let tied_badge = if !info.is_everyone && snap.bot_capacity.tied_role_ids.contains(&info.id)
        {
            " ⚠️`TIED`"
        } else {
            ""
        };
        let mention = if info.is_everyone {
            "`@everyone`".to_string()
        } else {
            format!("<@&{}>", info.id)
        };
        let tags = role_tag_label(
            info,
            snap.bot_top_role_id,
            &snap.gcfg,
            snap.splatted_role_id,
            snap.supporter_role_id,
        );
        let tag_str = if tags.is_empty() {
            String::new()
        } else {
            format!(" · *{tags}*")
        };
        let count = snap.member_counts.get(&info.id).copied().unwrap_or(0);
        lines.push(format!(
            "`#{:<2}` `pos {:>2}`{tied_badge} {mention}{tag_str} ({count})",
            idx + 1,
            info.position
        ));
        if is_bot_top {
            lines.push(
                "━━ **▲ Bot Hierarchy Ceiling** *(roles below can be managed ▼)* ━━".to_string(),
            );
        }
    }
    if snap.order_infos.len() > max_display {
        lines.push(format!(
            "… and **{}** more roles (view all in Staff Dashboard → Roles & Permissions).",
            snap.order_infos.len() - max_display
        ));
    }

    let mut warnings = Vec::new();
    if !snap.bot_can_manage_roles {
        warnings.push("• ❌ Bot is missing Discord's **Manage Roles** permission.");
    }
    if snap.bot_capacity.bot_ceiling_compressed {
        warnings.push(
            "• ⚠️ **Bot role position is compressed:** Discord creates new roles at `pos #1` and forbids bots from moving roles to `>=` the bot's own position. Drag the bot's top role above managed roles **once** in Discord **Server Settings → Roles** and click **Save Changes** to unlock full reordering.",
        );
    } else if snap.bot_capacity.manageable_has_ties {
        warnings.push(
            "• ⚠️ **Tied positions detected below the bot:** Roles sharing a position number fall back to creation order (older role wins color & rank). Run `/role organize` to give every role a clean unique position.",
        );
    }

    // Check non-staff roles outranking staff via exact rank.
    let lowest_staff = snap
        .order_infos
        .iter()
        .filter(|r| r.role_kind == "staff")
        .min_by_key(|r| r.rank());
    let outranking_staff: Vec<String> = lowest_staff
        .map(|ls| {
            snap.order_infos
                .iter()
                .filter(|r| {
                    !r.is_everyone
                        && !r.managed
                        && matches!(
                            r.role_kind.as_str(),
                            "cosmetic" | "splatted" | "reward" | "booster" | "onboarding"
                        )
                        && r.rank() > ls.rank()
                })
                .take(4)
                .map(|r| format!("<@&{}>", r.id))
                .collect()
        })
        .unwrap_or_default();
    let outranking_line = if !outranking_staff.is_empty() {
        Some(format!(
            "• ⚠️ **Non-staff roles outrank staff:** {} currently sit above staff roles (shadowing staff display colors & moderation hierarchy).",
            outranking_staff.join(", ")
        ))
    } else {
        None
    };

    let mut status_lines: Vec<String> = warnings.into_iter().map(String::from).collect();
    if let Some(line) = outranking_line {
        status_lines.push(line);
    }
    let accent = if snap.bot_capacity.bot_ceiling_compressed || !snap.bot_can_manage_roles {
        Color::RED
    } else if !status_lines.is_empty() {
        Color::ORANGE
    } else {
        Color::DARK_GREEN
    };
    let status_text = if status_lines.is_empty() {
        "✅ Role hierarchy looks clean — no tied positions or staff ordering conflicts detected."
            .to_string()
    } else {
        status_lines.join("\n")
    };

    let card = vec![container(
        accent,
        vec![
            text(format!(
                "## 🏷️ Role Hierarchy ({} roles)\n**Bot Ceiling:** `@{bot_top_name}` (`pos {bot_pos_label}`) · **Manageable Roles:** {} · **Available Slots:** {}",
                snap.order_infos.len(),
                snap.bot_capacity.manageable_role_ids.len(),
                snap.bot_capacity.available_slot_count
            )),
            divider(),
            text(safe_v2_text(&lines.join("\n"), 2_600)),
            divider(),
            text(safe_v2_text(&status_text, 900)),
            text(
                "-# Use `/role move` to reposition a role, or `/role organize` to preview & apply the recommended server order.",
            ),
        ],
    )];
    send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Move a role above/below another role, or to the top/bottom of manageable roles (Admin).
#[poise::command(slash_command, guild_only, rename = "move")]
pub async fn role_move(
    ctx: BotContext<'_>,
    #[description = "Role to reposition"] role: Role,
    #[description = "Where to move this role"] placement: RoleMoveChoice,
    #[description = "Reference role (required for Above / Below)"] relative_to: Option<Role>,
    #[description = "Optional reason for the audit log"]
    #[max_length = 300]
    reason: Option<String>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let snap = match fetch_live_role_snapshot(ctx, guild_id, ctx.author().id).await {
        Ok(s) => s,
        Err(msg) => {
            ctx.say(msg).await?;
            return Ok(());
        }
    };
    if !snap.actor_is_admin {
        ctx.say("Only Server Administrators can reorder server roles.")
            .await?;
        return Ok(());
    }
    if !snap.bot_can_manage_roles {
        ctx.say("I need the **Manage Roles** permission in Discord to reorder roles.")
            .await?;
        return Ok(());
    }

    let resolved_placement = match placement {
        RoleMoveChoice::Top => RoleMovePlacement::Top,
        RoleMoveChoice::Bottom => RoleMovePlacement::Bottom,
        RoleMoveChoice::Above => {
            let Some(anchor) = relative_to else {
                ctx.say("Please pick a `relative_to` role when using **Above another role**.")
                    .await?;
                return Ok(());
            };
            RoleMovePlacement::Above(anchor.id.get())
        }
        RoleMoveChoice::Below => {
            let Some(anchor) = relative_to else {
                ctx.say("Please pick a `relative_to` role when using **Below another role**.")
                    .await?;
                return Ok(());
            };
            RoleMovePlacement::Below(anchor.id.get())
        }
    };

    let Some(ceiling_pos) = snap.actor_capacity.ceiling_pos else {
        ctx.say("Could not determine the bot's role hierarchy ceiling right now.")
            .await?;
        return Ok(());
    };

    let new_order = match compute_role_move_order(
        &snap.actor_capacity.manageable_role_ids,
        role.id.get(),
        resolved_placement,
    ) {
        Ok(order) => order,
        Err(msg) => {
            ctx.say(format!("⚠️ {msg}")).await?;
            return Ok(());
        }
    };

    let alloc = match allocate_positions_for_order(&new_order, &snap.pos_by_id, ceiling_pos, false)
    {
        Ok(a) => a,
        Err(msg) => {
            ctx.say(format!("⚠️ {msg}")).await?;
            return Ok(());
        }
    };

    if alloc.changes.is_empty() {
        ctx.say(format!(
            "ℹ️ <@&{}> is already in that exact spot — no role order changes needed.",
            role.id.get()
        ))
        .await?;
        return Ok(());
    }

    let safe_reason = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_reason(s, 300))
        .unwrap_or_else(|| format!("Role order updated via /role move by {}", ctx.author().name));

    let audit_reason =
        truncate_discord_audit_reason(&safe_reason, DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES);
    let discord_pairs: Vec<(RoleId, i16)> = alloc
        .changes
        .iter()
        .map(|&(rid, pos)| (RoleId::new(rid), pos))
        .collect();
    if let Err(err) = guild_id
        .edit_role_positions(ctx.http(), discord_pairs, Some(&audit_reason))
        .await
    {
        error!(guild_id = guild_id.get(), role_id = role.id.get(), error = %err, "Discord rejected /role move edit_role_positions");
        ctx.say("Discord rejected that role move. Make sure my highest role sits above every moved role and has **Manage Roles**.").await?;
        return Ok(());
    }

    let detail = summarize_position_changes(&alloc.changes, &snap.name_by_id);
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "role_priority_updated",
        None,
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("{detail} (/role move)"),
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Roles,
            "roles.positions_reordered",
            format!("{detail} (/role move)"),
        )
        .target(
            AuditTargetType::Role,
            role.id.get().to_string(),
            role.name.as_str(),
        )
        .details(serde_json::json!({
            "role_id": role.id.get().to_string(),
            "updated_count": alloc.changes.len(),
            "mode": "move",
        })),
    )
    .await;

    let old_pos = snap.pos_by_id.get(&role.id.get()).copied().unwrap_or(0);
    let new_pos = alloc
        .all
        .iter()
        .find(|&&(id, _)| id == role.id.get())
        .map(|&(_, pos)| pos)
        .unwrap_or(old_pos);
    let actor_name = invoker_display_name(ctx).await;

    let log_card = ModLogCard::new("🏷️ Role Order Updated", Color::from_rgb(99, 102, 241))
        .field(
            "Moved Role",
            format!("<@&{}> (`pos #{old_pos}` → `#{new_pos}`)", role.id.get()),
        )
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Roles Updated", alloc.changes.len().to_string())
        .block("Summary", &detail);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    info!(
        guild_id = guild_id.get(),
        role_id = role.id.get(),
        old_pos,
        new_pos,
        updated = alloc.changes.len(),
        by = ctx.author().id.get(),
        "Updated role order via /role move"
    );

    let tie_note = if alloc.normalized_ties {
        "\n✨ Tied role positions below the ceiling were also automatically normalized into clean unique slots."
    } else {
        ""
    };
    let reply = vec![container(
        Color::DARK_GREEN,
        vec![
            text(format!("## ✅ Moved <@&{}>", role.id.get())),
            divider(),
            text(safe_v2_text(
                &format!(
                    "**Position:** `#{old_pos}` → **`#{new_pos}`**\n**Total roles updated:** {}{tie_note}",
                    alloc.changes.len()
                ),
                1_200,
            )),
        ],
    )];
    send_v2_deferred(ctx, reply, CreateAllowedMentions::new()).await?;
    Ok(())
}

/// Preview or apply the recommended role order (Staff → Splatted → Rewards → Cosmetics → Onboarding).
#[poise::command(slash_command, guild_only, rename = "organize")]
pub async fn role_organize(
    ctx: BotContext<'_>,
    #[description = "Apply immediately without interactive confirmation (default: false)"]
    apply: Option<bool>,
) -> Result<(), BotError> {
    let Some(guild_id) = ctx.guild_id() else {
        return Ok(());
    };
    ctx.defer_ephemeral().await?;

    let snap = match fetch_live_role_snapshot(ctx, guild_id, ctx.author().id).await {
        Ok(s) => s,
        Err(msg) => {
            ctx.say(msg).await?;
            return Ok(());
        }
    };
    if !snap.actor_is_admin {
        ctx.say("Only Server Administrators can organize server role order.")
            .await?;
        return Ok(());
    }
    if !snap.bot_can_manage_roles {
        ctx.say("I need the **Manage Roles** permission in Discord to organize role order.")
            .await?;
        return Ok(());
    }

    let manageable_infos: Vec<RoleOrderInfo> = snap
        .order_infos
        .iter()
        .filter(|r| snap.actor_capacity.manageable_role_ids.contains(&r.id))
        .cloned()
        .collect();
    if manageable_infos.is_empty() {
        ctx.say("There are no roles strictly below the bot's (and your) highest role to organize.")
            .await?;
        return Ok(());
    }

    let recommended_ids = compute_recommended_manageable_order(
        &manageable_infos,
        &snap.gcfg,
        snap.splatted_role_id,
        snap.supporter_role_id,
    );

    let bot_top_name = snap
        .bot_top_role_id
        .and_then(|rid| snap.name_by_id.get(&rid.get()))
        .cloned()
        .unwrap_or_else(|| "the bot's top role".to_string());

    // If the ceiling is compressed (e.g. bot is tied at pos #1), still show the recommended order
    // alongside the exact 1-step Discord fix!
    if snap.actor_capacity.bot_ceiling_compressed {
        let target_lines: Vec<String> = recommended_ids
            .iter()
            .take(20)
            .enumerate()
            .map(|(i, rid)| format!("`{}.` <@&{rid}>", i + 1))
            .collect();
        let ceiling_pos = snap.actor_capacity.ceiling_pos.unwrap_or(1);
        let card = vec![container(
            Color::ORANGE,
            vec![
                text("## ⚠️ Drag the Bot Role Up Once in Discord First"),
                divider(),
                text(safe_v2_text(
                    &format!(
                        "`@{bot_top_name}` is currently at **`pos #{ceiling_pos}`**, leaving **{}** slot(s) for **{}** managed roles below it.\n\n\
                         **How to unlock in 10 seconds:**\n\
                         1. Open **Server Settings → Roles** in Discord.\n\
                         2. Drag **`@{bot_top_name}`** to the top above all managed roles and click **Save Changes**.\n\
                         3. Re-run `/role organize` (or click **Apply Recommended Order** in the Staff Dashboard).",
                        snap.actor_capacity.available_slot_count,
                        manageable_infos.len()
                    ),
                    1_200,
                )),
                divider(),
                text(safe_v2_text(
                    &format!(
                        "**Recommended Order (Highest → Lowest):**\n{}",
                        target_lines.join("\n")
                    ),
                    1_600,
                )),
            ],
        )];
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    let Some(ceiling_pos) = snap.actor_capacity.ceiling_pos else {
        ctx.say("Could not determine the bot's hierarchy ceiling right now.")
            .await?;
        return Ok(());
    };
    let force_normalize = snap.actor_capacity.manageable_has_ties;
    let alloc = match allocate_positions_for_order(
        &recommended_ids,
        &snap.pos_by_id,
        ceiling_pos,
        force_normalize,
    ) {
        Ok(a) => a,
        Err(msg) => {
            ctx.say(format!("⚠️ {msg}")).await?;
            return Ok(());
        }
    };

    if recommended_ids == snap.actor_capacity.manageable_role_ids && alloc.changes.is_empty() {
        let card = vec![container(
            Color::DARK_GREEN,
            vec![
                text("## ✅ Role Hierarchy Already Organized"),
                divider(),
                text(
                    "All manageable roles below the ceiling are already in the recommended order with clean, unique Discord positions.",
                ),
            ],
        )];
        send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        return Ok(());
    }

    if apply.unwrap_or(false) {
        return apply_organized_positions(ctx, guild_id, &snap, &alloc.all, &alloc.changes, false)
            .await;
    }

    // Build interactive preview card with Apply & Cancel buttons
    let preview_lines: Vec<String> = alloc
        .all
        .iter()
        .take(22)
        .enumerate()
        .map(|(i, &(rid, new_pos))| {
            let old_pos = snap.pos_by_id.get(&rid).copied().unwrap_or(0);
            let marker = if old_pos != new_pos {
                format!("`#{old_pos}` → **`#{new_pos}`**")
            } else {
                format!("`#{new_pos}` (unchanged)")
            };
            format!("`{:>2}.` <@&{rid}> · {marker}", i + 1)
        })
        .collect();
    let extra_note = if alloc.all.len() > 22 {
        format!("\n… and {} more managed roles.", alloc.all.len() - 22)
    } else {
        String::new()
    };

    let apply_id = format!("role_org_apply_{}", ctx.id());
    let cancel_id = format!("role_org_cancel_{}", ctx.id());
    let preview_body = format!(
        "**{}** role position(s) will be updated *(Staff → Bots → 🍅 Splatted → Level Rewards → Supporters/Boosters → Cosmetics → Member → New In Town → Unapproved)*:\n\n{}{extra_note}",
        alloc.changes.len(),
        preview_lines.join("\n")
    );

    let preview_card = vec![container(
        Color::from_rgb(99, 102, 241),
        vec![
            text("## ✨ Preview: Recommended Role Order"),
            divider(),
            text(safe_v2_text(&preview_body, 2_800)),
            divider(),
            button_row(vec![
                CreateButton::new(apply_id.clone())
                    .label("Apply Recommended Order")
                    .style(ButtonStyle::Success),
                CreateButton::new(cancel_id.clone())
                    .label("Cancel")
                    .style(ButtonStyle::Secondary),
            ]),
            text("-# Read-only preview — nothing has changed in Discord yet · Expires in 2m."),
        ],
    )];
    send_v2_deferred(ctx, preview_card, CreateAllowedMentions::new()).await?;

    let caller_id = ctx.author().id;
    let state = ctx.data();
    let a_f = apply_id.clone();
    let c_f = cancel_id.clone();
    let mut stream = ComponentInteractionCollector::new(ctx.serenity_context())
        .filter(move |i| i.data.custom_id.as_str() == a_f || i.data.custom_id.as_str() == c_f)
        .timeout(Duration::from_secs(125))
        .stream();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let click = loop {
        let next = tokio::select! {
            _ = state.shutdown.cancelled() => None,
            res = tokio::time::timeout_at(deadline, stream.next()) => res.ok().flatten(),
        };
        let Some(comp) = next else {
            break None;
        };
        if comp.user.id != caller_id {
            spawn_ephemeral_click_notice(
                ctx.serenity_context().http.clone(),
                comp,
                "Only the administrator who ran `/role organize` can apply this preview.",
            );
            continue;
        }
        break Some(comp);
    };

    let Some(comp) = click else {
        let expired = vec![container(
            Color::from_rgb(100, 116, 139),
            vec![
                text("## ⏳ Preview Expired"),
                text("No role positions were changed. Run `/role organize` again anytime."),
            ],
        )];
        edit_v2_deferred(ctx, expired, CreateAllowedMentions::new()).await;
        return Ok(());
    };

    if comp
        .create_response(ctx.http(), serenity::CreateInteractionResponse::Acknowledge)
        .await
        .is_err()
    {
        return Ok(());
    }

    if comp.data.custom_id.as_str() == cancel_id {
        let cancelled = vec![container(
            Color::from_rgb(100, 116, 139),
            vec![
                text("## 🚫 Cancelled"),
                text("No role positions were changed in Discord."),
            ],
        )];
        edit_v2_deferred(ctx, cancelled, CreateAllowedMentions::new()).await;
        return Ok(());
    }

    // Re-fetch live roles & admin status right before mutating Discord so stale previews are safe.
    let fresh_snap = match fetch_live_role_snapshot(ctx, guild_id, caller_id).await {
        Ok(s) => s,
        Err(msg) => {
            edit_v2_deferred(
                ctx,
                vec![container(Color::RED, vec![text(format!("⚠️ {msg}"))])],
                CreateAllowedMentions::new(),
            )
            .await;
            return Ok(());
        }
    };
    if !fresh_snap.actor_is_admin || !fresh_snap.bot_can_manage_roles {
        edit_v2_deferred(
            ctx,
            revoked_access_card(
                "Your admin permissions or the bot's Manage Roles permission changed.",
            ),
            CreateAllowedMentions::new(),
        )
        .await;
        return Ok(());
    }

    let fresh_manageable: Vec<RoleOrderInfo> = fresh_snap
        .order_infos
        .iter()
        .filter(|r| {
            fresh_snap
                .actor_capacity
                .manageable_role_ids
                .contains(&r.id)
        })
        .cloned()
        .collect();
    let fresh_rec = compute_recommended_manageable_order(
        &fresh_manageable,
        &fresh_snap.gcfg,
        fresh_snap.splatted_role_id,
        fresh_snap.supporter_role_id,
    );
    let Some(fresh_ceil) = fresh_snap.actor_capacity.ceiling_pos else {
        edit_v2_deferred(
            ctx,
            vec![container(
                Color::RED,
                vec![text("⚠️ Could not verify the bot's ceiling role.")],
            )],
            CreateAllowedMentions::new(),
        )
        .await;
        return Ok(());
    };
    let fresh_alloc = match allocate_positions_for_order(
        &fresh_rec,
        &fresh_snap.pos_by_id,
        fresh_ceil,
        fresh_snap.actor_capacity.manageable_has_ties,
    ) {
        Ok(a) => a,
        Err(msg) => {
            edit_v2_deferred(
                ctx,
                vec![container(Color::ORANGE, vec![text(format!("⚠️ {msg}"))])],
                CreateAllowedMentions::new(),
            )
            .await;
            return Ok(());
        }
    };

    apply_organized_positions(
        ctx,
        guild_id,
        &fresh_snap,
        &fresh_alloc.all,
        &fresh_alloc.changes,
        true,
    )
    .await
}

async fn apply_organized_positions(
    ctx: BotContext<'_>,
    guild_id: GuildId,
    snap: &LiveRoleSnapshot,
    all_positions: &[(u64, i16)],
    changes: &[(u64, i16)],
    use_edit: bool,
) -> Result<(), BotError> {
    if changes.is_empty() {
        let card = vec![container(
            Color::DARK_GREEN,
            vec![
                text("## ✅ Role Hierarchy Already Organized"),
                text("No changes were needed."),
            ],
        )];
        if use_edit {
            edit_v2_deferred(ctx, card, CreateAllowedMentions::new()).await;
        } else {
            send_v2_deferred(ctx, card, CreateAllowedMentions::new()).await?;
        }
        return Ok(());
    }

    let audit_reason = truncate_discord_audit_reason(
        &format!(
            "Role hierarchy organized via /role organize by {}",
            ctx.author().name
        ),
        DISCORD_AUDIT_REASON_MAX_ENCODED_BYTES,
    );
    let discord_pairs: Vec<(RoleId, i16)> = changes
        .iter()
        .map(|&(rid, pos)| (RoleId::new(rid), pos))
        .collect();
    if let Err(err) = guild_id
        .edit_role_positions(ctx.http(), discord_pairs, Some(&audit_reason))
        .await
    {
        error!(guild_id = guild_id.get(), error = %err, "Discord rejected /role organize edit_role_positions");
        let err_card = vec![container(
            Color::RED,
            vec![
                text("## ❌ Could Not Update Role Order"),
                text(
                    "Discord rejected the role position update. Check that the bot has **Manage Roles** and its highest role sits above every moved role.",
                ),
            ],
        )];
        if use_edit {
            edit_v2_deferred(ctx, err_card, CreateAllowedMentions::new()).await;
        } else {
            send_v2_deferred(ctx, err_card, CreateAllowedMentions::new()).await?;
        }
        return Ok(());
    }

    let detail = summarize_position_changes(changes, &snap.name_by_id);
    let _ = db::moderation::record_action(
        &ctx.data().pool,
        guild_id.get(),
        "role_priority_updated",
        None,
        Some(ctx.channel_id().get()),
        ctx.author().id.get(),
        &format!("{detail} (/role organize)"),
    )
    .await;
    let _ = db::admin_audit::record(
        &ctx.data().pool,
        audit_entry(
            ctx,
            guild_id.get(),
            AuditCategory::Roles,
            "roles.positions_reordered",
            format!("{detail} (/role organize)"),
        )
        .target(
            AuditTargetType::Guild,
            guild_id.get().to_string(),
            "Role Hierarchy",
        )
        .details(serde_json::json!({
            "updated_count": changes.len(),
            "mode": "organize",
        })),
    )
    .await;

    let actor_name = invoker_display_name(ctx).await;
    let log_card = ModLogCard::new("✨ Role Hierarchy Organized", Color::DARK_GREEN)
        .field(
            "Admin",
            format!("{actor_name} (<@{}>)", ctx.author().id.get()),
        )
        .field("Roles Updated", changes.len().to_string())
        .block("Summary", &detail);
    send_mod_log_v2(ctx.http(), &ctx.data(), guild_id, log_card).await;

    info!(
        guild_id = guild_id.get(),
        updated = changes.len(),
        by = ctx.author().id.get(),
        "Organized role hierarchy via /role organize"
    );

    let result_lines: Vec<String> = all_positions
        .iter()
        .take(20)
        .enumerate()
        .map(|(i, &(rid, pos))| format!("`{:>2}.` <@&{rid}> (`pos #{pos}`)", i + 1))
        .collect();
    let done_card = vec![container(
        Color::DARK_GREEN,
        vec![
            text(format!(
                "## ✅ Applied Recommended Role Order ({} updated)",
                changes.len()
            )),
            divider(),
            text(safe_v2_text(&result_lines.join("\n"), 2_600)),
        ],
    )];
    if use_edit {
        edit_v2_deferred(ctx, done_card, CreateAllowedMentions::new()).await;
    } else {
        send_v2_deferred(ctx, done_card, CreateAllowedMentions::new()).await?;
    }
    Ok(())
}
