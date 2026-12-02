use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::channel::{ChannelType, PermissionOverwrite, PermissionOverwriteType};
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError, StaffAuth, StaffSession};
use crate::api::routes::roles_audit::{
    AuditContext, PermissionConflictDto, RoleComboDto, audit_roles_and_permissions,
    summarize_member_role_combos,
};
use crate::bot::moderation::role_order::{
    RoleOrderInfo, analyze_role_order_capacity, compute_recommended_manageable_order,
};
use crate::bot::tomato_game::{GuildRoleRankInfo, compute_target_splatted_role_position};
use crate::db;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

/// Guild-level permissions that are invalid in per-channel permission overwrites.
fn guild_only_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::VIEW_AUDIT_LOG
        | Permissions::VIEW_GUILD_INSIGHTS
        | Permissions::CHANGE_NICKNAME
        | Permissions::MANAGE_NICKNAMES
        | Permissions::MANAGE_GUILD_EXPRESSIONS
        | Permissions::CREATE_GUILD_EXPRESSIONS
}

fn staff_hierarchy_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_NICKNAMES
}

fn summarize_permission_tags(perms: Permissions) -> Vec<String> {
    if perms.administrator() {
        return vec!["Administrator".to_string()];
    }
    let checks: &[(Permissions, &str)] = &[
        (Permissions::MANAGE_GUILD, "Manage Server"),
        (Permissions::MANAGE_ROLES, "Manage Roles"),
        (Permissions::MANAGE_CHANNELS, "Manage Channels"),
        (Permissions::BAN_MEMBERS, "Ban"),
        (Permissions::KICK_MEMBERS, "Kick"),
        (Permissions::MODERATE_MEMBERS, "Timeout"),
        (Permissions::MANAGE_MESSAGES, "Manage Messages"),
        (Permissions::MANAGE_NICKNAMES, "Manage Nicknames"),
        (Permissions::MANAGE_THREADS, "Manage Threads"),
        (Permissions::MENTION_EVERYONE, "Mention @everyone"),
        (Permissions::VIEW_AUDIT_LOG, "Audit Log"),
        (Permissions::MUTE_MEMBERS, "Voice Mute"),
        (Permissions::MOVE_MEMBERS, "Voice Move"),
    ];
    checks
        .iter()
        .filter(|(flag, _)| perms.contains(*flag))
        .map(|(_, label)| (*label).to_string())
        .collect()
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ChannelRoleAccessDto {
    /// `"admin"`, `"read_write"`, `"read_only"`, or `"none"`.
    pub level: String,
    pub can_view: bool,
    pub can_send: bool,
    pub can_read_history: bool,
    pub can_react: bool,
    pub can_connect: bool,
    pub can_speak: bool,
    pub can_manage: bool,
    pub has_explicit_overwrite: bool,
    pub overwrite_allow: String,
    pub overwrite_deny: String,
    pub effective_permissions: String,
}

/// Pure Discord permission resolution for a single role in a single channel.
/// Follows Discord's exact precedence:
/// 1. `ADMINISTRATOR` bypasses all channel overwrites.
/// 2. Start from `@everyone` base permissions | role base permissions.
/// 3. Apply `@everyone` channel deny, then `@everyone` channel allow.
/// 4. For non-`@everyone` roles, apply that role's channel deny, then allow.
/// 5. Missing `VIEW_CHANNEL` denies effective access to the channel.
pub fn compute_role_channel_access(
    is_everyone: bool,
    role_perms: Permissions,
    everyone_perms: Permissions,
    everyone_ow: Option<(Permissions, Permissions)>,
    role_ow: Option<(Permissions, Permissions)>,
    is_voice_like: bool,
) -> ChannelRoleAccessDto {
    let explicit_ow = if is_everyone { everyone_ow } else { role_ow };
    let (has_explicit_overwrite, overwrite_allow, overwrite_deny) = match explicit_ow {
        Some((allow, deny)) => (
            !(allow.is_empty() && deny.is_empty()),
            allow.bits().to_string(),
            deny.bits().to_string(),
        ),
        None => (false, "0".to_string(), "0".to_string()),
    };

    if role_perms.administrator() {
        return ChannelRoleAccessDto {
            level: "admin".to_string(),
            can_view: true,
            can_send: true,
            can_read_history: true,
            can_react: true,
            can_connect: true,
            can_speak: true,
            can_manage: true,
            has_explicit_overwrite,
            overwrite_allow,
            overwrite_deny,
            effective_permissions: Permissions::all().bits().to_string(),
        };
    }

    let mut effective = if is_everyone {
        everyone_perms
    } else {
        everyone_perms | role_perms
    };
    if let Some((allow, deny)) = everyone_ow {
        effective.remove(deny);
        effective.insert(allow);
    }
    if !is_everyone && let Some((allow, deny)) = role_ow {
        effective.remove(deny);
        effective.insert(allow);
    }

    let can_view = effective.contains(Permissions::VIEW_CHANNEL);
    if !can_view {
        return ChannelRoleAccessDto {
            level: "none".to_string(),
            can_view: false,
            can_send: false,
            can_read_history: false,
            can_react: false,
            can_connect: false,
            can_speak: false,
            can_manage: false,
            has_explicit_overwrite,
            overwrite_allow,
            overwrite_deny,
            effective_permissions: effective.bits().to_string(),
        };
    }

    let can_send = effective.contains(Permissions::SEND_MESSAGES);
    let can_read_history = effective.contains(Permissions::READ_MESSAGE_HISTORY);
    let can_react = effective.contains(Permissions::ADD_REACTIONS);
    let can_connect = effective.contains(Permissions::CONNECT);
    let can_speak = can_connect && effective.contains(Permissions::SPEAK);
    let can_manage = effective.contains(Permissions::MANAGE_CHANNELS)
        || effective.contains(Permissions::MANAGE_MESSAGES)
        || effective.contains(Permissions::MANAGE_ROLES);

    let level = if is_voice_like {
        if can_connect && can_speak {
            "read_write"
        } else {
            "read_only"
        }
    } else if can_send {
        "read_write"
    } else {
        "read_only"
    };

    ChannelRoleAccessDto {
        level: level.to_string(),
        can_view: true,
        can_send,
        can_read_history,
        can_react,
        can_connect,
        can_speak,
        can_manage,
        has_explicit_overwrite,
        overwrite_allow,
        overwrite_deny,
        effective_permissions: effective.bits().to_string(),
    }
}

#[derive(Debug, Serialize)]
pub struct MatrixRoleDto {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub managed: bool,
    pub hoist: bool,
    pub mentionable: bool,
    pub is_everyone: bool,
    pub is_bot_top_role: bool,
    pub member_count: usize,
    pub permissions: String,
    pub permission_tags: Vec<String>,
    pub role_kind: String,
    pub bot_badges: Vec<String>,
    pub can_reorder: bool,
    pub reorder_blocked_reason: Option<String>,
    pub is_position_tied: bool,
    pub viewable_channels_count: usize,
    pub writable_channels_count: usize,
}

#[derive(Debug, Serialize)]
pub struct MatrixChannelDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub position: u16,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub nsfw: bool,
    pub bot_can_manage: bool,
    pub synced_with_parent: Option<bool>,
    pub member_overwrite_count: usize,
    pub access: HashMap<String, ChannelRoleAccessDto>,
}

