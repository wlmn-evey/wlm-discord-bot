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
use crate::api::routes::roles_member::{
    CONNECT_DEPENDENT_PERMISSIONS, SEND_MESSAGES_DEPENDENT_PERMISSIONS,
};
use crate::api::routes::roles_studio::{
    MAX_DISCORD_GUILD_ROLES, RoleBotUsageDto, RolePermGroupSummaryDto, classify_managed_source,
    collect_guild_role_usage_snapshot, evaluate_actor_role_access, extract_dangerous_perms,
    summarize_permission_groups,
};
use crate::bot::moderation::role_order::{
    ActorCeiling, RoleOrderInfo, analyze_role_order_capacity_with_ceiling,
    compute_recommended_manageable_order,
};
use crate::bot::tomato_game::{GuildRoleRankInfo, compute_target_splatted_role_position};
use crate::db;
use crate::serde_snowflake::parse_snowflake;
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
        | Permissions::VIEW_CREATOR_MONETIZATION_ANALYTICS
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
    compute_role_channel_access_for_kind(
        is_everyone,
        role_perms,
        everyone_perms,
        everyone_ow,
        role_ow,
        if is_voice_like {
            ChannelType::Voice
        } else {
            ChannelType::Text
        },
    )
}

fn compute_role_channel_access_for_kind(
    is_everyone: bool,
    role_perms: Permissions,
    everyone_perms: Permissions,
    everyone_ow: Option<(Permissions, Permissions)>,
    role_ow: Option<(Permissions, Permissions)>,
    channel_kind: ChannelType,
) -> ChannelRoleAccessDto {
    let is_stage = channel_kind == ChannelType::Stage;
    let is_voice_like = matches!(channel_kind, ChannelType::Voice | ChannelType::Stage);
    let explicit_ow = if is_everyone { everyone_ow } else { role_ow };
    let (has_explicit_overwrite, overwrite_allow, overwrite_deny) = match explicit_ow {
        Some((allow, deny)) => (
            !(allow.is_empty() && deny.is_empty()),
            allow.bits().to_string(),
            deny.bits().to_string(),
        ),
        None => (false, "0".to_string(), "0".to_string()),
    };

    let base_perms = if is_everyone {
        everyone_perms
    } else {
        everyone_perms | role_perms
    };
    if base_perms.administrator() {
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

    let mut effective = base_perms;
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
            effective_permissions: "0".to_string(),
        };
    }

    if !effective.contains(Permissions::SEND_MESSAGES) {
        effective.remove(SEND_MESSAGES_DEPENDENT_PERMISSIONS);
    }
    let can_connect = effective.contains(Permissions::CONNECT);
    if is_voice_like && !can_connect {
        effective.remove(CONNECT_DEPENDENT_PERMISSIONS);
    }

    let can_send = effective.contains(Permissions::SEND_MESSAGES);
    let can_read_history = effective.contains(Permissions::READ_MESSAGE_HISTORY);
    let can_react = effective.contains(Permissions::ADD_REACTIONS);
    let can_speak = can_connect && effective.contains(Permissions::SPEAK);
    let can_request_to_speak = can_connect && effective.contains(Permissions::REQUEST_TO_SPEAK);
    let can_manage = effective.contains(Permissions::MANAGE_CHANNELS)
        || effective.contains(Permissions::MANAGE_MESSAGES)
        || effective.contains(Permissions::MANAGE_ROLES);

    let level = if is_stage {
        if can_connect && (can_speak || can_request_to_speak) {
            "read_write"
        } else {
            "read_only"
        }
    } else if is_voice_like {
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
    pub permission_count: usize,
    pub permission_groups: Vec<RolePermGroupSummaryDto>,
    pub dangerous_perms: Vec<String>,
    pub channel_overwrite_count: usize,
    pub bot_usages: Vec<RoleBotUsageDto>,
    pub managed_source: Option<String>,
    pub editable_by_bot: bool,
    pub editable_by_actor: bool,
    pub edit_blocked_reason: Option<String>,
    pub deletable: bool,
    pub delete_blocked_reason: Option<String>,
    pub cloneable: bool,
    pub clone_blocked_reason: Option<String>,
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
    pub actor_can_manage_roles: bool,
    pub actor_is_discord_admin: bool,
    pub actor_is_guild_owner: bool,
    pub actor_is_unrestricted: bool,
    pub actor_effective_permissions: String,
    pub bot_effective_permissions: String,
    pub grantable_permissions: String,
    pub role_limit_max: usize,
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
    if updates.len() > MAX_DISCORD_GUILD_ROLES {
        return Err("At most 250 role positions can be updated in a single request.");
    }
    if bot_top_rank.0 <= 1 {
        return Err(
            "The bot's highest role is currently tied at position #1. Drag the bot's role above managed roles once in Discord Server Settings → Roles to unlock reordering.",
        );
    }
    if let Some(actor_rank) = actor_top_rank
        && actor_rank.0 <= 1
    {
        return Err(
            "Your highest role is currently tied at position #1. Ask a higher-ranked admin to drag your highest role above managed roles in Discord Server Settings → Roles to unlock reordering.",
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
    let allow = Permissions::from_bits(allow_bits)
        .ok_or("Allow permissions contain unknown or unsupported Discord permission bits.")?;
    let deny = Permissions::from_bits(deny_bits)
        .ok_or("Deny permissions contain unknown or unsupported Discord permission bits.")?;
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

pub(super) fn compute_live_member_channel_permissions(
    guild_owner_id: UserId,
    everyone_role_id: RoleId,
    everyone_perms: Permissions,
    roles_map: &HashMap<RoleId, serenity::model::guild::Role>,
    member_uid: UserId,
    member_role_ids: &[RoleId],
    overwrites: &[PermissionOverwrite],
) -> Permissions {
    if member_uid == guild_owner_id {
        return Permissions::all();
    }
    let mut perms = everyone_perms;
    for rid in member_role_ids {
        if let Some(r) = roles_map.get(rid) {
            perms |= r.permissions;
        }
    }
    if perms.administrator() {
        return Permissions::all();
    }
    if let Some(ow) = overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(everyone_role_id))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }
    let mut role_allow = Permissions::empty();
    let mut role_deny = Permissions::empty();
    for ow in overwrites {
        if let PermissionOverwriteType::Role(rid) = ow.kind
            && rid != everyone_role_id
            && member_role_ids.contains(&rid)
        {
            role_allow |= ow.allow;
            role_deny |= ow.deny;
        }
    }
    perms.remove(role_deny);
    perms.insert(role_allow);
    if let Some(ow) = overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Member(member_uid))
    {
        perms.remove(ow.deny);
        perms.insert(ow.allow);
    }
    perms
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
    let Some(gid) = staff.guild_id_u64 else {
        return Json(offline_matrix_response(None, actor_can_edit));
    };

    let Some(handle) = state.discord_handle().await else {
        return Json(offline_matrix_response(Some(gid), actor_can_edit));
    };

    let gcfg = state.guild_config(gid).await;
    let splatted_role_id_u64 = gcfg.tomato_splatted_role_id;

    let bot_uid = handle.cache.current_user().id;
    let is_local_bypass =
        staff.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid = parse_actor_uid(&staff);
    let actor_is_bot_owner = actor_uid.is_some_and(|uid| state.config.bot_owner_ids.contains(&uid));

    // Copy lightweight snapshots out of Serenity's guild DashMap read guard BEFORE running
    // O(M * R^2) pairwise overlap counts, sorting, or `audit_roles_and_permissions`.
    struct MatrixChannelSnapshot {
        id: ChannelId,
        name: String,
        kind: ChannelType,
        position: u16,
        parent_id: Option<ChannelId>,
        nsfw: bool,
        overwrites: Vec<PermissionOverwrite>,
    }

    struct MatrixGuildSnapshot {
        guild_name: String,
        guild_owner_id: UserId,
        cached_hidden_channel_count: usize,
        used_live_channels: bool,
        roles_map: HashMap<RoleId, serenity::model::guild::Role>,
        has_cached_bot_member: bool,
        cached_bot_role_ids: Vec<RoleId>,
        actor_role_ids: Option<Vec<RoleId>>,
        total_cached_members: usize,
        member_roles: Vec<(bool, Vec<RoleId>)>,
        channels: Vec<MatrixChannelSnapshot>,
    }

    // Fetch live channels, roles, bot member, actor member (when non-owner/non-bypass), and all 15
    // bot-config role-usage sources concurrently so capability flags, overwrites, and badges are never stale.
    let guild_id = GuildId::new(gid);
    let (
        usage_snapshot,
        live_channels_res,
        live_roles_res,
        live_bot_member_res,
        live_actor_member_res,
    ) = tokio::join!(
        collect_guild_role_usage_snapshot(&state.pool, &gcfg, &state.config, gid),
        guild_id.channels(&handle.http),
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        async {
            if is_local_bypass || actor_is_bot_owner {
                return None;
            }
            match actor_uid {
                Some(uid) => Some(guild_id.member(&handle.http, UserId::new(uid)).await),
                None => None,
            }
        },
    );
    let supporter_role_id_u64 = usage_snapshot.supporter_role_id;
    let reward_levels_by_role = usage_snapshot.reward_levels_by_role;
    let bot_usages_by_role = usage_snapshot.usages;
    let live_channels_opt: Option<Vec<MatrixChannelSnapshot>> = live_channels_res.ok().map(|chs| {
        chs.into_iter()
            .filter(|ch| {
                !matches!(
                    ch.base.kind,
                    ChannelType::PublicThread
                        | ChannelType::PrivateThread
                        | ChannelType::NewsThread
                )
            })
            .map(|ch| MatrixChannelSnapshot {
                id: ch.id,
                name: ch.base.name.to_string(),
                kind: ch.base.kind,
                position: ch.position,
                parent_id: ch.parent_id,
                nsfw: ch.nsfw,
                overwrites: ch.permission_overwrites.to_vec(),
            })
            .collect()
    });
    let live_roles_map: Option<HashMap<RoleId, serenity::model::guild::Role>> = live_roles_res
        .ok()
        .map(|roles| roles.into_iter().map(|r| (r.id, r)).collect());
    let live_bot_member = live_bot_member_res.ok();

    let snapshot = handle.cache.guild(guild_id).map(|guild| {
        let roles_map: HashMap<RoleId, serenity::model::guild::Role> = match live_roles_map {
            Some(map) => map,
            None => guild.roles.iter().map(|r| (r.id, r.clone())).collect(),
        };
        let cached_bot_member = guild.members.get(&bot_uid);
        let has_cached_bot_member = cached_bot_member.is_some();
        let cached_bot_role_ids: Vec<RoleId> = cached_bot_member
            .map(|bm| bm.roles.iter().copied().collect())
            .unwrap_or_default();
        let actor_role_ids = actor_uid
            .and_then(|uid| guild.members.get(&UserId::new(uid)))
            .map(|m| m.roles.iter().copied().collect());
        let total_cached_members = guild.members.len();
        let member_roles: Vec<(bool, Vec<RoleId>)> = guild
            .members
            .iter()
            .map(|m| (m.user.bot(), m.roles.iter().copied().collect()))
            .collect();
        let (channels, used_live_channels) = match live_channels_opt {
            Some(live_chs) => (live_chs, true),
            None => (
                guild
                    .viewable_channels
                    .iter()
                    .map(|ch| MatrixChannelSnapshot {
                        id: ch.id,
                        name: ch.base.name.to_string(),
                        kind: ch.base.kind,
                        position: ch.position,
                        parent_id: ch.parent_id,
                        nsfw: ch.nsfw,
                        overwrites: ch.permission_overwrites.to_vec(),
                    })
                    .collect(),
                false,
            ),
        };

        MatrixGuildSnapshot {
            guild_name: guild.name.to_string(),
            guild_owner_id: guild.owner_id,
            cached_hidden_channel_count: guild.obfuscated_channels.len(),
            used_live_channels,
            roles_map,
            has_cached_bot_member,
            cached_bot_role_ids,
            actor_role_ids,
            total_cached_members,
            member_roles,
            channels,
        }
    });

    let Some(snapshot) = snapshot else {
        return Json(offline_matrix_response(Some(gid), actor_can_edit));
    };

    let MatrixGuildSnapshot {
        guild_name,
        guild_owner_id,
        cached_hidden_channel_count,
        used_live_channels,
        roles_map,
        has_cached_bot_member,
        cached_bot_role_ids,
        actor_role_ids,
        total_cached_members,
        member_roles,
        channels,
    } = snapshot;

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

    let bot_role_ids: Vec<RoleId> = match &live_bot_member {
        Some(bm) => bm.roles.iter().copied().collect(),
        None => cached_bot_role_ids,
    };
    let mut bot_perms = everyone_perms;
    for rid in &bot_role_ids {
        if let Some(r) = roles_map.get(rid) {
            bot_perms |= r.permissions;
        }
    }
    if bot_uid == guild_owner_id || bot_perms.administrator() {
        bot_perms = Permissions::all();
    }
    let bot_is_admin = bot_perms.administrator();
    let bot_can_manage_roles = bot_is_admin || bot_perms.contains(Permissions::MANAGE_ROLES);
    let bot_can_manage_channels = bot_is_admin || bot_perms.contains(Permissions::MANAGE_CHANNELS);
    let bot_top = top_rank_of(&bot_role_ids);
    let bot_top_role_id = bot_top.map(|(_, _, rid)| rid);
    let bot_top_rank = bot_top.map(|(pos, rev, _)| (pos, rev));
    let bot_role_set: HashSet<RoleId> = bot_role_ids.iter().copied().collect();

    let actor_role_ids_effective: Option<Vec<RoleId>> = match &live_actor_member_res {
        Some(Ok(am)) => Some(am.roles.iter().copied().collect()),
        Some(Err(serenity::Error::Http(err)))
            if matches!(
                err.status_code(),
                Some(serenity::http::StatusCode::NOT_FOUND | serenity::http::StatusCode::FORBIDDEN)
            ) =>
        {
            // Actor is confirmed absent or forbidden in this Discord server — fail closed (never fall back to stale cache).
            None
        }
        Some(Err(_)) | None => actor_role_ids,
    };
    let actor_is_guild_owner = actor_uid.is_some_and(|uid| UserId::new(uid) == guild_owner_id);
    let (actor_raw_perms, raw_actor_top_rank) = match actor_role_ids_effective.as_deref() {
        Some(ids) => {
            let mut perms = everyone_perms;
            for rid in ids {
                if let Some(r) = roles_map.get(rid) {
                    perms |= r.permissions;
                }
            }
            let top = top_rank_of(ids).map(|(pos, rev, _)| (pos, rev));
            (Some(perms), top)
        }
        None => (None, None),
    };
    let actor_access = evaluate_actor_role_access(
        is_local_bypass,
        actor_is_bot_owner,
        actor_is_guild_owner,
        actor_raw_perms,
        raw_actor_top_rank,
    );
    let actor_unrestricted = actor_access.actor_unrestricted;
    let actor_top_rank = actor_access.actor_top_rank;
    let actor_can_manage_roles = actor_can_edit && actor_access.actor_can_manage_roles;
    let grantable_perms = if actor_can_manage_roles && bot_can_manage_roles {
        actor_access.actor_effective_permissions & bot_perms
    } else {
        Permissions::empty()
    };

    // Count cached members per role, pairwise overlaps (using u64 keys first to avoid O(M*R^2)
    // String clones), and real multi-role stacks completely outside the Serenity cache guard.
    let mut role_member_counts: HashMap<RoleId, usize> = HashMap::new();
    let mut role_pair_counts_u64: HashMap<(u64, u64), usize> = HashMap::new();
    let mut member_role_sets: Vec<Vec<String>> = Vec::new();
    for (is_bot, roles) in &member_roles {
        for rid in roles {
            *role_member_counts.entry(*rid).or_insert(0) += 1;
        }
        if !*is_bot && roles.len() >= 2 {
            let mut ids: Vec<u64> = roles
                .iter()
                .filter(|rid| **rid != everyone_role_id)
                .map(|rid| rid.get())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            if ids.len() >= 2 {
                for i in 0..ids.len() {
                    for j in (i + 1)..ids.len() {
                        *role_pair_counts_u64.entry((ids[i], ids[j])).or_insert(0) += 1;
                    }
                }
                let mut str_ids: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
                str_ids.sort();
                member_role_sets.push(str_ids);
            }
        }
    }
    let role_pair_counts: HashMap<(String, String), usize> = role_pair_counts_u64
        .into_iter()
        .map(|((a, b), count)| {
            let sa = a.to_string();
            let sb = b.to_string();
            let pair = if sa <= sb { (sa, sb) } else { (sb, sa) };
            (pair, count)
        })
        .collect();

    // Order roles from highest priority down to @everyone.
    let mut sorted_roles: Vec<_> = roles_map.values().collect();
    sorted_roles.sort_by_key(|r| Reverse((r.position, Reverse(r.id.get()))));

    // Partition live channels by bot visibility so `hidden_channel_count` stays accurate even when
    // channels came from live REST rather than `guild.viewable_channels`.
    let has_bot_member = live_bot_member.is_some() || has_cached_bot_member;
    let (channels, bot_hidden_channel_count) = if used_live_channels {
        if bot_is_admin {
            (channels, 0usize)
        } else if has_bot_member {
            let mut bot_visible = Vec::with_capacity(channels.len());
            let mut bot_hidden = 0usize;
            for ch in channels {
                let perms = compute_live_member_channel_permissions(
                    guild_owner_id,
                    everyone_role_id,
                    everyone_perms,
                    &roles_map,
                    bot_uid,
                    &bot_role_ids,
                    &ch.overwrites,
                );
                if perms.administrator() || perms.contains(Permissions::VIEW_CHANNEL) {
                    bot_visible.push(ch);
                } else {
                    bot_hidden += 1;
                }
            }
            (bot_visible, bot_hidden)
        } else {
            (channels, cached_hidden_channel_count)
        }
    } else {
        (channels, cached_hidden_channel_count)
    };

    // [STUDIO-03] Filter channels strictly to those the requesting staff actor can view in Discord
    // unless the actor is Owner, Bot Owner, local bypass, or live Discord Administrator.
    let actor_sees_all_channels = actor_unrestricted || actor_access.actor_is_discord_admin;
    let (channels, actor_hidden_channel_count) = if actor_sees_all_channels {
        (channels, 0usize)
    } else {
        let mut visible = Vec::with_capacity(channels.len());
        let mut hidden = 0usize;
        for ch in channels {
            let can_view = match (actor_uid, actor_role_ids_effective.as_deref()) {
                (Some(uid), Some(a_roles)) => {
                    let perms = compute_live_member_channel_permissions(
                        guild_owner_id,
                        everyone_role_id,
                        everyone_perms,
                        &roles_map,
                        UserId::new(uid),
                        a_roles,
                        &ch.overwrites,
                    );
                    perms.administrator() || perms.contains(Permissions::VIEW_CHANNEL)
                }
                _ => false,
            };
            if can_view {
                visible.push(ch);
            } else {
                hidden += 1;
            }
        }
        (visible, hidden)
    };
    let hidden_channel_count = bot_hidden_channel_count.saturating_add(actor_hidden_channel_count);

    // Order channels by category & Discord position.
    let channels_by_id: HashMap<ChannelId, &MatrixChannelSnapshot> =
        channels.iter().map(|ch| (ch.id, ch)).collect();
    let mut category_pos: HashMap<ChannelId, (u16, u64)> = HashMap::new();
    for ch in &channels {
        if ch.kind == ChannelType::Category {
            category_pos.insert(ch.id, (ch.position, ch.id.get()));
        }
    }
    let mut sorted_channels: Vec<&MatrixChannelSnapshot> = channels.iter().collect();
    sorted_channels.sort_by_key(|ch| {
        let is_category = ch.kind == ChannelType::Category;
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
            channel_kind_sort_group(ch.kind),
            ch.position,
            ch.id.get(),
        )
    });

    let mut viewable_counts: HashMap<RoleId, usize> = HashMap::new();
    let mut writable_counts: HashMap<RoleId, usize> = HashMap::new();
    let mut channel_overwrite_counts: HashMap<RoleId, usize> = HashMap::new();

    let mut channels_out = Vec::with_capacity(sorted_channels.len());
    for ch in &sorted_channels {
        let parent_ch = ch
            .parent_id
            .and_then(|pid| channels_by_id.get(&pid).copied());
        let parent_name = parent_ch.map(|p| p.name.clone());
        let synced_with_parent = parent_ch.map(|p| overwrites_match(&ch.overwrites, &p.overwrites));

        let bot_can_manage = bot_is_admin
            || (has_bot_member && {
                let perms = compute_live_member_channel_permissions(
                    guild_owner_id,
                    everyone_role_id,
                    everyone_perms,
                    &roles_map,
                    bot_uid,
                    &bot_role_ids,
                    &ch.overwrites,
                );
                perms.administrator()
                    || (perms.contains(Permissions::VIEW_CHANNEL)
                        && perms.contains(Permissions::MANAGE_ROLES))
            });

        let mut role_overwrites: HashMap<RoleId, (Permissions, Permissions)> = HashMap::new();
        let mut member_overwrite_count = 0usize;
        for ow in &ch.overwrites {
            match ow.kind {
                PermissionOverwriteType::Role(rid) => {
                    role_overwrites.insert(rid, (ow.allow, ow.deny));
                    if !(ow.allow.is_empty() && ow.deny.is_empty()) {
                        *channel_overwrite_counts.entry(rid).or_insert(0) += 1;
                    }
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
            let cell = compute_role_channel_access_for_kind(
                is_everyone,
                role.permissions,
                everyone_perms,
                everyone_ow,
                role_ow,
                ch.kind,
            );
            if ch.kind != ChannelType::Category {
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
            name: ch.name.clone(),
            kind: channel_kind_label(ch.kind).to_string(),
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
            &gcfg,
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
                || gcfg.flag_moderator_role_ids.contains(&rid)
                || gcfg.welcome_wagon_role_id == Some(rid);
            let is_onboarding = gcfg.approval_member_role_id == Some(rid)
                || gcfg.approval_unapproved_role_id == Some(rid)
                || gcfg.welcome_new_in_town_role_id == Some(rid);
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

    let bot_capacity = analyze_role_order_capacity_with_ceiling(
        gid,
        &order_infos,
        bot_top_rank,
        ActorCeiling::Owner,
    );
    let actor_ceiling = if actor_unrestricted {
        ActorCeiling::Owner
    } else {
        actor_top_rank.map_or(ActorCeiling::None, ActorCeiling::Rank)
    };
    let actor_capacity =
        analyze_role_order_capacity_with_ceiling(gid, &order_infos, bot_top_rank, actor_ceiling);
    let effective_ceiling_pos = actor_capacity.ceiling_pos;
    let manageable_infos: Vec<RoleOrderInfo> = order_infos
        .iter()
        .filter(|r| actor_capacity.manageable_role_ids.contains(&r.id))
        .cloned()
        .collect();
    let recommended_role_order: Vec<String> = compute_recommended_manageable_order(
        &manageable_infos,
        &gcfg,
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
    let actor_top_name_for_msg = actor_role_ids_effective
        .as_deref()
        .and_then(top_rank_of)
        .and_then(|(_, _, rid)| roles_map.get(&rid))
        .map(|r| format!("@{}", r.name))
        .unwrap_or_else(|| "your highest Discord role".to_string());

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
            if gcfg.flag_moderator_role_ids.contains(&rid) {
                badges.push("Flag Mod".to_string());
            }
            if gcfg.welcome_wagon_role_id == Some(rid) {
                badges.push("Welcome Wagon".to_string());
            }
            if gcfg.approval_member_role_id == Some(rid) {
                badges.push("Member Role".to_string());
            }
            if gcfg.approval_unapproved_role_id == Some(rid) {
                badges.push("Waiting Room".to_string());
            }
            if gcfg.welcome_new_in_town_role_id == Some(rid) {
                badges.push("New In Town".to_string());
            }
            if let Some(levels) = reward_levels_by_role.get(&rid) {
                for lvl in levels {
                    badges.push(format!("Level {lvl} Reward"));
                }
            }

            let role_rank = (role.position, Reverse(rid));
            let editable_by_bot =
                bot_can_manage_roles && (is_everyone || bot_top_rank.is_some_and(|b| b > role_rank));
            let editable_by_actor = actor_can_manage_roles
                && (is_everyone
                    || actor_unrestricted
                    || actor_top_rank.is_some_and(|a| a > role_rank));
            let edit_blocked_reason = if !actor_can_edit {
                Some("Admin permissions required to edit roles.".to_string())
            } else if !actor_access.actor_can_manage_roles {
                Some("Your Discord account needs Manage Roles or Administrator in this server.".to_string())
            } else if !bot_can_manage_roles {
                Some("Grant Manage Roles to the bot in Discord first.".to_string())
            } else if !is_everyone && bot_top_rank.is_none_or(|b| b <= role_rank) {
                Some("At or above the bot's highest role.".to_string())
            } else if !is_everyone && !actor_unrestricted && actor_top_rank.is_none_or(|a| a <= role_rank) {
                Some("At or above your highest Discord role.".to_string())
            } else {
                None
            };
            let deletable = !is_everyone && !role.managed() && editable_by_bot && editable_by_actor;
            let delete_blocked_reason = if is_everyone {
                Some("@everyone cannot be deleted.".to_string())
            } else if role.managed() {
                Some("Managed integration or booster roles are controlled by Discord.".to_string())
            } else {
                edit_blocked_reason.clone()
            };
            let cloneable = !is_everyone
                && actor_can_manage_roles
                && bot_can_manage_roles
                && bot_perms.contains(role.permissions)
                && actor_access
                    .actor_effective_permissions
                    .contains(role.permissions);
            let clone_blocked_reason = if is_everyone {
                Some("@everyone cannot be cloned.".to_string())
            } else if !actor_can_edit {
                Some("Admin permissions required to clone roles.".to_string())
            } else if !actor_access.actor_can_manage_roles {
                Some("Your Discord account needs Manage Roles or Administrator in this server.".to_string())
            } else if !bot_can_manage_roles {
                Some("Grant Manage Roles to the bot in Discord first.".to_string())
            } else if !bot_perms.contains(role.permissions) {
                Some("Role holds permissions outside the bot's permission ceiling.".to_string())
            } else if !actor_access
                .actor_effective_permissions
                .contains(role.permissions)
            {
                Some("Role holds permissions your Discord account does not have.".to_string())
            } else {
                None
            };
            let reorder_blocked_reason = if is_everyone {
                Some("@everyone always stays at the bottom".to_string())
            } else if !actor_can_edit {
                Some("Admin permissions required to reorder roles".to_string())
            } else if !actor_access.actor_can_manage_roles {
                Some(
                    "Your Discord account needs Manage Roles or Administrator in this server"
                        .to_string(),
                )
            } else if !bot_can_manage_roles {
                Some("Grant Manage Roles to the bot in Discord first".to_string())
            } else if bot_top_rank.is_none_or(|b| b <= role_rank) {
                Some("At or above the bot's highest role".to_string())
            } else if !actor_unrestricted && actor_top_rank.is_none_or(|a| a <= role_rank) {
                Some("At or above your highest Discord role".to_string())
            } else if bot_capacity.ceiling_pos.is_none_or(|p| p <= 1) {
                Some(format!(
                    "{bot_top_name_for_msg} is tied at position #1 — drag it above managed roles once in Discord Server Settings → Roles to unlock reordering"
                ))
            } else if effective_ceiling_pos.is_none_or(|p| p <= 1) {
                Some(format!(
                    "{actor_top_name_for_msg} is tied at position #1 — ask a higher-ranked admin to drag your highest role above managed roles in Discord Server Settings → Roles to unlock reordering"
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
                permission_count: role.permissions.bits().count_ones() as usize,
                permission_groups: summarize_permission_groups(role.permissions),
                dangerous_perms: extract_dangerous_perms(role.permissions),
                channel_overwrite_count: channel_overwrite_counts
                    .get(&role.id)
                    .copied()
                    .unwrap_or(0),
                bot_usages: bot_usages_by_role.get(&rid).cloned().unwrap_or_default(),
                managed_source: classify_managed_source(role),
                editable_by_bot,
                editable_by_actor,
                edit_blocked_reason,
                deletable,
                delete_blocked_reason,
                cloneable,
                clone_blocked_reason,
            }
        })
        .collect();

    let bot_top_role_id_str = bot_top_role_id.map(|r| r.get().to_string());
    let bot_top_pos_opt = bot_top.map(|(pos, _, _)| pos);
    let splatted_role_id_str = splatted_role_id_u64.map(|id| id.to_string());
    let waiting_room_role_id_str = gcfg.approval_unapproved_role_id.map(|id| id.to_string());
    let waiting_room_channel_id_str = gcfg
        .approval_waiting_room_channel_id
        .filter(|cid| channels_by_id.contains_key(&ChannelId::new(*cid)))
        .map(|id| id.to_string());
    let member_role_id_str = gcfg.approval_member_role_id.map(|id| id.to_string());

    let mut sensitive_channel_ids = Vec::new();
    if let Some(cid) = gcfg
        .mod_log_channel_id
        .filter(|cid| channels_by_id.contains_key(&ChannelId::new(*cid)))
    {
        sensitive_channel_ids.push((cid.to_string(), "Mod Log channel".to_string()));
    }
    if let Some(cid) = gcfg
        .flag_alert_channel_id
        .filter(|cid| channels_by_id.contains_key(&ChannelId::new(*cid)))
    {
        sensitive_channel_ids.push((cid.to_string(), "Flag Alert channel".to_string()));
    }
    if let Some(cid) = gcfg
        .welcome_wagon_report_channel_id
        .filter(|cid| channels_by_id.contains_key(&ChannelId::new(*cid)))
    {
        sensitive_channel_ids.push((cid.to_string(), "Welcome Wagon Report channel".to_string()));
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

    Json(RoleMatrixResponse {
        bot_connected: true,
        guild_id: Some(gid.to_string()),
        guild_name: Some(guild_name),
        bot_top_role_id: bot_top_role_id_str,
        bot_top_position: bot_top_pos_opt,
        bot_is_admin,
        bot_can_manage_roles,
        bot_can_manage_channels,
        actor_can_edit,
        actor_top_position: actor_top_rank.map(|(pos, _)| pos),
        actor_can_manage_roles,
        actor_is_discord_admin: actor_access.actor_is_discord_admin,
        actor_is_guild_owner: actor_access.actor_is_guild_owner,
        actor_is_unrestricted: actor_unrestricted,
        actor_effective_permissions: actor_access.actor_effective_permissions.bits().to_string(),
        bot_effective_permissions: bot_perms.bits().to_string(),
        grantable_permissions: grantable_perms.bits().to_string(),
        role_limit_max: MAX_DISCORD_GUILD_ROLES,
        splatted_role_id: splatted_role_id_str,
        recommended_splatted_position,
        has_tied_positions: !bot_capacity.tied_position_groups.is_empty(),
        bot_ceiling_compressed: bot_capacity.bot_ceiling_compressed,
        available_manageable_slots: actor_capacity.available_slot_count,
        manageable_role_count: actor_capacity.manageable_role_ids.len(),
        recommended_role_order,
        hidden_channel_count,
        roles: roles_out,
        channels: channels_out,
        conflicts,
        role_combos,
    })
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
        actor_can_manage_roles: false,
        actor_is_discord_admin: false,
        actor_is_guild_owner: false,
        actor_is_unrestricted: false,
        actor_effective_permissions: "0".to_string(),
        bot_effective_permissions: "0".to_string(),
        grantable_permissions: "0".to_string(),
        role_limit_max: MAX_DISCORD_GUILD_ROLES,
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
    let gid = actor.require_guild_id()?;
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
    let is_local_bypass =
        actor.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid = parse_actor_uid(&actor);
    let is_bot_owner = actor_uid.is_some_and(|uid| state.config.bot_owner_ids.contains(&uid));

    let (guild_owner_id, cached_bot_roles) = handle
        .cache
        .guild(guild_id)
        .map(|g| {
            let b_roles: Vec<RoleId> = g
                .members
                .get(&bot_uid)
                .map(|bm| bm.roles.iter().copied().collect())
                .unwrap_or_default();
            (g.owner_id, b_roles)
        })
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild metadata is still syncing. Try again in a moment.",
            )
        })?;

    let is_guild_owner = actor_uid.is_some_and(|uid| UserId::new(uid) == guild_owner_id);
    let actor_is_privileged_owner = is_local_bypass || is_bot_owner || is_guild_owner;
    if !actor_is_privileged_owner && actor_uid.is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Could not verify your Discord identity to reorder roles.",
        ));
    }

    let (live_roles_res, live_bot_member_res, live_actor_member_res) = tokio::join!(
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        async {
            if actor_is_privileged_owner {
                None
            } else {
                let uid = actor_uid?;
                Some(guild_id.member(&handle.http, UserId::new(uid)).await)
            }
        },
    );
    let live_roles = live_roles_res.map_err(|err| {
        warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles before reordering");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Couldn't load live roles from Discord. Please try again.",
        )
    })?;
    let live_bot_member = live_bot_member_res.ok();

    let actor_role_ids: Option<Vec<RoleId>> = if actor_is_privileged_owner {
        None
    } else {
        match live_actor_member_res {
            Some(Ok(member)) => Some(member.roles.iter().copied().collect()),
            Some(Err(serenity::Error::Http(ref err)))
                if matches!(
                    err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                    )
                ) =>
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Could not verify your live Discord membership in this server.",
                ));
            }
            Some(Err(err)) => {
                warn!(
                    guild_id = gid,
                    actor_uid = ?actor_uid,
                    error = %err,
                    "Failed to fetch live acting member before reordering roles"
                );
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not verify your live Discord permissions right now. Please try again.",
                ));
            }
            None => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Could not verify your Discord identity to reorder roles.",
                ));
            }
        }
    };

    let bot_role_ids: Vec<RoleId> = match live_bot_member {
        Some(bm) => bm.roles.iter().copied().collect(),
        None => cached_bot_roles,
    };
    let everyone_perms = live_roles
        .get(&RoleId::new(gid))
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);
    let (actor_raw_perms, raw_actor_top_rank) = match actor_role_ids.as_deref() {
        Some(ids) => {
            let mut perms = everyone_perms;
            let mut top_rank: Option<(i16, Reverse<u64>)> = None;
            for rid in ids {
                if let Some(r) = live_roles.get(rid) {
                    perms |= r.permissions;
                    let rank = (r.position, Reverse(r.id.get()));
                    if top_rank.is_none_or(|cur| rank > cur) {
                        top_rank = Some(rank);
                    }
                }
            }
            (Some(perms), top_rank)
        }
        None => (None, None),
    };
    let actor_access = evaluate_actor_role_access(
        is_local_bypass,
        is_bot_owner,
        is_guild_owner,
        actor_raw_perms,
        raw_actor_top_rank,
    );
    if !actor_access.actor_can_manage_roles {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Your Discord account needs Manage Roles or Administrator in this server to reorder roles.",
        ));
    }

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
    let actor_top_rank = if actor_access.actor_unrestricted {
        None
    } else {
        Some(actor_access.actor_top_rank.ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "Could not verify your Discord roles right now.",
            )
        })?)
    };

    validate_role_position_updates(
        gid,
        &parsed_updates,
        &roles_by_id,
        bot_top_rank,
        actor_top_rank,
    )
    .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Role priorities updated from Staff Dashboard by {}.",
            actor.username
        ),
        512,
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
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "role_priority_updated",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record role_priority_updated audit log");
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Roles,
            "roles.positions_reordered",
            &detail,
        )
        .target(
            db::admin_audit::AuditTargetType::Guild,
            gid,
            "Role Hierarchy",
        )
        .details(serde_json::json!({ "updated_count": updated_count })),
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
    let gid = actor.require_guild_id()?;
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
        verify_channel_overwrite_access(&state, gid, &actor, channel_id, role_id, allow, deny)
            .await?;

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Channel permissions updated from Staff Dashboard by {}.",
            actor.username
        ),
        512,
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
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_permissions_updated",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(
            guild_id = gid,
            channel_id = channel_id.get(),
            error = %err,
            "Failed to record channel_permissions_updated audit log"
        );
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Roles,
            if deleted {
                "roles.channel_overwrite_deleted"
            } else {
                "roles.channel_overwrite_updated"
            },
            &detail,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            channel_id.get(),
            format!("#{channel_name}"),
        )
        .details(serde_json::json!({
            "role_id": role_id.get().to_string(),
            "role_name": role_name,
            "allow_bits": allow.bits().to_string(),
            "deny_bits": deny.bits().to_string(),
            "deleted": deleted,
        })),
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
    let gid = actor.require_guild_id()?;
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

    let (handle, channel_name, role_name) = verify_channel_overwrite_access(
        &state,
        gid,
        &actor,
        channel_id,
        role_id,
        Permissions::empty(),
        Permissions::empty(),
    )
    .await?;

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Channel overwrite reset to inherit from Staff Dashboard by {}.",
            actor.username
        ),
        512,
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
    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "channel_permissions_updated",
        None,
        Some(channel_id.get()),
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(
            guild_id = gid,
            channel_id = channel_id.get(),
            error = %err,
            "Failed to record channel_permissions_updated audit log"
        );
    }
    db::admin_audit::record(
        &state.pool,
        super::audit_log::staff_audit_entry(
            &actor,
            gid,
            db::admin_audit::AuditCategory::Roles,
            "roles.channel_overwrite_deleted",
            &detail,
        )
        .target(
            db::admin_audit::AuditTargetType::Channel,
            channel_id.get(),
            format!("#{channel_name}"),
        )
        .details(serde_json::json!({
            "role_id": role_id.get().to_string(),
            "role_name": role_name,
        })),
    )
    .await;

    Ok(Json(UpdateChannelOverwriteResponse {
        ok: true,
        channel_id: channel_id.get().to_string(),
        role_id: role_id.get().to_string(),
        deleted: true,
    }))
}