#[derive(Debug, Serialize)]
pub struct RoleMatrixResponse {
    pub bot_connected: bool,
    pub guild_id: Option<String>,
    pub guild_name: Option<String>,
    pub bot_top_role_id: Option<String>,
    pub bot_top_position: Option<i16>,
    pub bot_is_admin: bool,
    pub bot_can_manage_roles: bool,
    pub bot_can_manage_channels: bool,
    pub actor_can_edit: bool,
    pub actor_top_position: Option<i16>,
    pub splatted_role_id: Option<String>,
    pub recommended_splatted_position: Option<i16>,
    pub has_tied_positions: bool,
    pub bot_ceiling_compressed: bool,
    pub available_manageable_slots: usize,
    pub manageable_role_count: usize,
    pub recommended_role_order: Vec<String>,
    pub hidden_channel_count: usize,
    pub roles: Vec<MatrixRoleDto>,
    pub channels: Vec<MatrixChannelDto>,
    pub conflicts: Vec<PermissionConflictDto>,
    pub role_combos: Vec<RoleComboDto>,
}

#[derive(Debug, Deserialize)]
pub struct RolePositionUpdate {
    pub id: String,
    pub position: i16,
}

#[derive(Debug, Deserialize)]
pub struct UpdateRolePositionsRequest {
    pub positions: Vec<RolePositionUpdate>,
}

#[derive(Debug, Serialize)]
pub struct UpdateRolePositionsResponse {
    pub ok: bool,
    pub updated_count: usize,
}

#[derive(Debug, Deserialize)]
pub struct UpdateChannelOverwriteRequest {
    pub allow: String,
    pub deny: String,
}

#[derive(Debug, Serialize)]
pub struct UpdateChannelOverwriteResponse {
    pub ok: bool,
    pub channel_id: String,
    pub role_id: String,
    pub deleted: bool,
}

/// Pure validation helper for role priority reorder requests.
/// Verifies every target role exists, is not `@everyone`, has `position >= 1`, has no duplicates,
/// and stays strictly below both the bot's highest role and (when present) the acting admin's top role.
pub fn validate_role_position_updates(
    guild_id: u64,
    updates: &[(u64, i16)],
    roles_by_id: &HashMap<u64, i16>,
    bot_top_rank: (i16, Reverse<u64>),
    actor_top_rank: Option<(i16, Reverse<u64>)>,
) -> Result<(), &'static str> {
    if updates.is_empty() {
        return Err("Provide at least one role position update.");
    }
    if updates.len() > 100 {
        return Err("At most 100 role positions can be updated in a single request.");
    }
    if bot_top_rank.0 <= 1 {
        return Err(
            "The bot's highest role is currently tied at position #1. Drag the bot's role above managed roles once in Discord Server Settings → Roles to unlock reordering.",
        );
    }
    let mut seen = HashSet::with_capacity(updates.len());
    for &(role_id, new_pos) in updates {
        if !seen.insert(role_id) {
            return Err("Duplicate role ID in position updates.");
        }
        if role_id == guild_id {
            return Err("The @everyone role position cannot be changed.");
        }
        if new_pos < 1 {
            return Err("Role positions must be 1 or higher (above @everyone).");
        }
        let Some(&current_pos) = roles_by_id.get(&role_id) else {
            return Err("One or more roles were not found in this Discord server.");
        };
        let current_rank = (current_pos, Reverse(role_id));
        if bot_top_rank <= current_rank || new_pos >= bot_top_rank.0 {
            return Err(
                "Roles must remain strictly below the bot's highest role so the bot can manage them.",
            );
        }
        if let Some(actor_rank) = actor_top_rank
            && (actor_rank <= current_rank || new_pos >= actor_rank.0)
        {
            return Err(
                "You can only reorder roles strictly below your own highest role in Discord.",
            );
        }
    }
    Ok(())
}

/// Pure validation helper for channel permission overwrite bitfields.
pub fn validate_channel_overwrite_bits(
    allow_raw: &str,
    deny_raw: &str,
) -> Result<(Permissions, Permissions), &'static str> {
    let allow_bits = allow_raw
        .trim()
        .parse::<u64>()
        .map_err(|_| "Allow permissions must be an unsigned integer bitfield.")?;
    let deny_bits = deny_raw
        .trim()
        .parse::<u64>()
        .map_err(|_| "Deny permissions must be an unsigned integer bitfield.")?;
    if (allow_bits & deny_bits) != 0 {
        return Err("A permission cannot be both allowed and denied on the same overwrite.");
    }
    let allow = Permissions::from_bits_truncate(allow_bits);
    let deny = Permissions::from_bits_truncate(deny_bits);
    let blocked = guild_only_permissions();
    if allow.intersects(blocked) || deny.intersects(blocked) {
        return Err("Guild-wide permissions cannot be set in a channel overwrite.");
    }
    Ok((allow, deny))
}

fn channel_kind_label(kind: ChannelType) -> &'static str {
    match kind {
        ChannelType::Category => "category",
        ChannelType::Text => "text",
        ChannelType::News => "news",
        ChannelType::Voice => "voice",
        ChannelType::Stage => "stage",
        ChannelType::Forum => "forum",
        _ => "other",
    }
}

fn channel_kind_sort_group(kind: ChannelType) -> u8 {
    match kind {
        ChannelType::Category => 0,
        ChannelType::Text | ChannelType::News | ChannelType::Forum => 1,
        ChannelType::Voice | ChannelType::Stage => 2,
        _ => 3,
    }
}

fn parse_actor_uid(actor: &StaffSession) -> Option<u64> {
    actor.user_id.parse::<u64>().ok().filter(|&id| id > 0)
}

fn audit_actor_uid(actor: &StaffSession) -> u64 {
    actor.user_id.parse::<u64>().unwrap_or(0)
}

fn overwrites_match(a: &[PermissionOverwrite], b: &[PermissionOverwrite]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().all(|ow| b.contains(ow))
}