/// Symmetric XOR diff of all permission bits added, removed, or modified across both `allow`
/// and `deny` on a single channel overwrite (matching Discord's overwrite permission ceiling).
fn compute_single_overwrite_diff_bits(
    existing_allow: Permissions,
    existing_deny: Permissions,
    target_allow: Permissions,
    target_deny: Permissions,
) -> Permissions {
    (existing_allow ^ target_allow) | (existing_deny ^ target_deny)
}

/// Pure actor-level RBAC check for editing/deleting a channel role permission overwrite.
/// Prevents confused-deputy privilege escalation where a `MANAGE_GUILD` dashboard admin asks the
/// bot to grant, deny, or clear permissions on channels/roles the actor could not modify
/// directly in Discord.
#[allow(clippy::too_many_arguments)]
fn evaluate_channel_overwrite_actor_access(
    actor_is_local_bypass: bool,
    actor_is_bot_owner: bool,
    actor_is_guild_owner: bool,
    actor_guild_perms: Option<Permissions>,
    actor_channel_perms: Option<Permissions>,
    actor_top_rank: Option<(i16, Reverse<u64>)>,
    target_role_rank: (i16, Reverse<u64>),
    existing_allow: Permissions,
    existing_deny: Permissions,
    target_allow: Permissions,
    target_deny: Permissions,
) -> Result<(), &'static str> {
    if actor_is_local_bypass || actor_is_bot_owner || actor_is_guild_owner {
        return Ok(());
    }

    let Some(guild_perms) = actor_guild_perms else {
        return Err("Could not verify your live Discord membership in this server.");
    };
    let Some(channel_perms) = actor_channel_perms else {
        return Err("Could not verify your live channel permissions in this server.");
    };

    if guild_perms.administrator() || channel_perms.administrator() {
        return Ok(());
    }

    if !channel_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_ROLES) {
        return Err(
            "You need Administrator or both View Channel and Manage Permissions in this channel to edit role overwrites.",
        );
    }

    if actor_top_rank.is_none_or(|top| top <= target_role_rank) {
        return Err(
            "You can only edit channel overwrites for roles ranked strictly below your highest Discord role.",
        );
    }

    let modified_bits = compute_single_overwrite_diff_bits(
        existing_allow,
        existing_deny,
        target_allow,
        target_deny,
    );
    if !modified_bits.is_empty() && !channel_perms.contains(modified_bits) {
        return Err(
            "You cannot grant, deny, or clear channel permissions that you do not hold yourself in this channel.",
        );
    }

    Ok(())
}