pub async fn get_roles_matrix(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Json<RoleMatrixResponse> {
    let actor_can_edit = staff.capabilities.can_admin();
    let Some(gid) = state.config.guild_id else {
        return Json(offline_matrix_response(None, actor_can_edit));
    };

    let Some(handle) = state.discord_handle().await else {
        return Json(offline_matrix_response(Some(gid), actor_can_edit));
    };

    let settings = db::settings::get_guild_settings(&state.pool, gid)
        .await
        .ok()
        .flatten();
    let splatted_role_id_u64 = settings
        .as_ref()
        .filter(|s| !s.is_field_cleared("tomato_splatted_role_id"))
        .and_then(|s| s.tomato_splatted_role_id)
        .and_then(from_db_id)
        .map(|nz| nz.get());
    let supporter_role_id_u64 = db::donations::get_settings(
        &state.pool,
        gid,
        &state.config.givebutter_donation_url,
        state.config.supporter_role_id,
    )
    .await
    .ok()
    .and_then(|s| s.supporter_role_id)
    .and_then(from_db_id)
    .map(|nz| nz.get())
    .or(state.config.supporter_role_id);

    let level_rewards = db::levels::list_level_role_rewards(&state.pool, gid)
        .await
        .unwrap_or_default();
    let mut reward_levels_by_role: HashMap<u64, Vec<i64>> = HashMap::new();
    for reward in level_rewards {
        if let Some(rid) = from_db_id(reward.role_id) {
            reward_levels_by_role
                .entry(rid.get())
                .or_default()
                .push(reward.level);
        }
    }

    let bot_uid = handle.cache.current_user().id;
    let actor_uid = parse_actor_uid(&staff);
    let actor_is_bot_owner = actor_uid
        .map(|uid| state.config.bot_owner_ids.contains(&uid))
        .unwrap_or(true);

    // Fetch live roles and bot member from Discord REST API (falling back to cache on error)
    // so recent role position drags or newly granted bot/Admin roles are never stale.
    let guild_id = GuildId::new(gid);
    let (live_roles_res, live_bot_member_res) = tokio::join!(
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
    );
    let live_roles_map: Option<HashMap<RoleId, serenity::model::guild::Role>> = live_roles_res
        .ok()
        .map(|roles| roles.into_iter().map(|r| (r.id, r)).collect());
    let live_bot_member = live_bot_member_res.ok();

    let response = handle.cache.guild(guild_id).map(|guild| {
        let roles_map: HashMap<RoleId, serenity::model::guild::Role> = match live_roles_map {
            Some(map) => map,
            None => guild.roles.iter().map(|r| (r.id, r.clone())).collect(),
        };
        let everyone_role_id = RoleId::new(gid);
        let everyone_perms = roles_map
            .get(&everyone_role_id)
            .map(|r| r.permissions)
            .unwrap_or_else(Permissions::empty);

        let top_rank_of = |role_ids: &[RoleId]| -> Option<(i16, Reverse<u64>, RoleId)> {
            role_ids
                .iter()
                .filter_map(|rid| {
                    roles_map
                        .get(rid)
                        .map(|r| (r.position, Reverse(r.id.get()), r.id))
                })
                .max_by_key(|&(pos, rev, _)| (pos, rev))
        };

        let cached_bot_member = guild.members.get(&bot_uid);
        let bot_role_ids: Vec<RoleId> = match &live_bot_member {
            Some(bm) => bm.roles.iter().copied().collect(),
            None => cached_bot_member
                .map(|bm| bm.roles.iter().copied().collect())
                .unwrap_or_default(),
        };
        let mut bot_perms = everyone_perms;
        for rid in &bot_role_ids {
            if let Some(r) = roles_map.get(rid) {
                bot_perms |= r.permissions;
            }
        }
        if bot_uid == guild.owner_id || bot_perms.administrator() {
            bot_perms = Permissions::all();
        }
        let bot_is_admin = bot_perms.administrator();
        let bot_can_manage_roles = bot_is_admin || bot_perms.contains(Permissions::MANAGE_ROLES);
        let bot_can_manage_channels =
            bot_is_admin || bot_perms.contains(Permissions::MANAGE_CHANNELS);
        let bot_top = top_rank_of(&bot_role_ids);
        let bot_top_role_id = bot_top.map(|(_, _, rid)| rid);
        let bot_top_rank = bot_top.map(|(pos, rev, _)| (pos, rev));
        let bot_role_set: HashSet<RoleId> = bot_role_ids.iter().copied().collect();

        let actor_unrestricted =
            actor_is_bot_owner || actor_uid.is_some_and(|uid| UserId::new(uid) == guild.owner_id);
        let actor_top_rank = if actor_unrestricted {
            None
        } else {
            actor_uid
                .and_then(|uid| guild.members.get(&UserId::new(uid)))
                .and_then(|m| top_rank_of(&m.roles))
                .map(|(pos, rev, _)| (pos, rev))
        };

        // Count cached members per role, pairwise overlaps, and real multi-role stacks.
        let mut role_member_counts: HashMap<RoleId, usize> = HashMap::new();
        let mut role_pair_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut member_role_sets: Vec<Vec<String>> = Vec::new();
        let total_cached_members = guild.members.len();
        for member in guild.members.iter() {
            for rid in &member.roles {
                *role_member_counts.entry(*rid).or_insert(0) += 1;
            }
            if !member.user.bot() && member.roles.len() >= 2 {
                let mut ids: Vec<String> = member
                    .roles
                    .iter()
                    .filter(|rid| **rid != everyone_role_id)
                    .map(|rid| rid.get().to_string())
                    .collect();
                ids.sort();
                ids.dedup();
                if ids.len() >= 2 {
                    for i in 0..ids.len() {
                        for j in (i + 1)..ids.len() {
                            *role_pair_counts
                                .entry((ids[i].clone(), ids[j].clone()))
                                .or_insert(0) += 1;
                        }
                    }
                    member_role_sets.push(ids);
                }
            }
        }

        // Order roles from highest priority down to @everyone.
        let mut sorted_roles: Vec<_> = roles_map.values().collect();
        sorted_roles.sort_by_key(|r| Reverse((r.position, Reverse(r.id.get()))));

        // Order channels by category & Discord position.
        let mut category_pos: HashMap<ChannelId, (u16, u64)> = HashMap::new();
        for ch in guild.viewable_channels.iter() {
            if ch.base.kind == ChannelType::Category {
                category_pos.insert(ch.id, (ch.position, ch.id.get()));
            }
        }
        let mut sorted_channels: Vec<_> = guild.viewable_channels.iter().collect();
        sorted_channels.sort_by_key(|ch| {
            let is_category = ch.base.kind == ChannelType::Category;
            let cat_key = if is_category {
                (1u8, ch.position, ch.id.get())
            } else if let Some(pid) = ch.parent_id {
                let (p_pos, p_id) = category_pos
                    .get(&pid)
                    .copied()
                    .unwrap_or((u16::MAX, pid.get()));
                (1u8, p_pos, p_id)
            } else {
                // Uncategorized channels sit at the top in Discord.
                (0u8, 0u16, 0u64)
            };
            (
                cat_key,
                u8::from(!is_category),
                channel_kind_sort_group(ch.base.kind),
                ch.position,
                ch.id.get(),
            )
        });

        let mut viewable_counts: HashMap<RoleId, usize> = HashMap::new();
        let mut writable_counts: HashMap<RoleId, usize> = HashMap::new();

        let mut channels_out = Vec::with_capacity(sorted_channels.len());
        for ch in &sorted_channels {
            let is_voice_like = matches!(ch.base.kind, ChannelType::Voice | ChannelType::Stage);
            let parent_ch = ch
                .parent_id
                .and_then(|pid| guild.viewable_channels.get(&pid));
            let parent_name = parent_ch.map(|p| p.base.name.to_string());
            let synced_with_parent = parent_ch
                .map(|p| overwrites_match(&ch.permission_overwrites, &p.permission_overwrites));

            let bot_can_manage = bot_is_admin
                || cached_bot_member.is_some_and(|bm| {
                    let perms = guild.user_permissions_in(*ch, bm);
                    perms.administrator()
                        || (perms.contains(Permissions::VIEW_CHANNEL)
                            && perms.contains(Permissions::MANAGE_ROLES))
                });

            let mut role_overwrites: HashMap<RoleId, (Permissions, Permissions)> = HashMap::new();
            let mut member_overwrite_count = 0usize;
            for ow in &ch.permission_overwrites {
                match ow.kind {
                    PermissionOverwriteType::Role(rid) => {
                        role_overwrites.insert(rid, (ow.allow, ow.deny));
                    }
                    PermissionOverwriteType::Member(_) => {
                        member_overwrite_count += 1;
                    }
                    _ => {}
                }
            }
            let everyone_ow = role_overwrites.get(&everyone_role_id).copied();

            let mut access_map = HashMap::with_capacity(sorted_roles.len());
            for role in &sorted_roles {
                let is_everyone = role.id == everyone_role_id;
                let role_ow = role_overwrites.get(&role.id).copied();
                let cell = compute_role_channel_access(
                    is_everyone,
                    role.permissions,
                    everyone_perms,
                    everyone_ow,
                    role_ow,
                    is_voice_like,
                );
                if ch.base.kind != ChannelType::Category {
                    if cell.can_view {
                        *viewable_counts.entry(role.id).or_insert(0) += 1;
                    }
                    if cell.level == "admin" || cell.level == "read_write" {
                        *writable_counts.entry(role.id).or_insert(0) += 1;
                    }
                }
                access_map.insert(role.id.get().to_string(), cell);
            }

            channels_out.push(MatrixChannelDto {
                id: ch.id.get().to_string(),
                name: ch.base.name.to_string(),
                kind: channel_kind_label(ch.base.kind).to_string(),
                position: ch.position,
                parent_id: ch.parent_id.map(|p| p.get().to_string()),
                parent_name,
                nsfw: ch.nsfw,
                bot_can_manage,
                synced_with_parent,
                member_overwrite_count,
                access: access_map,
            });
        }

        let staff_perms = staff_hierarchy_permissions();
        let rank_infos: Vec<GuildRoleRankInfo> = sorted_roles
            .iter()
            .map(|r| GuildRoleRankInfo {
                id: r.id.get(),
                position: r.position,
                permissions: r.permissions,
                color: r.colour.0,
            })
            .collect();
        let recommended_splatted_position = splatted_role_id_u64.and_then(|sid| {
            compute_target_splatted_role_position(
                gid,
                sid,
                bot_top.map(|(pos, _, _)| pos),
                &rank_infos,
                &state.config,
                true,
            )
        });

        let order_infos: Vec<RoleOrderInfo> = sorted_roles
            .iter()
            .map(|role| {
                let rid = role.id.get();
                let is_everyone = role.id == everyone_role_id;
                let is_bot_top = bot_top_role_id == Some(role.id);
                let is_staff = role.permissions.intersects(staff_perms)
                    || state.config.flag_moderator_role_ids.contains(&rid)
                    || state.config.welcome_wagon_role_id == Some(rid);
                let is_onboarding = state.config.approval_member_role_id == Some(rid)
                    || state.config.approval_unapproved_role_id == Some(rid)
                    || state.config.welcome_new_in_town_role_id == Some(rid);
                let role_kind = if is_everyone {
                    "everyone"
                } else if splatted_role_id_u64 == Some(rid) {
                    "splatted"
                } else if is_bot_top || bot_role_set.contains(&role.id) {
                    "bot"
                } else if is_staff {
                    "staff"
                } else if is_onboarding {
                    "onboarding"
                } else if reward_levels_by_role.contains_key(&rid) {
                    "reward"
                } else if supporter_role_id_u64 == Some(rid) {
                    "booster"
                } else if role.managed() {
                    if role.colour.0 != 0 { "booster" } else { "bot" }
                } else {
                    "cosmetic"
                };
                RoleOrderInfo {
                    id: rid,
                    name: role.name.to_string(),
                    position: role.position,
                    color: role.colour.0,
                    permissions: role.permissions,
                    managed: role.managed(),
                    hoist: role.hoist(),
                    is_everyone,
                    role_kind: role_kind.to_string(),
                    max_reward_level: reward_levels_by_role
                        .get(&rid)
                        .and_then(|lvls| lvls.iter().copied().max()),
                }
            })
            .collect();

        let bot_capacity = analyze_role_order_capacity(gid, &order_infos, bot_top_rank, None);
        let actor_capacity =
            analyze_role_order_capacity(gid, &order_infos, bot_top_rank, actor_top_rank);
        let effective_ceiling_pos = actor_capacity.ceiling_pos;
        let manageable_infos: Vec<RoleOrderInfo> = order_infos
            .iter()
            .filter(|r| actor_capacity.manageable_role_ids.contains(&r.id))
            .cloned()
            .collect();
        let recommended_role_order: Vec<String> = compute_recommended_manageable_order(
            &manageable_infos,
            &state.config,
            splatted_role_id_u64,
            supporter_role_id_u64,
        )
        .into_iter()
        .map(|id| id.to_string())
        .collect();
        let bot_top_name_for_msg = bot_top_role_id
            .and_then(|rid| roles_map.get(&rid))
            .map(|r| format!("@{}", r.name))
            .unwrap_or_else(|| "the bot's top role".to_string());

        let roles_out: Vec<MatrixRoleDto> = sorted_roles
            .iter()
            .zip(order_infos.iter())
            .map(|(role, info)| {
                let rid = role.id.get();
                let is_everyone = info.is_everyone;
                let is_bot_top = bot_top_role_id == Some(role.id);
                let mut badges = Vec::new();
                if is_bot_top {
                    badges.push("Bot Top Role".to_string());
                } else if bot_role_set.contains(&role.id) {
                    badges.push("Bot Role".to_string());
                }
                if splatted_role_id_u64 == Some(rid) {
                    badges.push("🍅 Splatted".to_string());
                }
                if supporter_role_id_u64 == Some(rid) {
                    badges.push("💖 Supporter".to_string());
                }
                if state.config.flag_moderator_role_ids.contains(&rid) {
                    badges.push("Flag Mod".to_string());
                }
                if state.config.welcome_wagon_role_id == Some(rid) {
                    badges.push("Welcome Wagon".to_string());
                }
                if state.config.approval_member_role_id == Some(rid) {
                    badges.push("Member Role".to_string());
                }
                if state.config.approval_unapproved_role_id == Some(rid) {
                    badges.push("Waiting Room".to_string());
                }
                if state.config.welcome_new_in_town_role_id == Some(rid) {
                    badges.push("New In Town".to_string());
                }
                if let Some(levels) = reward_levels_by_role.get(&rid) {
                    for lvl in levels {
                        badges.push(format!("Level {lvl} Reward"));
                    }
                }

                let role_rank = (role.position, Reverse(rid));
                let reorder_blocked_reason = if is_everyone {
                    Some("@everyone always stays at the bottom".to_string())
                } else if !actor_can_edit {
                    Some("Admin permissions required to reorder roles".to_string())
                } else if !bot_can_manage_roles {
                    Some("Grant Manage Roles to the bot in Discord first".to_string())
                } else if bot_top_rank.is_none_or(|b| b <= role_rank) {
                    Some("At or above the bot's highest role".to_string())
                } else if !actor_unrestricted && actor_top_rank.is_none_or(|a| a <= role_rank) {
                    Some("At or above your highest Discord role".to_string())
                } else if effective_ceiling_pos.is_none_or(|p| p <= 1) {
                    Some(format!(
                        "{bot_top_name_for_msg} is tied at position #1 — drag it above managed roles once in Discord Server Settings → Roles to unlock reordering"
                    ))
                } else {
                    None
                };

                MatrixRoleDto {
                    id: rid.to_string(),
                    name: role.name.to_string(),
                    color: role.colour.0,
                    position: role.position,
                    managed: role.managed(),
                    hoist: role.hoist(),
                    mentionable: role.mentionable(),
                    is_everyone,
                    is_bot_top_role: is_bot_top,
                    member_count: if is_everyone {
                        total_cached_members
                    } else {
                        role_member_counts.get(&role.id).copied().unwrap_or(0)
                    },
                    permissions: role.permissions.bits().to_string(),
                    permission_tags: summarize_permission_tags(role.permissions),
                    role_kind: info.role_kind.clone(),
                    bot_badges: badges,
                    can_reorder: reorder_blocked_reason.is_none(),
                    reorder_blocked_reason,
                    is_position_tied: bot_capacity.tied_role_ids.contains(&rid),
                    viewable_channels_count: viewable_counts.get(&role.id).copied().unwrap_or(0),
                    writable_channels_count: writable_counts.get(&role.id).copied().unwrap_or(0),
                }
            })
            .collect();

        let bot_top_role_id_str = bot_top_role_id.map(|r| r.get().to_string());
        let bot_top_pos_opt = bot_top.map(|(pos, _, _)| pos);
        let splatted_role_id_str = splatted_role_id_u64.map(|id| id.to_string());
        let waiting_room_role_id_str = state
            .config
            .approval_unapproved_role_id
            .map(|id| id.to_string());
        let waiting_room_channel_id_str = state
            .config
            .approval_waiting_room_channel_id
            .map(|id| id.to_string());
        let member_role_id_str = state
            .config
            .approval_member_role_id
            .map(|id| id.to_string());

        let mut sensitive_channel_ids = Vec::new();
        if let Some(cid) = state.config.mod_log_channel_id {
            sensitive_channel_ids.push((cid.to_string(), "Mod Log channel".to_string()));
        }
        if let Some(cid) = state.config.flag_alert_channel_id {
            sensitive_channel_ids.push((cid.to_string(), "Flag Alert channel".to_string()));
        }
        if let Some(cid) = state.config.welcome_wagon_report_channel_id {
            sensitive_channel_ids
                .push((cid.to_string(), "Welcome Wagon Report channel".to_string()));
        }

        let audit_ctx = AuditContext {
            roles: &roles_out,
            channels: &channels_out,
            bot_top_role_id: bot_top_role_id_str.as_deref(),
            bot_top_position: bot_top_pos_opt,
            bot_is_admin,
            bot_can_manage_roles,
            splatted_role_id: splatted_role_id_str.as_deref(),
            recommended_splatted_position,
            waiting_room_role_id: waiting_room_role_id_str.as_deref(),
            waiting_room_channel_id: waiting_room_channel_id_str.as_deref(),
            member_role_id: member_role_id_str.as_deref(),
            sensitive_channel_ids,
            role_pair_counts: &role_pair_counts,
        };
        let conflicts = audit_roles_and_permissions(&audit_ctx);
        let role_combos = summarize_member_role_combos(&member_role_sets, 10);

        RoleMatrixResponse {
            bot_connected: true,
            guild_id: Some(gid.to_string()),
            guild_name: Some(guild.name.to_string()),
            bot_top_role_id: bot_top_role_id_str,
            bot_top_position: bot_top_pos_opt,
            bot_is_admin,
            bot_can_manage_roles,
            bot_can_manage_channels,
            actor_can_edit,
            actor_top_position: actor_top_rank.map(|(pos, _)| pos),
            splatted_role_id: splatted_role_id_str,
            recommended_splatted_position,
            has_tied_positions: !bot_capacity.tied_position_groups.is_empty(),
            bot_ceiling_compressed: bot_capacity.bot_ceiling_compressed,
            available_manageable_slots: actor_capacity.available_slot_count,
            manageable_role_count: actor_capacity.manageable_role_ids.len(),
            recommended_role_order,
            hidden_channel_count: guild.obfuscated_channels.len(),
            roles: roles_out,
            channels: channels_out,
            conflicts,
            role_combos,
        }
    });

    Json(response.unwrap_or_else(|| offline_matrix_response(Some(gid), actor_can_edit)))
}

fn offline_matrix_response(guild_id: Option<u64>, actor_can_edit: bool) -> RoleMatrixResponse {
    RoleMatrixResponse {
        bot_connected: false,
        guild_id: guild_id.map(|g| g.to_string()),
        guild_name: None,
        bot_top_role_id: None,
        bot_top_position: None,
        bot_is_admin: false,
        bot_can_manage_roles: false,
        bot_can_manage_channels: false,
        actor_can_edit,
        actor_top_position: None,
        splatted_role_id: None,
        recommended_splatted_position: None,
        has_tied_positions: false,
        bot_ceiling_compressed: false,
        available_manageable_slots: 0,
        manageable_role_count: 0,
        recommended_role_order: vec![],
        hidden_channel_count: 0,
        roles: vec![],
        channels: vec![],
        conflicts: vec![],
        role_combos: vec![],
    }
}

pub async fn update_role_positions(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Json(payload): Json<UpdateRolePositionsRequest>,
) -> Result<Json<UpdateRolePositionsResponse>, ApiError> {
    let gid = state
        .config
        .guild_id
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "GUILD_ID is not configured."))?;
    let mut parsed_updates = Vec::with_capacity(payload.positions.len());
    for item in &payload.positions {
        let rid = parse_snowflake(&item.id)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get();
        parsed_updates.push((rid, item.position));
    }
    if parsed_updates.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Provide at least one role position update.",
        ));
    }

    let handle = state.discord_handle().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is currently offline. Reconnect to Discord before changing role priorities.",
        )
    })?;
    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;
    let actor_uid = parse_actor_uid(&actor);
    let actor_is_bot_owner = actor_uid
        .map(|uid| state.config.bot_owner_ids.contains(&uid))
        .unwrap_or(true);

    let (live_roles_res, live_bot_member_res) = tokio::join!(
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
    );
    let live_roles = live_roles_res.map_err(|err| {
        warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles before reordering");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Couldn't load live roles from Discord. Please try again.",
        )
    })?;
    let live_bot_member = live_bot_member_res.ok();

    let (guild_owner_id, cached_bot_roles, actor_unrestricted, actor_role_ids) = handle
        .cache
        .guild(guild_id)
        .map(|g| {
            let b_roles: Vec<RoleId> = g
                .members
                .get(&bot_uid)
                .map(|bm| bm.roles.iter().copied().collect())
                .unwrap_or_default();
            let unrestricted =
                actor_is_bot_owner || actor_uid.is_some_and(|uid| UserId::new(uid) == g.owner_id);
            let a_roles: Vec<RoleId> = if unrestricted {
                vec![]
            } else {
                actor_uid
                    .and_then(|uid| g.members.get(&UserId::new(uid)))
                    .map(|m| m.roles.iter().copied().collect())
                    .unwrap_or_default()
            };
            (g.owner_id, b_roles, unrestricted, a_roles)
        })
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild metadata is still syncing. Try again in a moment.",
            )
        })?;

    let bot_role_ids: Vec<RoleId> = match live_bot_member {
        Some(bm) => bm.roles.iter().copied().collect(),
        None => cached_bot_roles,
    };
    let everyone_perms = live_roles
        .get(&RoleId::new(gid))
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

    if !bot_can_manage_roles {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Roles permission in Discord to reorder role priorities.",
        ));
    }

    let roles_by_id: HashMap<u64, i16> = live_roles
        .iter()
        .map(|r| (r.id.get(), r.position))
        .collect();
    let bot_top_rank = bot_role_ids
        .iter()
        .filter_map(|rid| {
            live_roles
                .get(rid)
                .map(|r| (r.position, Reverse(r.id.get())))
        })
        .max()
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "Could not verify the bot's role hierarchy in Discord.",
            )
        })?;
    let actor_top_rank = if actor_unrestricted {
        None
    } else {
        Some(
            actor_role_ids
                .iter()
                .filter_map(|rid| {
                    live_roles
                        .get(rid)
                        .map(|r| (r.position, Reverse(r.id.get())))
                })
                .max()
                .ok_or_else(|| {
                    ApiError::new(
                        StatusCode::FORBIDDEN,
                        "Could not verify your Discord roles right now.",
                    )
                })?,
        )
    };

    validate_role_position_updates(
        gid,
        &parsed_updates,
        &roles_by_id,
        bot_top_rank,
        actor_top_rank,
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let audit_reason = format!(
        "Role priorities updated from Staff Dashboard by {}.",
        actor.username
    );
    let discord_pairs: Vec<(RoleId, i16)> = parsed_updates
        .iter()
        .map(|&(rid, pos)| (RoleId::new(rid), pos))
        .collect();
    guild_id
        .edit_role_positions(&handle.http, discord_pairs, Some(&audit_reason))
        .await
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Discord rejected edit_role_positions");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected the role priority change. Check that the bot has Manage Roles and sits above every moved role.",
            )
        })?;

    let updated_count = parsed_updates.len();
    let summary = parsed_updates
        .iter()
        .take(6)
        .map(|(rid, pos)| {
            let name = live_roles
                .get(&RoleId::new(*rid))
                .map(|r| r.name.as_str())
                .unwrap_or("role");
            format!("@{name} -> #{pos}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let detail = if updated_count > 6 {
        format!("Reordered {updated_count} roles ({summary}, …)")
    } else {
        format!("Reordered {updated_count} role(s): {summary}")
    };
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "role_priority_updated",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await;
    info!(
        guild_id = gid,
        actor = %actor.username,
        updated_count,
        "Updated Discord role priorities from Staff Dashboard"
    );

    Ok(Json(UpdateRolePositionsResponse {
        ok: true,
        updated_count,
    }))
}

pub async fn update_channel_role_overwrite(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path((channel_id_raw, role_id_raw)): Path<(String, String)>,
    Json(payload): Json<UpdateChannelOverwriteRequest>,
) -> Result<Json<UpdateChannelOverwriteResponse>, ApiError> {
    let gid = state
        .config
        .guild_id
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "GUILD_ID is not configured."))?;
    let channel_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );
    let role_id = RoleId::new(
        parse_snowflake(&role_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get(),
    );
    let (allow, deny) = validate_channel_overwrite_bits(&payload.allow, &payload.deny)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let (handle, channel_name, role_name) =
        verify_channel_overwrite_access(&state, gid, channel_id, role_id).await?;

    let audit_reason = format!(
        "Channel permissions updated from Staff Dashboard by {}.",
        actor.username
    );
    let deleted = if allow.is_empty() && deny.is_empty() {
        channel_id
            .delete_permission(
                &handle.http,
                PermissionOverwriteType::Role(role_id),
                Some(&audit_reason),
            )
            .await
            .map_err(|err| {
                warn!(
                    guild_id = gid,
                    channel_id = channel_id.get(),
                    role_id = role_id.get(),
                    error = %err,
                    "Discord rejected delete_permission"
                );
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected resetting this channel overwrite. Check that the bot has Manage Roles in that channel.",
                )
            })?;
        true
    } else {
        channel_id
            .create_permission(
                &handle.http,
                PermissionOverwrite {
                    allow,
                    deny,
                    kind: PermissionOverwriteType::Role(role_id),
                },
                Some(&audit_reason),
            )
            .await
            .map_err(|err| {
                warn!(
                    guild_id = gid,
                    channel_id = channel_id.get(),
                    role_id = role_id.get(),
                    error = %err,
                    "Discord rejected create_permission"
                );
                ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Discord rejected saving this channel overwrite. Note that the bot can only grant permissions it holds itself.",
                )
            })?;
        false
    };

    let detail = if deleted {
        format!("Reset overwrite for @{role_name} in #{channel_name} to Inherit")
    } else {
        format!(
            "Updated overwrite for @{role_name} in #{channel_name} (allow={}, deny={})",
            allow.bits(),
            deny.bits()
        )
    };
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_permissions_updated",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &detail,
    )
    .await;
    info!(
        guild_id = gid,
        actor = %actor.username,
        channel_id = channel_id.get(),
        role_id = role_id.get(),
        deleted,
        "Updated channel role permission overwrite from Staff Dashboard"
    );

    Ok(Json(UpdateChannelOverwriteResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        role_id: role_id.get().to_string(),
        deleted,
    }))
}

pub async fn delete_channel_role_overwrite(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path((channel_id_raw, role_id_raw)): Path<(String, String)>,
) -> Result<Json<UpdateChannelOverwriteResponse>, ApiError> {
    let gid = state
        .config
        .guild_id
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "GUILD_ID is not configured."))?;
    let channel_id = ChannelId::new(
        parse_snowflake(&channel_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Channel ID: {msg}")))?
            .get(),
    );
    let role_id = RoleId::new(
        parse_snowflake(&role_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get(),
    );

    let (handle, channel_name, role_name) =
        verify_channel_overwrite_access(&state, gid, channel_id, role_id).await?;

    let audit_reason = format!(
        "Channel overwrite reset to inherit from Staff Dashboard by {}.",
        actor.username
    );
    channel_id
        .delete_permission(
            &handle.http,
            PermissionOverwriteType::Role(role_id),
            Some(&audit_reason),
        )
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                role_id = role_id.get(),
                error = %err,
                "Discord rejected delete_permission"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected resetting this channel overwrite. Check that the bot has Manage Roles in that channel.",
            )
        })?;

    let detail = format!("Reset overwrite for @{role_name} in #{channel_name} to Inherit");
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_permissions_updated",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &detail,
    )
    .await;

    Ok(Json(UpdateChannelOverwriteResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        role_id: role_id.get().to_string(),
        deleted: true,
    }))
}