async fn verify_channel_overwrite_access(
    state: &AppState,
    gid: u64,
    actor: &StaffSession,
    channel_id: ChannelId,
    role_id: RoleId,
    target_allow: Permissions,
    target_deny: Permissions,
) -> Result<(crate::state::DiscordHandle, String, String), ApiError> {
    let handle = state.discord_handle().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is currently offline. Reconnect to Discord before changing channel permissions.",
        )
    })?;
    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;
    let is_local_bypass =
        actor.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid = parse_actor_uid(actor);
    let actor_is_bot_owner = actor_uid.is_some_and(|uid| state.config.bot_owner_ids.contains(&uid));

    // Snapshot guild owner + cached bot/actor roles and fast-fail obvious RBAC violations before
    // hitting Discord REST, while always verifying live REST roles/channel/member below.
    let (guild_owner_id, cached_bot_roles, is_guild_owner) = handle
        .cache
        .guild(guild_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild metadata is still syncing. Try again in a moment.",
            )
        })
        .and_then(|guild| {
            let owner_id = guild.owner_id;
            let is_g_owner = actor_uid.is_some_and(|uid| UserId::new(uid) == owner_id);
            let privileged = is_local_bypass || actor_is_bot_owner || is_g_owner;

            if !privileged && actor_uid.is_none() {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Could not verify your Discord identity for channel permission changes.",
                ));
            }

            if !privileged
                && let (Some(ch), Some(role), Some(uid)) = (
                    guild.viewable_channels.get(&channel_id),
                    guild.roles.get(&role_id),
                    actor_uid,
                )
                && let Some(actor_member) = guild.members.get(&UserId::new(uid))
            {
                let (cached_ex_allow, cached_ex_deny) = ch
                    .permission_overwrites
                    .iter()
                    .find(|ow| ow.kind == PermissionOverwriteType::Role(role_id))
                    .map(|ow| (ow.allow, ow.deny))
                    .unwrap_or((Permissions::empty(), Permissions::empty()));
                let target_role_rank = (role.position, Reverse(role.id.get()));
                let actor_guild_perms = Some(guild.member_permissions(actor_member));
                let actor_channel_perms = Some(guild.user_permissions_in(ch, actor_member));
                let actor_top_rank = actor_member
                    .roles
                    .iter()
                    .filter_map(|rid| {
                        guild
                            .roles
                            .get(rid)
                            .map(|r| (r.position, Reverse(r.id.get())))
                    })
                    .max();
                evaluate_channel_overwrite_actor_access(
                    is_local_bypass,
                    actor_is_bot_owner,
                    is_g_owner,
                    actor_guild_perms,
                    actor_channel_perms,
                    actor_top_rank,
                    target_role_rank,
                    cached_ex_allow,
                    cached_ex_deny,
                    target_allow,
                    target_deny,
                )
                .map_err(|msg| ApiError::new(StatusCode::FORBIDDEN, msg))?;
            }

            let bot_roles: Vec<RoleId> = guild
                .members
                .get(&bot_uid)
                .map(|bm| bm.roles.iter().copied().collect())
                .unwrap_or_default();
            Ok((owner_id, bot_roles, is_g_owner))
        })?;

    let actor_is_privileged_owner = is_local_bypass || actor_is_bot_owner || is_guild_owner;

    // Fetch live Discord roles, live channel overwrites, live bot member, and (for non-owners)
    // live actor member concurrently so stale cache can never bypass DENY/cleared-overwrite ceilings.
    let (live_roles_res, live_channel_res, live_bot_member_res, live_actor_member_res) = tokio::join!(
        guild_id.roles(&handle.http),
        handle.http.get_channel(channel_id.widen()),
        guild_id.member(&handle.http, bot_uid),
        async {
            if actor_is_privileged_owner {
                None
            } else {
                let uid = actor_uid?;
                Some(guild_id.member(&handle.http, UserId::new(uid)).await)
            }
        },
    );

    let live_roles_vec = live_roles_res.map_err(|err| {
        warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles for overwrite check");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Could not load live roles from Discord. Please try again.",
        )
    })?;
    let live_roles_map: HashMap<RoleId, serenity::model::guild::Role> =
        live_roles_vec.into_iter().map(|r| (r.id, r)).collect();

    let live_channel = match live_channel_res {
        Ok(serenity::model::channel::Channel::GuildViewable(gc))
            if gc.base.guild_id == guild_id =>
        {
            gc
        }
        Ok(_) => {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Channel not found in this Discord server.",
            ));
        }
        Err(serenity::Error::Http(ref err))
            if err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "Channel not found in this Discord server.",
            ));
        }
        Err(err) => {
            warn!(
                guild_id = gid,
                channel_id = channel_id.get(),
                error = %err,
                "Failed to fetch live channel state for overwrite check"
            );
            return Err(ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Could not load live channel permissions from Discord. Please try again.",
            ));
        }
    };

    let live_role = live_roles_map.get(&role_id).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "Role not found in this Discord server.",
        )
    })?;
    let live_target_role_rank = (live_role.position, Reverse(live_role.id.get()));

    let (live_existing_allow, live_existing_deny) = live_channel
        .permission_overwrites
        .iter()
        .find(|ow| ow.kind == PermissionOverwriteType::Role(role_id))
        .map(|ow| (ow.allow, ow.deny))
        .unwrap_or((Permissions::empty(), Permissions::empty()));

    let everyone_role_id = RoleId::new(gid);
    let live_everyone_perms = live_roles_map
        .get(&everyone_role_id)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);

    if !actor_is_privileged_owner {
        let uid = actor_uid.ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "Could not verify your Discord identity for channel permission changes.",
            )
        })?;
        let actor_member = match live_actor_member_res {
            Some(Ok(m)) => m,
            Some(Err(serenity::Error::Http(ref err)))
                if matches!(
                    err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                    )
                ) =>
            {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Could not verify your live Discord membership in this server.",
                ));
            }
            Some(Err(err)) => {
                warn!(
                    guild_id = gid,
                    actor_uid = uid,
                    error = %err,
                    "Failed to fetch live actor member for channel overwrite check"
                );
                return Err(ApiError::new(
                    StatusCode::BAD_GATEWAY,
                    "Could not verify your live Discord permissions right now. Please try again.",
                ));
            }
            None => {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "Could not verify your Discord identity for channel permission changes.",
                ));
            }
        };

        let actor_role_ids: Vec<RoleId> = actor_member.roles.iter().copied().collect();
        let mut live_actor_guild_perms = live_everyone_perms;
        let mut live_actor_top_rank: Option<(i16, Reverse<u64>)> = None;
        for rid in &actor_role_ids {
            if let Some(r) = live_roles_map.get(rid) {
                live_actor_guild_perms |= r.permissions;
                let rank = (r.position, Reverse(r.id.get()));
                if live_actor_top_rank.is_none_or(|cur| rank > cur) {
                    live_actor_top_rank = Some(rank);
                }
            }
        }
        let live_actor_channel_perms = compute_live_member_channel_permissions(
            guild_owner_id,
            everyone_role_id,
            live_everyone_perms,
            &live_roles_map,
            UserId::new(uid),
            &actor_role_ids,
            &live_channel.permission_overwrites,
        );
        evaluate_channel_overwrite_actor_access(
            is_local_bypass,
            actor_is_bot_owner,
            is_guild_owner,
            Some(live_actor_guild_perms),
            Some(live_actor_channel_perms),
            live_actor_top_rank,
            live_target_role_rank,
            live_existing_allow,
            live_existing_deny,
            target_allow,
            target_deny,
        )
        .map_err(|msg| ApiError::new(StatusCode::FORBIDDEN, msg))?;
    }

    let live_bot_role_ids: Vec<RoleId> = match live_bot_member_res {
        Ok(bm) => bm.roles.iter().copied().collect(),
        Err(_) => cached_bot_roles,
    };
    let live_bot_channel_perms = compute_live_member_channel_permissions(
        guild_owner_id,
        everyone_role_id,
        live_everyone_perms,
        &live_roles_map,
        bot_uid,
        &live_bot_role_ids,
        &live_channel.permission_overwrites,
    );
    let modified_bits = compute_single_overwrite_diff_bits(
        live_existing_allow,
        live_existing_deny,
        target_allow,
        target_deny,
    );
    let bot_can_manage = live_bot_channel_perms.administrator()
        || (live_bot_channel_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_ROLES)
            && live_bot_channel_perms.contains(modified_bits));

    let channel_name = live_channel.base.name.to_string();
    let role_name = live_role.name.to_string();

    if !bot_can_manage {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            format!(
                "The bot needs View Channel, Manage Roles, and every permission being modified in #{channel_name} to edit overwrites."
            ),
        ));
    }

    // [MOD-03 / CHAOS-03] Active /lock guard (matching channels_studio.rs): prevent silently
    // breaking an active channel lock or letting timed auto-unlock clobber edits made during lock.
    let active_locks = db::channel_locks::get_lock_snapshots(&state.pool, gid, channel_id.get())
        .await
        .map_err(|err| super::internal_db_error("get_lock_snapshots", err))?;
    if !active_locks.is_empty() {
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "channel_locked",
            format!(
                "#{channel_name} currently has an active /lock. Unlock it first before editing channel permission overwrites."
            ),
        ));
    }

    Ok((handle, channel_name, role_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_overwrite_actor_access_blocks_confused_deputy_escalation() {
        let lower_role = (5i16, Reverse(300u64));
        let equal_role = (10i16, Reverse(200u64));
        let higher_role = (12i16, Reverse(100u64));
        let actor_top = Some((10i16, Reverse(200u64)));

        // Local unauthenticated bypass, Bot Owner, Guild Owner, and live Discord Admin pass.
        assert!(
            evaluate_channel_overwrite_actor_access(
                true,
                false,
                false,
                None,
                None,
                None,
                higher_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                true,
                false,
                None,
                None,
                None,
                higher_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                true,
                None,
                None,
                None,
                higher_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
            )
            .is_ok()
        );
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::ADMINISTRATOR),
                Some(Permissions::empty()),
                actor_top,
                higher_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
            )
            .is_ok()
        );

        // Uncached non-owner actor fails closed.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                None,
                None,
                None,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            )
            .is_err()
        );

        // MANAGE_GUILD-only admin without VIEW_CHANNEL + MANAGE_ROLES in channel is blocked.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD),
                Some(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            )
            .is_err()
        );

        // Missing VIEW_CHANNEL in private channel is blocked even with MANAGE_ROLES.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(Permissions::MANAGE_ROLES),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::empty(),
                Permissions::empty(),
            )
            .is_err()
        );

        // Equal or higher target role is blocked.
        for bad_target in [equal_role, higher_role] {
            assert!(
                evaluate_channel_overwrite_actor_access(
                    false,
                    false,
                    false,
                    Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                    Some(
                        Permissions::VIEW_CHANNEL
                            | Permissions::MANAGE_ROLES
                            | Permissions::SEND_MESSAGES
                    ),
                    actor_top,
                    bad_target,
                    Permissions::empty(),
                    Permissions::empty(),
                    Permissions::SEND_MESSAGES,
                    Permissions::empty(),
                )
                .is_err()
            );
        }

        // Granting permission bits the actor does not hold in the channel is blocked.
        let scoped_channel_perms =
            Permissions::VIEW_CHANNEL | Permissions::MANAGE_ROLES | Permissions::SEND_MESSAGES;
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::SEND_MESSAGES | Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
            )
            .is_err()
        );

        // [STUDIO-02] Setting DENY bits the actor does not hold is blocked.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::empty(),
                Permissions::MANAGE_WEBHOOKS,
            )
            .is_err()
        );

        // [STUDIO-02] Clearing existing out-of-ceiling allow or deny bits (including DELETE) is blocked.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::MANAGE_WEBHOOKS,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::empty(),
            )
            .is_err()
        );
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::MANAGE_CHANNELS,
                Permissions::empty(),
                Permissions::empty(),
            )
            .is_err()
        );

        // [STUDIO-02] Preserving untouched out-of-ceiling bits while modifying an in-ceiling bit succeeds.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::MANAGE_WEBHOOKS,
                Permissions::MANAGE_CHANNELS | Permissions::SEND_MESSAGES,
                Permissions::MANAGE_WEBHOOKS | Permissions::SEND_MESSAGES,
                Permissions::MANAGE_CHANNELS,
            )
            .is_ok()
        );

        // Actor with VIEW_CHANNEL + MANAGE_ROLES + strictly higher rank + all modified bits succeeds.
        assert!(
            evaluate_channel_overwrite_actor_access(
                false,
                false,
                false,
                Some(Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES),
                Some(scoped_channel_perms),
                actor_top,
                lower_role,
                Permissions::empty(),
                Permissions::empty(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            )
            .is_ok()
        );
    }

    #[test]
    fn compute_role_channel_access_inherits_everyone_administrator() {
        let cell = compute_role_channel_access(
            false,
            Permissions::empty(),
            Permissions::ADMINISTRATOR,
            Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
            Some((Permissions::empty(), Permissions::SEND_MESSAGES)),
            false,
        );
        assert_eq!(cell.level, "admin");
        assert!(cell.can_view);
        assert!(cell.can_send);
        assert!(cell.can_manage);
    }
}