async fn verify_channel_overwrite_access(
    state: &AppState,
    gid: u64,
    channel_id: ChannelId,
    role_id: RoleId,
) -> Result<(crate::state::DiscordHandle, String, String), ApiError> {
    let handle = state.discord_handle().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is currently offline. Reconnect to Discord before changing channel permissions.",
        )
    })?;
    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;

    let (channel_name, role_name, bot_can_manage) = handle
        .cache
        .guild(guild_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild metadata is still syncing. Try again in a moment.",
            )
        })
        .and_then(|guild| {
            let ch = guild.viewable_channels.get(&channel_id).ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "Channel not found or not viewable by the bot.",
                )
            })?;
            let role = guild.roles.get(&role_id).ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "Role not found in this Discord server.",
                )
            })?;
            let bot_can_manage = guild.members.get(&bot_uid).is_some_and(|bm| {
                let perms = guild.user_permissions_in(ch, bm);
                perms.administrator()
                    || (perms.contains(Permissions::VIEW_CHANNEL)
                        && perms.contains(Permissions::MANAGE_ROLES))
            });
            Ok((
                ch.base.name.to_string(),
                role.name.to_string(),
                bot_can_manage,
            ))
        })?;

    if !bot_can_manage {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "The bot needs View Channel + Manage Roles permissions in #{channel_name} to edit overwrites."
            ),
        ));
    }

    Ok((handle, channel_name, role_name))
}
