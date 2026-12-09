use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use futures_util::stream::{self, StreamExt};
use serde::{Deserialize, Serialize};
use serenity::builder::EditRole;
use serenity::model::Colour;
use serenity::model::channel::{PermissionOverwrite, PermissionOverwriteType};
use serenity::model::guild::Role;
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use sqlx::PgPool;
use tracing::{info, warn};

use crate::api::auth::{AdminAuth, ApiError, StaffSession};
use crate::api::routes::audit_log::staff_audit_entry;
use crate::api::routes::roles::compute_live_member_channel_permissions;
use crate::api::routes::step_up::{
    extract_step_up_token_from_headers, require_and_consume_step_up_token,
};
use crate::config::AppConfig;
use crate::db;
use crate::db::admin_audit::{AuditCategory, AuditTargetType};
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::{from_db_id, parse_snowflake};
use crate::state::AppState;

/// Discord enforces a hard ceiling of 250 roles per guild (including `@everyone`).
pub const MAX_DISCORD_GUILD_ROLES: usize = 250;
/// Cap channel overwrite copy passes during clone to keep requests bounded.
pub const MAX_CLONE_OVERWRITE_CHANNELS: usize = 150;
/// Cap permission-name arrays in `admin_audit_logs` details below `DETAILS_MAX_ITEMS` (32)
/// so structured JSONB entries never truncate.
pub const MAX_AUDIT_PERM_NAMES: usize = 30;
const CLONE_OVERWRITE_CONCURRENCY: usize = 4;

/// High-privilege Discord permission flags highlighted as dangerous in Role Studio.
pub const DANGEROUS_ROLE_PERMS: &[(Permissions, &str)] = &[
    (Permissions::ADMINISTRATOR, "ADMINISTRATOR"),
    (Permissions::MANAGE_GUILD, "MANAGE_GUILD"),
    (Permissions::MANAGE_ROLES, "MANAGE_ROLES"),
    (Permissions::MANAGE_CHANNELS, "MANAGE_CHANNELS"),
    (Permissions::BAN_MEMBERS, "BAN_MEMBERS"),
    (Permissions::KICK_MEMBERS, "KICK_MEMBERS"),
    (Permissions::MANAGE_WEBHOOKS, "MANAGE_WEBHOOKS"),
];

pub const PERM_GROUP_GENERAL: Permissions = Permissions::from_bits_truncate(
    Permissions::VIEW_CHANNEL.bits()
        | Permissions::MANAGE_CHANNELS.bits()
        | Permissions::MANAGE_ROLES.bits()
        | Permissions::MANAGE_GUILD.bits()
        | Permissions::ADMINISTRATOR.bits()
        | Permissions::VIEW_AUDIT_LOG.bits()
        | Permissions::VIEW_GUILD_INSIGHTS.bits()
        | Permissions::MANAGE_WEBHOOKS.bits()
        | Permissions::MANAGE_GUILD_EXPRESSIONS.bits()
        | Permissions::CREATE_GUILD_EXPRESSIONS.bits(),
);

pub const PERM_GROUP_MEMBERSHIP: Permissions = Permissions::from_bits_truncate(
    Permissions::CREATE_INSTANT_INVITE.bits()
        | Permissions::CHANGE_NICKNAME.bits()
        | Permissions::MANAGE_NICKNAMES.bits()
        | Permissions::VIEW_CREATOR_MONETIZATION_ANALYTICS.bits(),
);

pub const PERM_GROUP_TEXT: Permissions = Permissions::from_bits_truncate(
    Permissions::SEND_MESSAGES.bits()
        | Permissions::SEND_MESSAGES_IN_THREADS.bits()
        | Permissions::CREATE_PUBLIC_THREADS.bits()
        | Permissions::CREATE_PRIVATE_THREADS.bits()
        | Permissions::EMBED_LINKS.bits()
        | Permissions::ATTACH_FILES.bits()
        | Permissions::ADD_REACTIONS.bits()
        | Permissions::USE_EXTERNAL_EMOJIS.bits()
        | Permissions::USE_EXTERNAL_STICKERS.bits()
        | Permissions::READ_MESSAGE_HISTORY.bits()
        | Permissions::SEND_TTS_MESSAGES.bits()
        | Permissions::USE_APPLICATION_COMMANDS.bits()
        | Permissions::SEND_VOICE_MESSAGES.bits()
        | Permissions::SEND_POLLS.bits()
        | Permissions::USE_EXTERNAL_APPS.bits(),
);

pub const PERM_GROUP_VOICE: Permissions = Permissions::from_bits_truncate(
    Permissions::CONNECT.bits()
        | Permissions::SPEAK.bits()
        | Permissions::STREAM.bits()
        | Permissions::USE_EMBEDDED_ACTIVITIES.bits()
        | Permissions::USE_SOUNDBOARD.bits()
        | Permissions::USE_EXTERNAL_SOUNDS.bits()
        | Permissions::USE_VAD.bits()
        | Permissions::PRIORITY_SPEAKER.bits()
        | Permissions::MUTE_MEMBERS.bits()
        | Permissions::DEAFEN_MEMBERS.bits()
        | Permissions::MOVE_MEMBERS.bits()
        | Permissions::REQUEST_TO_SPEAK.bits()
        | Permissions::SET_VOICE_CHANNEL_STATUS.bits(),
);

pub const PERM_GROUP_MODERATION: Permissions = Permissions::from_bits_truncate(
    Permissions::KICK_MEMBERS.bits()
        | Permissions::BAN_MEMBERS.bits()
        | Permissions::MODERATE_MEMBERS.bits()
        | Permissions::MANAGE_MESSAGES.bits()
        | Permissions::MANAGE_THREADS.bits()
        | Permissions::PIN_MESSAGES.bits()
        | Permissions::BYPASS_SLOWMODE.bits()
        | Permissions::MENTION_EVERYONE.bits(),
);

pub const PERM_GROUP_EVENTS: Permissions = Permissions::from_bits_truncate(
    Permissions::CREATE_EVENTS.bits() | Permissions::MANAGE_EVENTS.bits(),
);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoleBotUsageDto {
    pub key: String,
    pub label: String,
    pub module: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RolePermGroupSummaryDto {
    pub group: String,
    pub count: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RoleSummaryDto {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub color_hex: String,
    pub position: i16,
    pub hoist: bool,
    pub mentionable: bool,
    pub managed: bool,
    pub permissions: String,
    pub permission_count: usize,
    pub dangerous_perms: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateRoleRequest {
    pub name: String,
    pub color: Option<u32>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
    pub permissions: Option<String>,
    pub position: Option<i16>,
    #[serde(default)]
    pub confirm_administrator: bool,
}

#[derive(Debug, Serialize)]
pub struct CreateRoleResponse {
    pub ok: bool,
    pub role: RoleSummaryDto,
    pub position_warning: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct UpdateRoleRequest {
    pub name: Option<String>,
    pub color: Option<u32>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
    pub permissions: Option<String>,
    #[serde(default)]
    pub confirm_administrator: bool,
}

#[derive(Debug, Serialize)]
pub struct UpdateRoleResponse {
    pub ok: bool,
    pub role: RoleSummaryDto,
    pub changed_fields: Vec<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct CloneRoleRequest {
    pub name: Option<String>,
    pub color: Option<u32>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
    pub position: Option<i16>,
    #[serde(default)]
    pub copy_overwrites: bool,
    #[serde(default)]
    pub confirm_administrator: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CloneOverwriteFailureDto {
    pub channel_id: String,
    pub channel_name: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct CloneRoleResponse {
    pub ok: bool,
    pub role: RoleSummaryDto,
    pub overwrites_copied: usize,
    pub overwrites_skipped: usize,
    pub skipped_unviewable_count: usize,
    pub overwrite_failures: Vec<CloneOverwriteFailureDto>,
    pub position_warning: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct DeleteRoleQuery {
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub acknowledge_bot_usage: bool,
}

#[derive(Debug, Serialize)]
pub struct DeleteRoleResponse {
    pub ok: bool,
    pub role_id: String,
    pub name: String,
}

/// Concurrent snapshot of bot-config role references across all 15 guild sources.
#[derive(Debug, Default)]
pub struct GuildRoleUsageSnapshot {
    pub usages: HashMap<u64, Vec<RoleBotUsageDto>>,
    pub supporter_role_id: Option<u64>,
    pub reward_levels_by_role: HashMap<u64, Vec<i64>>,
}

/// Live actor role-management capabilities and privilege ceiling inside a Discord guild.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveActorRoleAccess {
    pub actor_unrestricted: bool,
    pub actor_is_guild_owner: bool,
    pub actor_is_discord_admin: bool,
    pub actor_can_manage_roles: bool,
    pub actor_effective_permissions: Permissions,
    pub actor_top_rank: Option<(i16, Reverse<u64>)>,
}

/// Validated inputs for creating a Discord role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedCreateRole {
    pub name: String,
    pub color: u32,
    pub hoist: bool,
    pub mentionable: bool,
    pub permissions: Permissions,
    pub position: Option<i16>,
}

/// Validated diff for editing a Discord role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedUpdateRole {
    pub name: Option<String>,
    pub color: Option<u32>,
    pub hoist: Option<bool>,
    pub mentionable: Option<bool>,
    pub permissions: Option<Permissions>,
    pub changed_fields: Vec<String>,
    pub added_permissions: Permissions,
    pub removed_permissions: Permissions,
}

/// Validated inputs for cloning a Discord role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedCloneRole {
    pub name: String,
    pub color: u32,
    pub hoist: bool,
    pub mentionable: bool,
    pub permissions: Permissions,
    pub position: Option<i16>,
}

pub fn format_role_color_hex(color: u32) -> String {
    if color == 0 {
        "default".to_string()
    } else {
        format!("#{:06x}", color & 0x00FF_FFFF)
    }
}

pub fn extract_dangerous_perms(perms: Permissions) -> Vec<String> {
    DANGEROUS_ROLE_PERMS
        .iter()
        .filter(|(flag, _)| perms.contains(*flag))
        .map(|(_, key)| (*key).to_string())
        .collect()
}

/// Elevated Discord permissions that must never be added via Role Studio to bot-managed cosmetic,
/// reward, self-role, or Waiting Room isolation roles (matches `splatted.rs` and `donations/roles.rs`
/// safety guards so automated grant/revoke/expiry sweeps can never be stranded).
pub fn bot_managed_cosmetic_blocked_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::MANAGE_CHANNELS
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_MESSAGES
        | Permissions::MENTION_EVERYONE
        | Permissions::MANAGE_WEBHOOKS
        | Permissions::VIEW_AUDIT_LOG
        | Permissions::MANAGE_THREADS
        | Permissions::MANAGE_NICKNAMES
        | Permissions::MUTE_MEMBERS
        | Permissions::DEAFEN_MEMBERS
        | Permissions::MOVE_MEMBERS
        | Permissions::MANAGE_EVENTS
        | Permissions::MANAGE_GUILD_EXPRESSIONS
}

fn is_protected_cosmetic_or_reward_usage(usage: &RoleBotUsageDto) -> bool {
    usage.key == "tomato_splatted_role"
        || usage.key == "supporter_role"
        || usage.key == "approval_unapproved_role"
        || usage.key.starts_with("level_reward_")
        || usage.key.starts_with("self_role_group_")
        || usage.key.starts_with("census_category_")
}

/// Reject adding elevated/dangerous permissions to bot-bound cosmetic, reward, self-role, or
/// Waiting Room roles with `409 Conflict` (`[CHAOS-04 / GAME-04]`). Removing elevated permissions
/// or editing non-privileged attributes remains allowed so staff can recover misconfigured roles.
pub fn validate_bot_bound_role_permission_additions(
    role_name: &str,
    added_permissions: Permissions,
    role_usages: &[RoleBotUsageDto],
) -> Result<(), (StatusCode, &'static str, String)> {
    let blocked_added = added_permissions & bot_managed_cosmetic_blocked_permissions();
    if blocked_added.is_empty() {
        return Ok(());
    }
    let protected_usages: Vec<&RoleBotUsageDto> = role_usages
        .iter()
        .filter(|u| is_protected_cosmetic_or_reward_usage(u))
        .collect();
    if protected_usages.is_empty() {
        return Ok(());
    }
    let usage_labels = protected_usages
        .iter()
        .map(|u| format!("{} ({})", u.label, u.module))
        .collect::<Vec<_>>()
        .join(", ");
    let perm_names = blocked_added.get_permission_names().join(", ");
    Err((
        StatusCode::CONFLICT,
        "protected_bot_role_permissions",
        format!(
            "Cannot add elevated permission(s) ({perm_names}) to @{role_name} because it is bound to automated bot role configuration: {usage_labels}. Unlink the role from those bot features first."
        ),
    ))
}

/// Resolve the effective overwrite to copy for a role during `clone_role` when the channel has an
/// active `/lock` snapshot for the source role (`[MOD-03 / CHAOS-03]`).
/// Restores pre-lock `SEND_MESSAGES | SEND_MESSAGES_IN_THREADS` bits and returns `None` if the
/// overwrite only existed because of the temporary lock so the cloned role is never permanently muted.
fn prepare_clone_overwrite_for_locked_channel(
    live_allow: Permissions,
    live_deny: Permissions,
    lock_snap: Option<&db::channel_locks::ChannelLockSnapshot>,
) -> Option<(Permissions, Permissions)> {
    let (eff_allow, eff_deny) = match lock_snap {
        Some(snap) => {
            let lock_mask = Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS;
            let prev_allow = Permissions::from_bits_truncate(snap.prev_allow as u64);
            let prev_deny = Permissions::from_bits_truncate(snap.prev_deny as u64);
            let merged_allow = (live_allow & !lock_mask) | (prev_allow & lock_mask);
            let merged_deny = (live_deny & !lock_mask) | (prev_deny & lock_mask);
            if !snap.had_overwrite && merged_allow.is_empty() && merged_deny.is_empty() {
                return None;
            }
            (merged_allow, merged_deny)
        }
        None => (live_allow, live_deny),
    };
    if eff_allow.is_empty() && eff_deny.is_empty() {
        None
    } else {
        Some((eff_allow, eff_deny))
    }
}

pub fn summarize_permission_groups(perms: Permissions) -> Vec<RolePermGroupSummaryDto> {
    let groups: &[(&str, Permissions)] = &[
        ("general", PERM_GROUP_GENERAL),
        ("membership", PERM_GROUP_MEMBERSHIP),
        ("text", PERM_GROUP_TEXT),
        ("voice", PERM_GROUP_VOICE),
        ("moderation", PERM_GROUP_MODERATION),
        ("events", PERM_GROUP_EVENTS),
    ];
    groups
        .iter()
        .map(|&(name, mask)| RolePermGroupSummaryDto {
            group: name.to_string(),
            count: (perms & mask).bits().count_ones() as usize,
            total: mask.bits().count_ones() as usize,
        })
        .collect()
}

pub fn classify_managed_source(role: &Role) -> Option<String> {
    if !role.managed() {
        return None;
    }
    let source = if role.tags.premium_subscriber() {
        "booster"
    } else if role.tags.bot_id.is_some() {
        "bot"
    } else if role.tags.integration_id.is_some() {
        "integration"
    } else if role.tags.guild_connections() {
        "linked"
    } else if role.tags.subscription_listing_id.is_some() || role.tags.available_for_purchase() {
        "subscription"
    } else {
        "managed"
    };
    Some(source.to_string())
}

pub fn role_to_summary_dto(role: &Role) -> RoleSummaryDto {
    RoleSummaryDto {
        id: role.id.get().to_string(),
        name: role.name.to_string(),
        color: role.colour.0,
        color_hex: format_role_color_hex(role.colour.0),
        position: role.position,
        hoist: role.hoist(),
        mentionable: role.mentionable(),
        managed: role.managed(),
        permissions: role.permissions.bits().to_string(),
        permission_count: role.permissions.bits().count_ones() as usize,
        dangerous_perms: extract_dangerous_perms(role.permissions),
    }
}

pub fn bounded_permission_names(perms: Permissions) -> (Vec<String>, usize) {
    let names = perms.get_permission_names();
    let total = names.len();
    let bounded = names
        .into_iter()
        .take(MAX_AUDIT_PERM_NAMES)
        .map(str::to_string)
        .collect();
    (bounded, total)
}

fn contains_disallowed_role_name_char(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    let code = c as u32;
    matches!(
        code,
        0x061C | 0x200E..=0x200F | 0x202A..=0x202E | 0x2066..=0x2069
    )
}

pub fn validate_role_name(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Role name is required.");
    }
    if trimmed.chars().count() > 100 {
        return Err("Role name must be 100 characters or fewer.");
    }
    if trimmed.chars().any(contains_disallowed_role_name_char) {
        return Err("Role name cannot contain control or bidirectional override characters.");
    }
    if trimmed.eq_ignore_ascii_case("@everyone") {
        return Err("Role name cannot be @everyone.");
    }
    Ok(trimmed.to_string())
}

pub fn default_clone_name(source_name: &str) -> String {
    let cleaned: String = source_name
        .trim()
        .chars()
        .filter(|&c| !contains_disallowed_role_name_char(c))
        .collect();
    let base = cleaned.trim();
    if base.is_empty() || base.eq_ignore_ascii_case("@everyone") {
        return "Role (Copy)".to_string();
    }
    const SUFFIX: &str = " (Copy)";
    let max_base_chars = 100 - SUFFIX.chars().count();
    let truncated: String = base.chars().take(max_base_chars).collect();
    format!("{}{SUFFIX}", truncated.trim_end())
}

pub fn validate_role_color(color: u32) -> Result<u32, &'static str> {
    if color > 0x00FF_FFFF {
        return Err("Role color must be a valid 24-bit RGB integer (0x000000 to 0xFFFFFF).");
    }
    Ok(color)
}

pub fn parse_strict_permissions(raw: &str) -> Result<Permissions, &'static str> {
    let bits = raw
        .trim()
        .parse::<u64>()
        .map_err(|_| "Permissions must be an unsigned integer bitfield.")?;
    Permissions::from_bits(bits)
        .ok_or("Permissions bitfield contains unknown or unsupported Discord permission bits.")
}

pub fn validate_guild_role_limit(current_role_count: usize) -> Result<(), &'static str> {
    if current_role_count >= MAX_DISCORD_GUILD_ROLES {
        return Err(
            "This Discord server has reached Discord's 250-role limit. Delete an unused role before creating another.",
        );
    }
    Ok(())
}

pub fn validate_target_position(
    position: i16,
    bot_top_pos: Option<i16>,
    actor_top_pos: Option<i16>,
) -> Result<(), &'static str> {
    if position < 1 {
        return Err("Role position must be 1 or higher (above @everyone).");
    }
    let Some(bot_pos) = bot_top_pos else {
        return Err("Could not verify the bot's highest role position in Discord.");
    };
    if bot_pos <= 1 || position >= bot_pos {
        return Err("Role position must stay strictly below the bot's highest role.");
    }
    if let Some(a_pos) = actor_top_pos
        && (a_pos <= 1 || position >= a_pos)
    {
        return Err("Role position must stay strictly below your highest Discord role.");
    }
    Ok(())
}

/// Pure actor capability & permission-ceiling evaluator.
/// Blocks confused-deputy escalation where a `MANAGE_GUILD`-only dashboard admin tries to
/// create/edit/clone/delete Discord roles without live `MANAGE_ROLES` or `ADMINISTRATOR`.
pub fn evaluate_actor_role_access(
    is_local_bypass: bool,
    is_bot_owner: bool,
    is_guild_owner: bool,
    actor_raw_perms: Option<Permissions>,
    actor_top_rank: Option<(i16, Reverse<u64>)>,
) -> LiveActorRoleAccess {
    let actor_unrestricted = is_local_bypass || is_bot_owner || is_guild_owner;
    if actor_unrestricted {
        return LiveActorRoleAccess {
            actor_unrestricted: true,
            actor_is_guild_owner: is_guild_owner,
            actor_is_discord_admin: true,
            actor_can_manage_roles: true,
            actor_effective_permissions: Permissions::all(),
            actor_top_rank: None,
        };
    }

    let Some(perms) = actor_raw_perms else {
        return LiveActorRoleAccess {
            actor_unrestricted: false,
            actor_is_guild_owner: false,
            actor_is_discord_admin: false,
            actor_can_manage_roles: false,
            actor_effective_permissions: Permissions::empty(),
            actor_top_rank: None,
        };
    };

    if perms.administrator() {
        return LiveActorRoleAccess {
            actor_unrestricted: false,
            actor_is_guild_owner: false,
            actor_is_discord_admin: true,
            actor_can_manage_roles: true,
            actor_effective_permissions: Permissions::all(),
            actor_top_rank,
        };
    }

    let can_manage_roles = perms.contains(Permissions::MANAGE_ROLES);
    LiveActorRoleAccess {
        actor_unrestricted: false,
        actor_is_guild_owner: false,
        actor_is_discord_admin: false,
        actor_can_manage_roles: can_manage_roles,
        actor_effective_permissions: perms,
        actor_top_rank,
    }
}

pub fn check_permission_ceiling(
    required: Permissions,
    bot_effective: Permissions,
    actor_effective: Permissions,
) -> Result<(), String> {
    if required.is_empty() {
        return Ok(());
    }
    let bot_missing = required.difference(bot_effective);
    if !bot_missing.is_empty() {
        let names = bot_missing.get_permission_names().join(", ");
        return Err(format!(
            "The bot cannot grant or modify permission(s) it does not hold: {names}."
        ));
    }
    let actor_missing = required.difference(actor_effective);
    if !actor_missing.is_empty() {
        let names = actor_missing.get_permission_names().join(", ");
        return Err(format!(
            "Your Discord account cannot grant or modify permission(s) you do not hold: {names}."
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn validate_create_role_guard(
    req: &CreateRoleRequest,
    current_role_count: usize,
    bot_can_manage_roles: bool,
    bot_effective_perms: Permissions,
    bot_top_pos: Option<i16>,
    actor_access: LiveActorRoleAccess,
) -> Result<ValidatedCreateRole, (StatusCode, String)> {
    let name =
        validate_role_name(&req.name).map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;
    let color = validate_role_color(req.color.unwrap_or(0))
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;
    let permissions = match req.permissions.as_deref() {
        Some(raw) => parse_strict_permissions(raw)
            .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?,
        None => Permissions::empty(),
    };
    if permissions.administrator() && !req.confirm_administrator {
        return Err((
            StatusCode::BAD_REQUEST,
            "Granting Administrator requires explicit confirmation (confirm_administrator=true)."
                .to_string(),
        ));
    }

    if !actor_access.actor_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "Your Discord account needs live Manage Roles or Administrator permissions in this server to create roles."
                .to_string(),
        ));
    }
    if !bot_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Roles permission in Discord to create roles.".to_string(),
        ));
    }

    validate_guild_role_limit(current_role_count)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;

    check_permission_ceiling(
        permissions,
        bot_effective_perms,
        actor_access.actor_effective_permissions,
    )
    .map_err(|msg| (StatusCode::FORBIDDEN, msg))?;

    if let Some(pos) = req.position {
        let actor_top_pos = if actor_access.actor_unrestricted {
            None
        } else {
            Some(actor_access.actor_top_rank.map_or(0, |(p, _)| p))
        };
        validate_target_position(pos, bot_top_pos, actor_top_pos)
            .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;
    }

    Ok(ValidatedCreateRole {
        name,
        color,
        hoist: req.hoist.unwrap_or(false),
        mentionable: req.mentionable.unwrap_or(false),
        permissions,
        position: req.position,
    })
}

/// Snapshot of a role's current properties used by pure update/clone/delete guards.
#[derive(Debug, Clone)]
pub struct RoleGuardSnapshot {
    pub id: u64,
    pub name: String,
    pub color: u32,
    pub position: i16,
    pub hoist: bool,
    pub mentionable: bool,
    pub managed: bool,
    pub permissions: Permissions,
}

impl RoleGuardSnapshot {
    pub fn from_role(role: &Role) -> Self {
        Self {
            id: role.id.get(),
            name: role.name.to_string(),
            color: role.colour.0,
            position: role.position,
            hoist: role.hoist(),
            mentionable: role.mentionable(),
            managed: role.managed(),
            permissions: role.permissions,
        }
    }

    pub fn rank(&self) -> (i16, Reverse<u64>) {
        (self.position, Reverse(self.id))
    }
}

pub fn validate_update_role_guard(
    guild_id: u64,
    target: &RoleGuardSnapshot,
    req: &UpdateRoleRequest,
    bot_can_manage_roles: bool,
    bot_effective_perms: Permissions,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    actor_access: LiveActorRoleAccess,
) -> Result<ValidatedUpdateRole, (StatusCode, String)> {
    if req.name.is_none()
        && req.color.is_none()
        && req.hoist.is_none()
        && req.mentionable.is_none()
        && req.permissions.is_none()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Provide at least one role field to update.".to_string(),
        ));
    }

    let is_everyone = target.id == guild_id;
    if is_everyone {
        if req.name.is_some()
            || req.color.is_some()
            || req.hoist.is_some()
            || req.mentionable.is_some()
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Only base server permissions can be edited on @everyone.".to_string(),
            ));
        }
        if req.permissions.is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Permissions must be provided when updating @everyone.".to_string(),
            ));
        }
    }

    let validated_name = match req.name.as_deref() {
        Some(raw) => Some(
            validate_role_name(raw).map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?,
        ),
        None => None,
    };
    let validated_color = match req.color {
        Some(c) => {
            Some(validate_role_color(c).map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?)
        }
        None => None,
    };
    let validated_perms = match req.permissions.as_deref() {
        Some(raw) => Some(
            parse_strict_permissions(raw)
                .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?,
        ),
        None => None,
    };

    if is_everyone && validated_perms.is_some_and(Permissions::administrator) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Administrator cannot be granted to @everyone.".to_string(),
        ));
    }

    if !actor_access.actor_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "Your Discord account needs live Manage Roles or Administrator permissions in this server to edit roles."
                .to_string(),
        ));
    }
    if !bot_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Roles permission in Discord to edit roles.".to_string(),
        ));
    }

    if !is_everyone {
        let role_rank = target.rank();
        if bot_top_rank.is_none_or(|b| b <= role_rank) {
            return Err((
                StatusCode::FORBIDDEN,
                "This role sits at or above the bot's highest role and cannot be edited by the bot."
                    .to_string(),
            ));
        }
        if !actor_access.actor_unrestricted
            && actor_access.actor_top_rank.is_none_or(|a| a <= role_rank)
        {
            return Err((
                StatusCode::FORBIDDEN,
                "You can only edit roles ranked strictly below your highest Discord role."
                    .to_string(),
            ));
        }
    }

    let mut changed_fields = Vec::new();
    let next_name = validated_name.filter(|n| n != &target.name);
    if next_name.is_some() {
        changed_fields.push("name".to_string());
    }
    let next_color = validated_color.filter(|&c| c != target.color);
    if next_color.is_some() {
        changed_fields.push("color".to_string());
    }
    let next_hoist = req.hoist.filter(|&h| h != target.hoist);
    if next_hoist.is_some() {
        changed_fields.push("hoist".to_string());
    }
    let next_mentionable = req.mentionable.filter(|&m| m != target.mentionable);
    if next_mentionable.is_some() {
        changed_fields.push("mentionable".to_string());
    }

    let mut added_permissions = Permissions::empty();
    let mut removed_permissions = Permissions::empty();
    let next_permissions = if let Some(new_perms) = validated_perms {
        let changed = target.permissions ^ new_perms;
        if !changed.is_empty() {
            check_permission_ceiling(
                changed,
                bot_effective_perms,
                actor_access.actor_effective_permissions,
            )
            .map_err(|msg| (StatusCode::FORBIDDEN, msg))?;

            added_permissions = new_perms.difference(target.permissions);
            removed_permissions = target.permissions.difference(new_perms);
            if added_permissions.administrator() && !req.confirm_administrator {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Granting Administrator requires explicit confirmation (confirm_administrator=true)."
                        .to_string(),
                ));
            }
            changed_fields.push("permissions".to_string());
            Some(new_perms)
        } else {
            None
        }
    } else {
        None
    };

    Ok(ValidatedUpdateRole {
        name: next_name,
        color: next_color,
        hoist: next_hoist,
        mentionable: next_mentionable,
        permissions: next_permissions,
        changed_fields,
        added_permissions,
        removed_permissions,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn validate_clone_role_guard(
    guild_id: u64,
    source: &RoleGuardSnapshot,
    req: &CloneRoleRequest,
    current_role_count: usize,
    bot_can_manage_roles: bool,
    bot_effective_perms: Permissions,
    bot_top_pos: Option<i16>,
    actor_access: LiveActorRoleAccess,
) -> Result<ValidatedCloneRole, (StatusCode, String)> {
    if source.id == guild_id {
        return Err((
            StatusCode::BAD_REQUEST,
            "The @everyone role cannot be cloned.".to_string(),
        ));
    }

    let name = match req.name.as_deref() {
        Some(raw) => {
            validate_role_name(raw).map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?
        }
        None => default_clone_name(&source.name),
    };
    let color = validate_role_color(req.color.unwrap_or(source.color))
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;

    if source.permissions.administrator() && !req.confirm_administrator {
        return Err((
            StatusCode::BAD_REQUEST,
            "Cloning a role with Administrator requires explicit confirmation (confirm_administrator=true)."
                .to_string(),
        ));
    }

    if !actor_access.actor_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "Your Discord account needs live Manage Roles or Administrator permissions in this server to clone roles."
                .to_string(),
        ));
    }
    if !bot_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Roles permission in Discord to clone roles.".to_string(),
        ));
    }

    validate_guild_role_limit(current_role_count)
        .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;

    check_permission_ceiling(
        source.permissions,
        bot_effective_perms,
        actor_access.actor_effective_permissions,
    )
    .map_err(|msg| (StatusCode::FORBIDDEN, msg))?;

    if let Some(pos) = req.position {
        let actor_top_pos = if actor_access.actor_unrestricted {
            None
        } else {
            Some(actor_access.actor_top_rank.map_or(0, |(p, _)| p))
        };
        validate_target_position(pos, bot_top_pos, actor_top_pos)
            .map_err(|msg| (StatusCode::BAD_REQUEST, msg.to_string()))?;
    }

    Ok(ValidatedCloneRole {
        name,
        color,
        hoist: req.hoist.unwrap_or(source.hoist),
        mentionable: req.mentionable.unwrap_or(source.mentionable),
        permissions: source.permissions,
        position: req.position,
    })
}

pub fn validate_delete_role_guard(
    guild_id: u64,
    target: &RoleGuardSnapshot,
    confirm: bool,
    bot_can_manage_roles: bool,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    actor_access: LiveActorRoleAccess,
) -> Result<(), (StatusCode, String)> {
    if !confirm {
        return Err((
            StatusCode::BAD_REQUEST,
            "Deleting a role requires confirm=true.".to_string(),
        ));
    }
    if target.id == guild_id {
        return Err((
            StatusCode::BAD_REQUEST,
            "The @everyone role cannot be deleted.".to_string(),
        ));
    }
    if target.managed {
        return Err((
            StatusCode::BAD_REQUEST,
            "Managed integration or booster roles are controlled by Discord and cannot be deleted."
                .to_string(),
        ));
    }
    if !actor_access.actor_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "Your Discord account needs live Manage Roles or Administrator permissions in this server to delete roles."
                .to_string(),
        ));
    }
    if !bot_can_manage_roles {
        return Err((
            StatusCode::FORBIDDEN,
            "The bot needs the Manage Roles permission in Discord to delete roles.".to_string(),
        ));
    }
    let role_rank = target.rank();
    if bot_top_rank.is_none_or(|b| b <= role_rank) {
        return Err((
            StatusCode::FORBIDDEN,
            "This role sits at or above the bot's highest role and cannot be deleted by the bot."
                .to_string(),
        ));
    }
    if !actor_access.actor_unrestricted
        && actor_access.actor_top_rank.is_none_or(|a| a <= role_rank)
    {
        return Err((
            StatusCode::FORBIDDEN,
            "You can only delete roles ranked strictly below your highest Discord role."
                .to_string(),
        ));
    }
    Ok(())
}

fn format_multiplier(mult: f64) -> String {
    let formatted = format!("{mult:.2}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn push_usage(
    map: &mut HashMap<u64, Vec<RoleBotUsageDto>>,
    role_id: u64,
    key: impl Into<String>,
    label: impl Into<String>,
    module: &'static str,
) {
    let key = key.into();
    let entry = map.entry(role_id).or_default();
    if !entry.iter().any(|u| u.key == key) {
        entry.push(RoleBotUsageDto {
            key,
            label: label.into(),
            module: module.to_string(),
        });
    }
}

/// Collect bot-config role usages across all 15 guild sources concurrently (plus supporter & level
/// reward helper data so `GET /api/roles/matrix` never runs duplicate queries).
pub async fn collect_guild_role_usage_snapshot(
    pool: &PgPool,
    gcfg: &ResolvedGuildConfig,
    app_config: &AppConfig,
    guild_id: u64,
) -> GuildRoleUsageSnapshot {
    let fallback_supporter = gcfg
        .is_primary
        .then_some(app_config.supporter_role_id)
        .flatten();

    let (
        donation_res,
        level_rewards_res,
        xp_multipliers_res,
        xp_settings_res,
        self_roles_res,
        census_res,
        qa_settings_res,
        ask_mod_res,
        automod_rules_res,
    ) = tokio::join!(
        db::donations::get_settings(
            pool,
            guild_id,
            &app_config.givebutter_donation_url,
            fallback_supporter,
        ),
        db::levels::list_level_role_rewards(pool, guild_id),
        db::xp_ledger::list_role_multipliers(pool, guild_id),
        db::xp_ledger::get_xp_settings(pool, guild_id),
        db::onboarding::self_roles::list_groups_with_options(pool, guild_id, false),
        db::onboarding::census::list_categories_with_options(pool, guild_id, false),
        db::qa::get_settings(pool, guild_id),
        db::ask_mod::get_settings(pool, guild_id),
        db::automod::list_rules(pool, guild_id),
    );

    let mut usages: HashMap<u64, Vec<RoleBotUsageDto>> = HashMap::new();

    // Sources 1-6: ResolvedGuildConfig
    if let Some(rid) = gcfg.approval_member_role_id {
        push_usage(
            &mut usages,
            rid,
            "approval_member_role",
            "Member Role",
            "Onboarding & Approval",
        );
    }
    if let Some(rid) = gcfg.approval_unapproved_role_id {
        push_usage(
            &mut usages,
            rid,
            "approval_unapproved_role",
            "Waiting Room",
            "Onboarding & Approval",
        );
    }
    if let Some(rid) = gcfg.welcome_wagon_role_id {
        push_usage(
            &mut usages,
            rid,
            "welcome_wagon_role",
            "Welcome Wagon",
            "Welcome Wagon",
        );
    }
    if let Some(rid) = gcfg.welcome_new_in_town_role_id {
        push_usage(
            &mut usages,
            rid,
            "welcome_new_in_town_role",
            "New In Town",
            "Welcome Wagon",
        );
    }
    let mut flag_mod_ids: Vec<u64> = gcfg.flag_moderator_role_ids.iter().copied().collect();
    flag_mod_ids.sort_unstable();
    for rid in flag_mod_ids {
        push_usage(
            &mut usages,
            rid,
            "flag_moderator_role",
            "Flag Mod",
            "Moderation & Flags",
        );
    }
    if let Some(rid) = gcfg.tomato_splatted_role_id {
        push_usage(
            &mut usages,
            rid,
            "tomato_splatted_role",
            "Splatted",
            "Tomato Game",
        );
    }

    // Source 7: Donations supporter_role_id
    let supporter_role_id = donation_res
        .ok()
        .and_then(|s| s.supporter_role_id)
        .and_then(from_db_id)
        .map(|nz| nz.get())
        .or(fallback_supporter);
    if let Some(rid) = supporter_role_id {
        push_usage(&mut usages, rid, "supporter_role", "Supporter", "Donations");
    }

    // Source 8: Level role rewards
    let mut reward_levels_by_role: HashMap<u64, Vec<i64>> = HashMap::new();
    for reward in level_rewards_res.unwrap_or_default() {
        if let Some(rid) = from_db_id(reward.role_id) {
            let id = rid.get();
            reward_levels_by_role
                .entry(id)
                .or_default()
                .push(reward.level);
            push_usage(
                &mut usages,
                id,
                format!("level_reward_{}", reward.level),
                format!("Level {} Reward", reward.level),
                "XP & Levels",
            );
        }
    }

    // Source 9: XP role multipliers
    for row in xp_multipliers_res.unwrap_or_default() {
        if let Some(rid) = from_db_id(row.role_id) {
            push_usage(
                &mut usages,
                rid.get(),
                "xp_role_multiplier",
                format!("XP {}x", format_multiplier(row.multiplier)),
                "XP & Levels",
            );
        }
    }

    // Source 10: XP excluded roles
    if let Ok(xp_settings) = xp_settings_res {
        let mut excluded: Vec<u64> = xp_settings.excluded_roles().into_iter().collect();
        excluded.sort_unstable();
        for rid in excluded {
            push_usage(
                &mut usages,
                rid,
                "xp_excluded_role",
                "XP Excluded",
                "XP & Levels",
            );
        }
    }

    // Source 11: Onboarding self-role groups & options
    for group_with_opts in self_roles_res.unwrap_or_default() {
        let key = format!("self_role_group_{}", group_with_opts.group.id);
        let label = format!("Self-Role: {}", group_with_opts.group.name);
        for opt in group_with_opts.options {
            if let Some(rid) = from_db_id(opt.role_id) {
                push_usage(
                    &mut usages,
                    rid.get(),
                    key.clone(),
                    label.clone(),
                    "Self-Roles",
                );
            }
        }
    }

    // Source 12: Onboarding census categories & options
    for cat_with_opts in census_res.unwrap_or_default() {
        let key = format!("census_category_{}", cat_with_opts.category.id);
        let label = format!("Census: {}", cat_with_opts.category.name);
        for opt in cat_with_opts.options {
            if let Some(rid) = opt.role_id.and_then(from_db_id) {
                push_usage(
                    &mut usages,
                    rid.get(),
                    key.clone(),
                    label.clone(),
                    "Onboarding Census",
                );
            }
        }
    }

    // Source 13: Community Q&A helper role
    if let Ok(qa_settings) = qa_settings_res
        && let Some(rid) = qa_settings.helper_role_id.and_then(from_db_id)
    {
        push_usage(
            &mut usages,
            rid.get(),
            "qa_helper_role",
            "Q&A Helper",
            "Community Q&A",
        );
    }

    // Source 14: Ask a Mod ping roles
    if let Ok(ask_mod_settings) = ask_mod_res {
        for rid in ask_mod_settings.parsed_ping_role_ids() {
            push_usage(
                &mut usages,
                rid,
                "ask_mod_ping_role",
                "Ask a Mod Ping",
                "Ask a Mod",
            );
        }
    }

    // Source 15: AutoMod exempt roles aggregated per role across rules
    let mut automod_counts: HashMap<u64, usize> = HashMap::new();
    for rule in automod_rules_res.unwrap_or_default() {
        let unique_roles: BTreeSet<u64> = rule.parsed_exempt_roles().into_iter().collect();
        for rid in unique_roles {
            *automod_counts.entry(rid).or_insert(0) += 1;
        }
    }
    let mut automod_entries: Vec<(u64, usize)> = automod_counts.into_iter().collect();
    automod_entries.sort_unstable_by_key(|&(rid, _)| rid);
    for (rid, count) in automod_entries {
        push_usage(
            &mut usages,
            rid,
            "automod_exempt",
            format!("Automod Exempt ({count})"),
            "AutoMod",
        );
    }

    GuildRoleUsageSnapshot {
        usages,
        supporter_role_id,
        reward_levels_by_role,
    }
}

/// Reusable helper returning every guild role's bot-config references across all 15 sources.
pub async fn collect_guild_role_usages(
    pool: &PgPool,
    gcfg: &ResolvedGuildConfig,
    app_config: &AppConfig,
    guild_id: u64,
) -> HashMap<u64, Vec<RoleBotUsageDto>> {
    collect_guild_role_usage_snapshot(pool, gcfg, app_config, guild_id)
        .await
        .usages
}

fn parse_actor_uid(actor: &StaffSession) -> Option<u64> {
    actor.user_id.parse::<u64>().ok().filter(|&id| id > 0)
}

fn audit_actor_uid(actor: &StaffSession) -> u64 {
    actor.user_id.parse::<u64>().unwrap_or(0)
}

struct LiveGuildRoleContext {
    handle: crate::state::DiscordHandle,
    guild_id: GuildId,
    guild_owner_id: UserId,
    bot_uid: UserId,
    actor_uid: Option<u64>,
    live_roles: HashMap<RoleId, Role>,
    bot_role_ids: Vec<RoleId>,
    actor_role_ids: Option<Vec<RoleId>>,
    everyone_perms: Permissions,
    bot_can_manage_roles: bool,
    bot_effective_perms: Permissions,
    bot_top_rank: Option<(i16, Reverse<u64>)>,
    actor_access: LiveActorRoleAccess,
}

async fn load_live_guild_role_context(
    state: &AppState,
    gid: u64,
    actor: &StaffSession,
) -> Result<LiveGuildRoleContext, ApiError> {
    let handle = state.discord_handle().await.ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Bot is currently offline. Reconnect to Discord before managing roles.",
        )
    })?;
    let guild_id = GuildId::new(gid);
    let bot_uid = handle.cache.current_user().id;
    let is_local_bypass =
        actor.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let actor_uid = parse_actor_uid(actor);
    let is_bot_owner = actor_uid.is_some_and(|uid| state.config.bot_owner_ids.contains(&uid));

    let (live_roles_res, live_bot_member_res, live_actor_member_res) = tokio::join!(
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        async {
            if is_local_bypass || is_bot_owner {
                return None;
            }
            match actor_uid {
                Some(uid) => Some(guild_id.member(&handle.http, UserId::new(uid)).await),
                None => None,
            }
        }
    );

    let live_roles_vec = live_roles_res.map_err(|err| {
        warn!(guild_id = gid, error = %err, "Failed to fetch live guild roles from Discord");
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Could not load live roles from Discord. Please try again.",
        )
    })?;
    let live_roles: HashMap<RoleId, Role> = live_roles_vec.into_iter().map(|r| (r.id, r)).collect();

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

    let bot_role_ids: Vec<RoleId> = match live_bot_member_res.ok() {
        Some(bm) => bm.roles.iter().copied().collect(),
        None => cached_bot_roles,
    };
    let actor_role_ids: Option<Vec<RoleId>> = if actor_is_privileged_owner {
        None
    } else {
        match live_actor_member_res {
            Some(Ok(am)) => Some(am.roles.iter().copied().collect()),
            Some(Err(serenity::Error::Http(ref err)))
                if matches!(
                    err.status_code(),
                    Some(
                        serenity::http::StatusCode::NOT_FOUND
                            | serenity::http::StatusCode::FORBIDDEN
                    )
                ) =>
            {
                // [STUDIO-05] Actor is confirmed absent or forbidden in this server — fail closed
                // and NEVER fall back to stale cached actor roles.
                None
            }
            Some(Err(err)) => {
                warn!(
                    guild_id = gid,
                    actor_uid = ?actor_uid,
                    error = %err,
                    "Failed to fetch live acting member for Role Studio mutation"
                );
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Could not verify your live Discord permissions right now. Please try again.",
                ));
            }
            None => None,
        }
    };

    let everyone_role_id = RoleId::new(gid);
    let everyone_perms = live_roles
        .get(&everyone_role_id)
        .map(|r| r.permissions)
        .unwrap_or_else(Permissions::empty);

    let compute_perms_and_rank =
        |role_ids: &[RoleId]| -> (Permissions, Option<(i16, Reverse<u64>)>) {
            let mut perms = everyone_perms;
            let mut top_rank: Option<(i16, Reverse<u64>)> = None;
            for rid in role_ids {
                if let Some(r) = live_roles.get(rid) {
                    perms |= r.permissions;
                    let rank = (r.position, Reverse(r.id.get()));
                    if top_rank.is_none_or(|cur| rank > cur) {
                        top_rank = Some(rank);
                    }
                }
            }
            (perms, top_rank)
        };

    let (raw_bot_perms, bot_top_rank) = compute_perms_and_rank(&bot_role_ids);
    let bot_effective_perms = if bot_uid == guild_owner_id || raw_bot_perms.administrator() {
        Permissions::all()
    } else {
        raw_bot_perms
    };
    let bot_can_manage_roles = bot_effective_perms.administrator()
        || bot_effective_perms.contains(Permissions::MANAGE_ROLES);

    let (actor_raw_perms, actor_top_rank) = match actor_role_ids.as_deref() {
        Some(ids) => {
            let (p, rank) = compute_perms_and_rank(ids);
            (Some(p), rank)
        }
        None => (None, None),
    };
    let actor_access = evaluate_actor_role_access(
        is_local_bypass,
        is_bot_owner,
        is_guild_owner,
        actor_raw_perms,
        actor_top_rank,
    );

    Ok(LiveGuildRoleContext {
        handle,
        guild_id,
        guild_owner_id,
        bot_uid,
        actor_uid,
        live_roles,
        bot_role_ids,
        actor_role_ids,
        everyone_perms,
        bot_can_manage_roles,
        bot_effective_perms,
        bot_top_rank,
        actor_access,
    })
}

/// `POST /api/roles` — create a new Discord role with strict RBAC, permission-ceiling,
/// and non-fatal post-create positioning.
pub async fn create_role(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(payload): Json<CreateRoleRequest>,
) -> Result<(StatusCode, Json<CreateRoleResponse>), ApiError> {
    let gid = actor.require_guild_id()?;

    // Run stateless input checks before hitting Discord so bad input returns 400 even offline.
    let _ = validate_role_name(&payload.name)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    let _ = validate_role_color(payload.color.unwrap_or(0))
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    if let Some(raw_perms) = payload.permissions.as_deref() {
        let perms = parse_strict_permissions(raw_perms)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
        if perms.administrator() && !payload.confirm_administrator {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Granting Administrator requires explicit confirmation (confirm_administrator=true).",
            ));
        }
    }
    if let Some(pos) = payload.position
        && pos < 1
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Role position must be 1 or higher (above @everyone).",
        ));
    }

    let ctx = load_live_guild_role_context(&state, gid, &actor).await?;
    let validated = validate_create_role_guard(
        &payload,
        ctx.live_roles.len(),
        ctx.bot_can_manage_roles,
        ctx.bot_effective_perms,
        ctx.bot_top_rank.map(|(p, _)| p),
        ctx.actor_access,
    )
    .map_err(|(status, msg)| ApiError::new(status, msg))?;

    if validated.permissions.administrator() {
        let step_up_token = extract_step_up_token_from_headers(&headers);
        let target_id = format!("create:{}", validated.name);
        require_and_consume_step_up_token(
            &state,
            &actor,
            gid,
            db::step_up::StepUpAction::RoleGrantAdministrator,
            &target_id,
            step_up_token.as_deref(),
        )
        .await?;
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!("Role created from Staff Dashboard by {}.", actor.username),
        512,
    );
    // Do NOT chain `.position(...)` onto `EditRole`: Serenity runs a second HTTP call and fails
    // the entire request if positioning fails even though Discord already created the role.
    let builder = EditRole::new()
        .name(&validated.name)
        .colour(Colour::new(validated.color))
        .hoist(validated.hoist)
        .mentionable(validated.mentionable)
        .permissions(validated.permissions)
        .audit_log_reason(&audit_reason);

    let mut created = ctx
        .guild_id
        .create_role(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(guild_id = gid, error = %err, "Discord rejected create_role");
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected creating this role. Verify the bot has Manage Roles and is below the 250-role limit.",
            )
        })?;

    let mut position_warning: Option<String> = None;
    if let Some(target_pos) = validated.position {
        match ctx
            .guild_id
            .edit_role_positions(
                &ctx.handle.http,
                [(created.id, target_pos)],
                Some(&audit_reason),
            )
            .await
        {
            Ok(updated_roles) => {
                if let Some(updated) = updated_roles.iter().find(|r| r.id == created.id) {
                    created.position = updated.position;
                } else {
                    created.position = target_pos;
                }
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    role_id = created.id.get(),
                    target_pos,
                    error = %err,
                    "Role was created, but post-create positioning failed"
                );
                position_warning = Some(format!(
                    "Role @{} was created, but positioning it to #{target_pos} failed in Discord. You can reorder it in Reorder & Priority.",
                    created.name
                ));
            }
        }
    }

    let summary_dto = role_to_summary_dto(&created);
    let (granted_permissions, granted_permissions_count) =
        bounded_permission_names(created.permissions);
    let detail = format!(
        "Created role @{} (color={}, hoist={}, mentionable={}, perms={})",
        created.name,
        summary_dto.color_hex,
        created.hoist(),
        created.mentionable(),
        summary_dto.permission_count
    );

    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "role_created",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record role_created moderation log");
    }

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Roles,
            "roles.role_created",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            created.id.get(),
            format!("@{}", created.name),
        )
        .details(serde_json::json!({
            "name": created.name.as_str(),
            "color_hex": summary_dto.color_hex,
            "hoist": created.hoist(),
            "mentionable": created.mentionable(),
            "position": created.position,
            "permissions_bits": created.permissions.bits().to_string(),
            "granted_permissions": granted_permissions,
            "granted_permissions_count": granted_permissions_count,
            "position_warning": position_warning,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        role_id = created.id.get(),
        role_name = %created.name,
        "Created Discord role from Role Studio"
    );

    Ok((
        StatusCode::CREATED,
        Json(CreateRoleResponse {
            ok: true,
            role: summary_dto,
            position_warning,
        }),
    ))
}

/// `PATCH /api/roles/{role_id}` — edit a role's appearance and/or base permissions,
/// with strict `@everyone` protection and per-bit ceiling enforcement.
pub async fn update_role(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(role_id_raw): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<UpdateRoleRequest>,
) -> Result<Json<UpdateRoleResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let role_id = RoleId::new(
        parse_snowflake(&role_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get(),
    );

    if payload.name.is_none()
        && payload.color.is_none()
        && payload.hoist.is_none()
        && payload.mentionable.is_none()
        && payload.permissions.is_none()
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Provide at least one role field to update.",
        ));
    }

    let is_everyone = role_id.get() == gid;
    if is_everyone
        && (payload.name.is_some()
            || payload.color.is_some()
            || payload.hoist.is_some()
            || payload.mentionable.is_some())
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Only base server permissions can be edited on @everyone.",
        ));
    }
    if let Some(raw_name) = payload.name.as_deref() {
        let _ = validate_role_name(raw_name)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }
    if let Some(color) = payload.color {
        let _ = validate_role_color(color)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }
    if let Some(raw_perms) = payload.permissions.as_deref() {
        let parsed = parse_strict_permissions(raw_perms)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
        if is_everyone && parsed.administrator() {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Administrator cannot be granted to @everyone.",
            ));
        }
    }

    let ctx = load_live_guild_role_context(&state, gid, &actor).await?;
    let current_role = ctx.live_roles.get(&role_id).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "Role not found in this Discord server.",
        )
    })?;
    let target_snap = RoleGuardSnapshot::from_role(current_role);

    let validated = validate_update_role_guard(
        gid,
        &target_snap,
        &payload,
        ctx.bot_can_manage_roles,
        ctx.bot_effective_perms,
        ctx.bot_top_rank,
        ctx.actor_access,
    )
    .map_err(|(status, msg)| ApiError::new(status, msg))?;

    if validated.changed_fields.is_empty() {
        return Ok(Json(UpdateRoleResponse {
            ok: true,
            role: role_to_summary_dto(current_role),
            changed_fields: vec![],
        }));
    }

    // [CHAOS-04 / GAME-04] Reject adding elevated/dangerous permissions to bot-bound cosmetic,
    // reward, self-role, or Waiting Room isolation roles so automated grant/expiry/revocation
    // guards cannot be broken and leave roles permanently stranded on members.
    if validated
        .added_permissions
        .intersects(bot_managed_cosmetic_blocked_permissions())
    {
        let gcfg = state.guild_config(gid).await;
        let usages_map = collect_guild_role_usages(&state.pool, &gcfg, &state.config, gid).await;
        let role_usages = usages_map
            .get(&role_id.get())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        validate_bot_bound_role_permission_additions(
            &target_snap.name,
            validated.added_permissions,
            role_usages,
        )
        .map_err(|(status, code, msg)| ApiError::with_code(status, code, msg))?;
    }

    if validated.added_permissions.administrator() {
        let step_up_token = extract_step_up_token_from_headers(&headers);
        let target_id = role_id.get().to_string();
        require_and_consume_step_up_token(
            &state,
            &actor,
            gid,
            db::step_up::StepUpAction::RoleGrantAdministrator,
            &target_id,
            step_up_token.as_deref(),
        )
        .await?;
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!("Role updated from Staff Dashboard by {}.", actor.username),
        512,
    );
    let mut builder = EditRole::new().audit_log_reason(&audit_reason);
    if let Some(ref name) = validated.name {
        builder = builder.name(name);
    }
    if let Some(color) = validated.color {
        builder = builder.colour(Colour::new(color));
    }
    if let Some(hoist) = validated.hoist {
        builder = builder.hoist(hoist);
    }
    if let Some(mentionable) = validated.mentionable {
        builder = builder.mentionable(mentionable);
    }
    // Only include `.permissions(...)` when permissions actually changed so Discord never rejects
    // unrelated name/color edits on roles holding permission bits outside the bot's ceiling.
    if let Some(perms) = validated.permissions {
        builder = builder.permissions(perms);
    }

    let updated = ctx
        .guild_id
        .edit_role(&ctx.handle.http, role_id, builder)
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                role_id = role_id.get(),
                error = %err,
                "Discord rejected edit_role"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected updating this role. Verify the bot sits above the role and holds all modified permissions.",
            )
        })?;

    let summary_dto = role_to_summary_dto(&updated);
    let (added_permissions, added_permissions_count) =
        bounded_permission_names(validated.added_permissions);
    let (removed_permissions, removed_permissions_count) =
        bounded_permission_names(validated.removed_permissions);
    let detail = format!(
        "Updated role @{} (changed: {})",
        updated.name,
        validated.changed_fields.join(", ")
    );

    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "role_updated",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record role_updated moderation log");
    }

    let before_json = serde_json::json!({
        "name": target_snap.name,
        "color_hex": format_role_color_hex(target_snap.color),
        "hoist": target_snap.hoist,
        "mentionable": target_snap.mentionable,
        "permissions_bits": target_snap.permissions.bits().to_string(),
    });
    let after_json = serde_json::json!({
        "name": updated.name.as_str(),
        "color_hex": summary_dto.color_hex,
        "hoist": updated.hoist(),
        "mentionable": updated.mentionable(),
        "permissions_bits": updated.permissions.bits().to_string(),
    });

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Roles,
            "roles.role_updated",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            updated.id.get(),
            format!("@{}", updated.name),
        )
        .details(serde_json::json!({
            "is_everyone": is_everyone,
            "changed_fields": validated.changed_fields,
            "before": before_json,
            "after": after_json,
            "added_permissions": added_permissions,
            "removed_permissions": removed_permissions,
            "added_permissions_count": added_permissions_count,
            "removed_permissions_count": removed_permissions_count,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        role_id = updated.id.get(),
        changed = ?validated.changed_fields,
        "Updated Discord role from Role Studio"
    );

    Ok(Json(UpdateRoleResponse {
        ok: true,
        role: summary_dto,
        changed_fields: validated.changed_fields,
    }))
}

/// `POST /api/roles/{role_id}/clone` — clone an existing role with permission-ceiling checks
/// and optional bounded channel overwrite copying.
pub async fn clone_role(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(role_id_raw): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<CloneRoleRequest>,
) -> Result<(StatusCode, Json<CloneRoleResponse>), ApiError> {
    let gid = actor.require_guild_id()?;
    let src_role_id = RoleId::new(
        parse_snowflake(&role_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get(),
    );

    if src_role_id.get() == gid {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The @everyone role cannot be cloned.",
        ));
    }
    if let Some(raw_name) = payload.name.as_deref() {
        let _ = validate_role_name(raw_name)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }
    if let Some(color) = payload.color {
        let _ = validate_role_color(color)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;
    }
    if let Some(pos) = payload.position
        && pos < 1
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Role position must be 1 or higher (above @everyone).",
        ));
    }

    let ctx = load_live_guild_role_context(&state, gid, &actor).await?;
    let source_role = ctx.live_roles.get(&src_role_id).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "Source role not found in this Discord server.",
        )
    })?;
    let source_snap = RoleGuardSnapshot::from_role(source_role);

    let validated = validate_clone_role_guard(
        gid,
        &source_snap,
        &payload,
        ctx.live_roles.len(),
        ctx.bot_can_manage_roles,
        ctx.bot_effective_perms,
        ctx.bot_top_rank.map(|(p, _)| p),
        ctx.actor_access,
    )
    .map_err(|(status, msg)| ApiError::new(status, msg))?;

    if validated.permissions.administrator() {
        let step_up_token = extract_step_up_token_from_headers(&headers);
        let target_id = format!("clone:{}", src_role_id.get());
        require_and_consume_step_up_token(
            &state,
            &actor,
            gid,
            db::step_up::StepUpAction::RoleGrantAdministrator,
            &target_id,
            step_up_token.as_deref(),
        )
        .await?;
    }

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!(
            "Role cloned from @{} via Staff Dashboard by {}.",
            source_snap.name, actor.username
        ),
        512,
    );
    let builder = EditRole::new()
        .name(&validated.name)
        .colour(Colour::new(validated.color))
        .hoist(validated.hoist)
        .mentionable(validated.mentionable)
        .permissions(validated.permissions)
        .audit_log_reason(&audit_reason);

    let mut created = ctx
        .guild_id
        .create_role(&ctx.handle.http, builder)
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                source_role_id = src_role_id.get(),
                error = %err,
                "Discord rejected create_role during clone"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected cloning this role. Verify the bot has Manage Roles and holds all permissions on the source role.",
            )
        })?;

    let mut position_warning: Option<String> = None;
    if let Some(target_pos) = validated.position {
        match ctx
            .guild_id
            .edit_role_positions(
                &ctx.handle.http,
                [(created.id, target_pos)],
                Some(&audit_reason),
            )
            .await
        {
            Ok(updated_roles) => {
                if let Some(updated) = updated_roles.iter().find(|r| r.id == created.id) {
                    created.position = updated.position;
                } else {
                    created.position = target_pos;
                }
            }
            Err(err) => {
                warn!(
                    guild_id = gid,
                    role_id = created.id.get(),
                    target_pos,
                    error = %err,
                    "Cloned role created, but post-create positioning failed"
                );
                position_warning = Some(format!(
                    "Role @{} was cloned, but positioning it to #{target_pos} failed in Discord.",
                    created.name
                ));
            }
        }
    }

    let mut overwrites_copied = 0usize;
    let mut overwrites_skipped = 0usize;
    let mut skipped_unviewable_count = 0usize;
    let mut overwrites_failed = 0usize;
    let mut overwrite_failures: Vec<CloneOverwriteFailureDto> = Vec::new();

    if payload.copy_overwrites {
        struct ChannelOverwriteCopyTask {
            channel_id: ChannelId,
            channel_name: String,
            allow: Permissions,
            deny: Permissions,
            overwrites: Vec<PermissionOverwrite>,
        }

        // [MOD-03 / CHAOS-03] Load active /lock snapshots for `src_role_id` so cloning a role
        // while a channel is locked copies its pre-lock overwrite (or skips temporary lock-only
        // overwrites) instead of permanently baking a temporary mute into the cloned role.
        let locked_rows = db::channel_locks::list_locked_channels(&state.pool, gid)
            .await
            .unwrap_or_default();
        let mut src_role_lock_snaps: HashMap<ChannelId, db::channel_locks::ChannelLockSnapshot> =
            HashMap::new();
        for row in locked_rows {
            if !row.is_thread
                && let Some(cid_nz) = from_db_id(row.channel_id)
                && let Ok(snaps) =
                    db::channel_locks::get_lock_snapshots(&state.pool, gid, cid_nz.get()).await
                && let Some(snap) = snaps
                    .into_iter()
                    .find(|s| from_db_id(s.role_id).is_some_and(|r| r.get() == src_role_id.get()))
            {
                src_role_lock_snaps.insert(ChannelId::new(cid_nz.get()), snap);
            }
        }

        // Prefer live guild channels from Discord REST, falling back to cached viewable channels.
        let live_channels_opt = ctx.guild_id.channels(&ctx.handle.http).await.ok();
        let matching_channels: Vec<ChannelOverwriteCopyTask> = match live_channels_opt {
            Some(live_channels) => {
                let mut list = Vec::new();
                for ch in live_channels.into_iter() {
                    if let Some(ow) = ch.permission_overwrites.iter().find(|ow| {
                        ow.kind == PermissionOverwriteType::Role(src_role_id)
                            && !(ow.allow.is_empty() && ow.deny.is_empty())
                    }) {
                        list.push(ChannelOverwriteCopyTask {
                            channel_id: ch.id,
                            channel_name: ch.base.name.to_string(),
                            allow: ow.allow,
                            deny: ow.deny,
                            overwrites: ch.permission_overwrites.to_vec(),
                        });
                    }
                }
                list.sort_by_key(|t| t.channel_id.get());
                list
            }
            None => ctx
                .handle
                .cache
                .guild(ctx.guild_id)
                .map(|g| {
                    let mut list = Vec::new();
                    for ch in g.viewable_channels.iter() {
                        if let Some(ow) = ch.permission_overwrites.iter().find(|ow| {
                            ow.kind == PermissionOverwriteType::Role(src_role_id)
                                && !(ow.allow.is_empty() && ow.deny.is_empty())
                        }) {
                            list.push(ChannelOverwriteCopyTask {
                                channel_id: ch.id,
                                channel_name: ch.base.name.to_string(),
                                allow: ow.allow,
                                deny: ow.deny,
                                overwrites: ch.permission_overwrites.to_vec(),
                            });
                        }
                    }
                    list.sort_by_key(|t| t.channel_id.get());
                    list
                })
                .unwrap_or_default(),
        };

        let everyone_role_id = RoleId::new(gid);
        let mut eligible_tasks = Vec::new();
        let mut viewable_seen = 0usize;

        for mut task in matching_channels {
            // [STUDIO-03] Check actor VIEW_CHANNEL FIRST before cap or bot checks so private
            // channel IDs and names are NEVER disclosed in `overwrite_failures`.
            let actor_ch_perms_opt =
                if ctx.actor_access.actor_unrestricted || ctx.actor_access.actor_is_discord_admin {
                    Some(Permissions::all())
                } else if let (Some(uid), Some(a_roles)) =
                    (ctx.actor_uid, ctx.actor_role_ids.as_deref())
                {
                    let perms = compute_live_member_channel_permissions(
                        ctx.guild_owner_id,
                        everyone_role_id,
                        ctx.everyone_perms,
                        &ctx.live_roles,
                        UserId::new(uid),
                        a_roles,
                        &task.overwrites,
                    );
                    if perms.administrator() || perms.contains(Permissions::VIEW_CHANNEL) {
                        Some(perms)
                    } else {
                        None
                    }
                } else {
                    None
                };

            let Some(actor_ch_perms) = actor_ch_perms_opt else {
                overwrites_skipped += 1;
                skipped_unviewable_count += 1;
                continue;
            };

            // [MOD-03 / CHAOS-03] Strip temporary /lock bits back to pre-lock snapshot; if the
            // overwrite only existed because of the active lock, skip copying it cleanly.
            let Some((eff_allow, eff_deny)) = prepare_clone_overwrite_for_locked_channel(
                task.allow,
                task.deny,
                src_role_lock_snaps.get(&task.channel_id),
            ) else {
                overwrites_skipped += 1;
                continue;
            };
            task.allow = eff_allow;
            task.deny = eff_deny;

            if viewable_seen >= MAX_CLONE_OVERWRITE_CHANNELS {
                overwrites_skipped += 1;
                if overwrite_failures.len() < 50 {
                    overwrite_failures.push(CloneOverwriteFailureDto {
                        channel_id: task.channel_id.get().to_string(),
                        channel_name: task.channel_name,
                        reason: format!(
                            "Skipped because the channel overwrite copy cap ({MAX_CLONE_OVERWRITE_CHANNELS}) was reached."
                        ),
                    });
                }
                continue;
            }
            viewable_seen += 1;

            // [STUDIO-02] Enforce BOTH allow and deny permission bits against bot & actor ceilings.
            let required_bits = task.allow | task.deny;

            let bot_ch_perms = compute_live_member_channel_permissions(
                ctx.guild_owner_id,
                everyone_role_id,
                ctx.everyone_perms,
                &ctx.live_roles,
                ctx.bot_uid,
                &ctx.bot_role_ids,
                &task.overwrites,
            );
            let bot_ok = bot_ch_perms.administrator()
                || (bot_ch_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_ROLES)
                    && bot_ch_perms.contains(required_bits));
            if !bot_ok {
                overwrites_skipped += 1;
                if overwrite_failures.len() < 50 {
                    overwrite_failures.push(CloneOverwriteFailureDto {
                        channel_id: task.channel_id.get().to_string(),
                        channel_name: task.channel_name,
                        reason: "Bot lacks View Channel, Manage Permissions, or a permission referenced by this overwrite in this channel.".to_string(),
                    });
                }
                continue;
            }

            let actor_ok = actor_ch_perms.administrator()
                || (actor_ch_perms.contains(Permissions::VIEW_CHANNEL | Permissions::MANAGE_ROLES)
                    && actor_ch_perms.contains(required_bits));
            if !actor_ok {
                overwrites_skipped += 1;
                if overwrite_failures.len() < 50 {
                    overwrite_failures.push(CloneOverwriteFailureDto {
                        channel_id: task.channel_id.get().to_string(),
                        channel_name: task.channel_name,
                        reason: "Your Discord account lacks Manage Permissions or a permission referenced by this overwrite in this channel.".to_string(),
                    });
                }
                continue;
            }

            eligible_tasks.push(task);
        }

        let http = &ctx.handle.http;
        let new_role_id = created.id;
        let ow_reason = &audit_reason;

        let results = stream::iter(eligible_tasks.into_iter().map(|task| async move {
            let res = task
                .channel_id
                .create_permission(
                    http,
                    PermissionOverwrite {
                        allow: task.allow,
                        deny: task.deny,
                        kind: PermissionOverwriteType::Role(new_role_id),
                    },
                    Some(ow_reason),
                )
                .await;
            (task.channel_id, task.channel_name, res)
        }))
        .buffer_unordered(CLONE_OVERWRITE_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

        for (cid, cname, res) in results {
            match res {
                Ok(()) => overwrites_copied += 1,
                Err(err) => {
                    warn!(
                        guild_id = gid,
                        channel_id = cid.get(),
                        new_role_id = created.id.get(),
                        error = %err,
                        "Failed to copy channel permission overwrite during role clone"
                    );
                    overwrites_failed += 1;
                    if overwrite_failures.len() < 50 {
                        overwrite_failures.push(CloneOverwriteFailureDto {
                            channel_id: cid.get().to_string(),
                            channel_name: cname,
                            reason: "Discord rejected copying this channel permission overwrite."
                                .to_string(),
                        });
                    }
                }
            }
        }
    }

    let summary_dto = role_to_summary_dto(&created);
    let detail = if payload.copy_overwrites {
        format!(
            "Cloned role @{} as @{} (overwrites copied={}, skipped={}, failed={})",
            source_snap.name,
            created.name,
            overwrites_copied,
            overwrites_skipped,
            overwrites_failed
        )
    } else {
        format!("Cloned role @{} as @{}", source_snap.name, created.name)
    };

    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "role_cloned",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record role_cloned moderation log");
    }

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Roles,
            "roles.role_cloned",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            created.id.get(),
            format!("@{}", created.name),
        )
        .details(serde_json::json!({
            "source_role_id": source_snap.id.to_string(),
            "source_role_name": source_snap.name,
            "copy_overwrites": payload.copy_overwrites,
            "overwrites_copied": overwrites_copied,
            "overwrites_skipped": overwrites_skipped,
            "skipped_unviewable_count": skipped_unviewable_count,
            "overwrites_failed": overwrites_failed,
            "color_hex": summary_dto.color_hex,
            "hoist": created.hoist(),
            "mentionable": created.mentionable(),
            "permissions_bits": created.permissions.bits().to_string(),
            "position_warning": position_warning,
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        source_role_id = source_snap.id,
        new_role_id = created.id.get(),
        overwrites_copied,
        overwrites_skipped,
        overwrites_failed,
        "Cloned Discord role from Role Studio"
    );

    Ok((
        StatusCode::CREATED,
        Json(CloneRoleResponse {
            ok: true,
            role: summary_dto,
            overwrites_copied,
            overwrites_skipped,
            skipped_unviewable_count,
            overwrite_failures,
            position_warning,
        }),
    ))
}

/// Strip a deleted snowflake ID from a JSON array string (preserving whether entries are strings
/// or numbers). Returns `Some(updated_json)` only if at least one matching entry was removed.
pub(super) fn strip_id_from_json_array(raw: &str, target_id: u64) -> Option<String> {
    let serde_json::Value::Array(items) = serde_json::from_str::<serde_json::Value>(raw).ok()?
    else {
        return None;
    };
    let mut removed = false;
    let mut kept = Vec::with_capacity(items.len());
    for item in items {
        let matches = match &item {
            serde_json::Value::String(s) => s.trim().parse::<u64>().ok() == Some(target_id),
            serde_json::Value::Number(n) => n.as_u64() == Some(target_id),
            _ => false,
        };
        if matches {
            removed = true;
        } else {
            kept.push(item);
        }
    }
    if !removed {
        return None;
    }
    serde_json::to_string(&kept).ok()
}

/// `[CHAOS-07]` Clean up all dangling bot-configuration references to a deleted Discord role
/// inside a single transaction so background jobs and commands never fail against a deleted role.
async fn cleanup_deleted_role_config_refs(
    pool: &PgPool,
    gcfg: &ResolvedGuildConfig,
    guild_id: u64,
    role_id: u64,
) -> sqlx::Result<Vec<String>> {
    let gid_i64 = guild_id as i64;
    let rid_i64 = role_id as i64;
    let mut cleaned = Vec::new();
    let mut tx = pool.begin().await?;

    let gcfg_refs_role = gcfg.approval_unapproved_role_id == Some(role_id)
        || gcfg.approval_member_role_id == Some(role_id)
        || gcfg.welcome_wagon_role_id == Some(role_id)
        || gcfg.welcome_new_in_town_role_id == Some(role_id)
        || gcfg.tomato_splatted_role_id == Some(role_id)
        || gcfg.flag_moderator_role_ids.contains(&role_id);
    if gcfg_refs_role {
        sqlx::query(
            "INSERT INTO guild_settings (guild_id) VALUES ($1) ON CONFLICT (guild_id) DO NOTHING",
        )
        .bind(gid_i64)
        .execute(&mut *tx)
        .await?;
    }

    type GuildSettingsRoleRow = (
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
    );
    if let Some((
        mut approval_unapproved_role_id,
        mut approval_member_role_id,
        mut welcome_wagon_role_id,
        mut welcome_new_in_town_role_id,
        mut tomato_splatted_role_id,
        mut flag_moderator_role_ids,
        cleared_raw,
    )) = sqlx::query_as::<_, GuildSettingsRoleRow>(
        r#"
        SELECT approval_unapproved_role_id,
               approval_member_role_id,
               welcome_wagon_role_id,
               welcome_new_in_town_role_id,
               tomato_splatted_role_id,
               flag_moderator_role_ids,
               cleared_fields
        FROM guild_settings
        WHERE guild_id = $1
        FOR UPDATE
        "#,
    )
    .bind(gid_i64)
    .fetch_optional(&mut *tx)
    .await?
    {
        let mut cleared_set: BTreeSet<String> = cleared_raw
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut gs_dirty = false;
        let mut disable_splatted = false;

        if approval_unapproved_role_id == Some(rid_i64)
            || gcfg.approval_unapproved_role_id == Some(role_id)
        {
            approval_unapproved_role_id = None;
            cleared_set.insert("approval_unapproved_role_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.approval_unapproved_role_id".to_string());
        }
        if approval_member_role_id == Some(rid_i64) || gcfg.approval_member_role_id == Some(role_id)
        {
            approval_member_role_id = None;
            cleared_set.insert("approval_member_role_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.approval_member_role_id".to_string());
        }
        if welcome_wagon_role_id == Some(rid_i64) || gcfg.welcome_wagon_role_id == Some(role_id) {
            welcome_wagon_role_id = None;
            cleared_set.insert("welcome_wagon_role_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.welcome_wagon_role_id".to_string());
        }
        if welcome_new_in_town_role_id == Some(rid_i64)
            || gcfg.welcome_new_in_town_role_id == Some(role_id)
        {
            welcome_new_in_town_role_id = None;
            cleared_set.insert("welcome_new_in_town_role_id".to_string());
            gs_dirty = true;
            cleaned.push("guild_settings.welcome_new_in_town_role_id".to_string());
        }
        if tomato_splatted_role_id == Some(rid_i64) || gcfg.tomato_splatted_role_id == Some(role_id)
        {
            tomato_splatted_role_id = None;
            cleared_set.insert("tomato_splatted_role_id".to_string());
            disable_splatted = true;
            gs_dirty = true;
            cleaned.push("guild_settings.tomato_splatted_role_id".to_string());
        }
        if let Some(raw_flags) = flag_moderator_role_ids.as_deref() {
            if let Some(updated) = strip_id_from_json_array(raw_flags, role_id) {
                flag_moderator_role_ids = Some(updated);
                gs_dirty = true;
                cleaned.push("guild_settings.flag_moderator_role_ids".to_string());
            }
        } else if gcfg.flag_moderator_role_ids.contains(&role_id) {
            let mut remaining: Vec<String> = gcfg
                .flag_moderator_role_ids
                .iter()
                .copied()
                .filter(|&id| id != role_id)
                .map(|id| id.to_string())
                .collect();
            remaining.sort();
            flag_moderator_role_ids =
                Some(serde_json::to_string(&remaining).unwrap_or_else(|_| "[]".to_string()));
            gs_dirty = true;
            cleaned.push("guild_settings.flag_moderator_role_ids".to_string());
        }

        if gs_dirty {
            let cleared_vec: Vec<String> = cleared_set.into_iter().collect();
            let cleared_json = if cleared_vec.is_empty() {
                None
            } else {
                serde_json::to_string(&cleared_vec).ok()
            };
            sqlx::query(
                r#"
                UPDATE guild_settings
                SET approval_unapproved_role_id = $2,
                    approval_member_role_id = $3,
                    welcome_wagon_role_id = $4,
                    welcome_new_in_town_role_id = $5,
                    tomato_splatted_role_id = $6,
                    tomato_splatted_role_enabled = CASE
                        WHEN $7 THEN FALSE
                        ELSE tomato_splatted_role_enabled
                    END,
                    flag_moderator_role_ids = $8,
                    cleared_fields = $9,
                    updated_at = utc_now_iso()
                WHERE guild_id = $1
                "#,
            )
            .bind(gid_i64)
            .bind(approval_unapproved_role_id)
            .bind(approval_member_role_id)
            .bind(welcome_wagon_role_id)
            .bind(welcome_new_in_town_role_id)
            .bind(tomato_splatted_role_id)
            .bind(disable_splatted)
            .bind(flag_moderator_role_ids)
            .bind(cleared_json)
            .execute(&mut *tx)
            .await?;
        }
    }

    if sqlx::query(
        "UPDATE donation_settings SET supporter_role_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND supporter_role_id = $2",
    )
    .bind(gid_i64)
    .bind(rid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("donation_settings.supporter_role_id".to_string());
    }

    if sqlx::query("DELETE FROM level_role_rewards WHERE guild_id = $1 AND role_id = $2")
        .bind(gid_i64)
        .bind(rid_i64)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        cleaned.push("level_role_rewards".to_string());
    }

    if sqlx::query("DELETE FROM xp_role_multipliers WHERE guild_id = $1 AND role_id = $2")
        .bind(gid_i64)
        .bind(rid_i64)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        cleaned.push("xp_role_multipliers".to_string());
    }

    if let Some((excluded_raw,)) = sqlx::query_as::<_, (String,)>(
        "SELECT excluded_role_ids FROM xp_settings WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid_i64)
    .fetch_optional(&mut *tx)
    .await?
        && let Some(updated) = strip_id_from_json_array(&excluded_raw, role_id)
    {
        sqlx::query(
            "UPDATE xp_settings SET excluded_role_ids = $2, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(gid_i64)
        .bind(updated)
        .execute(&mut *tx)
        .await?;
        cleaned.push("xp_settings.excluded_role_ids".to_string());
    }

    if sqlx::query("DELETE FROM self_role_options WHERE guild_id = $1 AND role_id = $2")
        .bind(gid_i64)
        .bind(rid_i64)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        cleaned.push("self_role_options".to_string());
    }

    if sqlx::query(
        "UPDATE onboarding_census_options SET role_id = NULL WHERE guild_id = $1 AND role_id = $2",
    )
    .bind(gid_i64)
    .bind(rid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("onboarding_census_options.role_id".to_string());
    }

    if sqlx::query(
        "UPDATE qa_settings SET helper_role_id = NULL, updated_at = utc_now_iso() WHERE guild_id = $1 AND helper_role_id = $2",
    )
    .bind(gid_i64)
    .bind(rid_i64)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        > 0
    {
        cleaned.push("qa_settings.helper_role_id".to_string());
    }

    if let Some((ping_raw,)) = sqlx::query_as::<_, (String,)>(
        "SELECT ping_role_ids FROM ask_mod_settings WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid_i64)
    .fetch_optional(&mut *tx)
    .await?
        && let Some(updated) = strip_id_from_json_array(&ping_raw, role_id)
    {
        sqlx::query(
            "UPDATE ask_mod_settings SET ping_role_ids = $2, updated_at = utc_now_iso() WHERE guild_id = $1",
        )
        .bind(gid_i64)
        .bind(updated)
        .execute(&mut *tx)
        .await?;
        cleaned.push("ask_mod_settings.ping_role_ids".to_string());
    }

    let automod_rows = sqlx::query_as::<_, (i64, String)>(
        "SELECT id, exempt_role_ids FROM automod_rules WHERE guild_id = $1 FOR UPDATE",
    )
    .bind(gid_i64)
    .fetch_all(&mut *tx)
    .await?;
    let mut automod_cleaned = false;
    for (rule_id, exempt_raw) in automod_rows {
        if let Some(updated) = strip_id_from_json_array(&exempt_raw, role_id) {
            sqlx::query(
                "UPDATE automod_rules SET exempt_role_ids = $2, updated_at = utc_now_iso() WHERE id = $1",
            )
            .bind(rule_id)
            .bind(updated)
            .execute(&mut *tx)
            .await?;
            automod_cleaned = true;
        }
    }
    if automod_cleaned {
        cleaned.push("automod_rules.exempt_role_ids".to_string());
    }

    if sqlx::query("DELETE FROM channel_locks WHERE guild_id = $1 AND role_id = $2")
        .bind(gid_i64)
        .bind(rid_i64)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        cleaned.push("channel_locks".to_string());
    }

    tx.commit().await?;
    Ok(cleaned)
}

/// `DELETE /api/roles/{role_id}?confirm=true&acknowledge_bot_usage=false` — delete a custom role
/// after verifying hierarchy, managed status, and active bot-configuration references.
pub async fn delete_role(
    AdminAuth(actor): AdminAuth,
    State(state): State<AppState>,
    Path(role_id_raw): Path<String>,
    Query(query): Query<DeleteRoleQuery>,
    headers: HeaderMap,
) -> Result<Json<DeleteRoleResponse>, ApiError> {
    let gid = actor.require_guild_id()?;
    let role_id = RoleId::new(
        parse_snowflake(&role_id_raw)
            .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Role ID: {msg}")))?
            .get(),
    );

    if !query.confirm {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Deleting a role requires confirm=true.",
        ));
    }
    if role_id.get() == gid {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "The @everyone role cannot be deleted.",
        ));
    }

    let gcfg = state.guild_config(gid).await;
    let (ctx_res, usages_map) = tokio::join!(
        load_live_guild_role_context(&state, gid, &actor),
        collect_guild_role_usages(&state.pool, &gcfg, &state.config, gid),
    );
    let ctx = ctx_res?;

    let target_role = ctx.live_roles.get(&role_id).ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "Role not found in this Discord server.",
        )
    })?;
    let target_snap = RoleGuardSnapshot::from_role(target_role);

    validate_delete_role_guard(
        gid,
        &target_snap,
        query.confirm,
        ctx.bot_can_manage_roles,
        ctx.bot_top_rank,
        ctx.actor_access,
    )
    .map_err(|(status, msg)| ApiError::new(status, msg))?;

    let bot_usages = usages_map.get(&role_id.get()).cloned().unwrap_or_default();
    let had_bot_usages = !bot_usages.is_empty();
    if had_bot_usages && !query.acknowledge_bot_usage {
        let modules_summary = bot_usages
            .iter()
            .map(|u| format!("{} ({})", u.label, u.module))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(ApiError::with_code(
            StatusCode::CONFLICT,
            "role_in_bot_use",
            format!(
                "Role @{} is currently linked to bot configuration: {modules_summary}. Pass acknowledge_bot_usage=true to confirm deletion.",
                target_snap.name
            ),
        ));
    }

    let step_up_token = extract_step_up_token_from_headers(&headers);
    let target_id = role_id.get().to_string();
    require_and_consume_step_up_token(
        &state,
        &actor,
        gid,
        db::step_up::StepUpAction::RoleDelete,
        &target_id,
        step_up_token.as_deref(),
    )
    .await?;

    let cached_member_count = ctx
        .handle
        .cache
        .guild(ctx.guild_id)
        .map(|g| {
            g.members
                .iter()
                .filter(|m| m.roles.contains(&role_id))
                .count()
        })
        .unwrap_or(0);

    let audit_reason = crate::bot::automod::clamp_discord_audit_reason(
        &format!("Role deleted from Staff Dashboard by {}.", actor.username),
        512,
    );
    ctx.guild_id
        .delete_role(&ctx.handle.http, role_id, Some(&audit_reason))
        .await
        .map_err(|err| {
            warn!(
                guild_id = gid,
                role_id = role_id.get(),
                error = %err,
                "Discord rejected delete_role"
            );
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Discord rejected deleting this role. Verify the bot sits above the role and has Manage Roles.",
            )
        })?;

    // [CHAOS-07] Clean up any dangling DB config references to the deleted role and invalidate the
    // guild config cache so background jobs and commands stop referencing the deleted role ID.
    let cleaned_config_refs =
        match cleanup_deleted_role_config_refs(&state.pool, &gcfg, gid, role_id.get()).await {
            Ok(refs) => refs,
            Err(err) => {
                warn!(
                    guild_id = gid,
                    role_id = role_id.get(),
                    error = %err,
                    "Failed to clean up dangling DB config references after deleting role"
                );
                Vec::new()
            }
        };
    state.invalidate_guild_config(gid);

    let color_hex = format_role_color_hex(target_snap.color);
    let detail = format!(
        "Deleted role @{} (position=#{}, cached_members={}, bot_linked={})",
        target_snap.name, target_snap.position, cached_member_count, had_bot_usages
    );

    if let Err(err) = db::moderation::record_action(
        &state.pool,
        gid,
        "role_deleted",
        None,
        None,
        audit_actor_uid(&actor),
        &detail,
    )
    .await
    {
        warn!(guild_id = gid, error = %err, "Failed to record role_deleted moderation log");
    }

    db::admin_audit::record(
        &state.pool,
        staff_audit_entry(
            &actor,
            gid,
            AuditCategory::Roles,
            "roles.role_deleted",
            &detail,
        )
        .target(
            AuditTargetType::Role,
            target_snap.id,
            format!("@{}", target_snap.name),
        )
        .details(serde_json::json!({
            "name": target_snap.name,
            "color_hex": color_hex,
            "position": target_snap.position,
            "member_count": cached_member_count,
            "had_bot_usages": had_bot_usages,
            "cleaned_config_refs": cleaned_config_refs,
            "permissions_bits": target_snap.permissions.bits().to_string(),
        })),
    )
    .await;

    info!(
        guild_id = gid,
        actor = %actor.username,
        role_id = target_snap.id,
        role_name = %target_snap.name,
        had_bot_usages,
        "Deleted Discord role from Role Studio"
    );

    Ok(Json(DeleteRoleResponse {
        ok: true,
        role_id: target_snap.id.to_string(),
        name: target_snap.name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_role(id: u64, pos: i16, perms: Permissions, managed: bool) -> RoleGuardSnapshot {
        RoleGuardSnapshot {
            id,
            name: format!("Role {id}"),
            color: 0x2F5233,
            position: pos,
            hoist: false,
            mentionable: false,
            managed,
            permissions: perms,
        }
    }

    #[test]
    fn permission_groups_partition_all_52_serenity_bits_without_overlap() {
        let masks = [
            ("general", PERM_GROUP_GENERAL, 10usize),
            ("membership", PERM_GROUP_MEMBERSHIP, 4usize),
            ("text", PERM_GROUP_TEXT, 15usize),
            ("voice", PERM_GROUP_VOICE, 13usize),
            ("moderation", PERM_GROUP_MODERATION, 8usize),
            ("events", PERM_GROUP_EVENTS, 2usize),
        ];

        let mut union = Permissions::empty();
        let mut total_bits = 0usize;
        for (name, mask, expected_count) in masks {
            assert_eq!(
                mask.bits().count_ones() as usize,
                expected_count,
                "group {name} count mismatch"
            );
            assert!(
                !union.intersects(mask),
                "group {name} overlaps another group"
            );
            union |= mask;
            total_bits += expected_count;
        }
        assert_eq!(total_bits, 52);
        assert_eq!(union, Permissions::all());

        let summary = summarize_permission_groups(Permissions::all());
        assert_eq!(summary.len(), 6);
        assert!(summary.iter().all(|g| g.count == g.total));

        let empty_summary = summarize_permission_groups(Permissions::empty());
        assert!(empty_summary.iter().all(|g| g.count == 0));

        let dangerous = extract_dangerous_perms(Permissions::all());
        assert_eq!(
            dangerous,
            vec![
                "ADMINISTRATOR",
                "MANAGE_GUILD",
                "MANAGE_ROLES",
                "MANAGE_CHANNELS",
                "BAN_MEMBERS",
                "KICK_MEMBERS",
                "MANAGE_WEBHOOKS",
            ]
        );
    }

    #[test]
    fn name_color_bitfield_and_limit_validators_enforce_bounds() {
        assert_eq!(validate_role_name("  Moderators  ").unwrap(), "Moderators");
        assert!(validate_role_name("").is_err());
        assert!(validate_role_name("   ").is_err());
        assert!(validate_role_name(&"a".repeat(101)).is_err());
        assert!(validate_role_name(&"a".repeat(100)).is_ok());
        assert!(validate_role_name("@everyone").is_err());
        assert!(validate_role_name("@EVERYONE").is_err());
        assert!(validate_role_name("Bad\nName").is_err());
        assert!(validate_role_name("Bad\u{202E}Name").is_err());

        assert_eq!(validate_role_color(0).unwrap(), 0);
        assert_eq!(validate_role_color(0x00FF_FFFF).unwrap(), 0x00FF_FFFF);
        assert!(validate_role_color(0x0100_0000).is_err());

        assert_eq!(parse_strict_permissions("0").unwrap(), Permissions::empty());
        assert_eq!(
            parse_strict_permissions(&Permissions::BYPASS_SLOWMODE.bits().to_string()).unwrap(),
            Permissions::BYPASS_SLOWMODE
        );
        // Bit 47 is unassigned in Discord/Serenity and must be rejected strictly.
        assert!(parse_strict_permissions(&(1u64 << 47).to_string()).is_err());
        // Bit 60 is unknown and must be rejected strictly.
        assert!(parse_strict_permissions(&(1u64 << 60).to_string()).is_err());
        assert!(parse_strict_permissions("not-a-number").is_err());

        assert!(validate_guild_role_limit(249).is_ok());
        assert!(validate_guild_role_limit(250).is_err());
        assert!(validate_guild_role_limit(251).is_err());

        let long_name = "x".repeat(98);
        let cloned = default_clone_name(&long_name);
        assert!(cloned.chars().count() <= 100);
        assert!(cloned.ends_with(" (Copy)"));
    }

    #[test]
    fn manage_guild_only_confused_deputy_cannot_manage_roles() {
        let access = evaluate_actor_role_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_GUILD | Permissions::VIEW_CHANNEL),
            Some((15, Reverse(10))),
        );
        assert!(!access.actor_can_manage_roles);
        assert!(!access.actor_is_discord_admin);
        assert!(!access.actor_unrestricted);

        let create_req = CreateRoleRequest {
            name: "Sneaky".to_string(),
            color: Some(0),
            hoist: Some(false),
            mentionable: Some(false),
            permissions: Some("0".to_string()),
            position: None,
            confirm_administrator: false,
        };
        let err =
            validate_create_role_guard(&create_req, 10, true, Permissions::all(), Some(20), access)
                .unwrap_err();
        assert_eq!(err.0, StatusCode::FORBIDDEN);
    }

    #[test]
    fn rank_ceilings_and_snowflake_tie_breaker_are_enforced() {
        let guild_id = 1_000u64;
        // Discord ranks lower snowflake IDs HIGHER when positions tie!
        // Role 500 at pos 10 outranks Role 600 at pos 10 because Reverse(500) > Reverse(600).
        let bot_top = Some((10i16, Reverse(600u64)));
        let actor_access = evaluate_actor_role_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_ROLES | Permissions::SEND_MESSAGES),
            Some((10i16, Reverse(550u64))),
        );

        let higher_tie_role = sample_role(500, 10, Permissions::SEND_MESSAGES, false);
        let equal_bot_role = sample_role(600, 10, Permissions::SEND_MESSAGES, false);
        let lower_tie_role = sample_role(700, 10, Permissions::SEND_MESSAGES, false);

        // Higher tie role (id 500) is above both bot (600) and actor (550) -> blocked.
        assert_eq!(
            validate_delete_role_guard(
                guild_id,
                &higher_tie_role,
                true,
                true,
                bot_top,
                actor_access
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        // Equal bot role (id 600) -> blocked.
        assert_eq!(
            validate_delete_role_guard(
                guild_id,
                &equal_bot_role,
                true,
                true,
                bot_top,
                actor_access
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        // Lower tie role (id 700) is strictly below both bot (600) and actor (550) -> allowed!
        assert!(
            validate_delete_role_guard(
                guild_id,
                &lower_tie_role,
                true,
                true,
                bot_top,
                actor_access
            )
            .is_ok()
        );

        // If actor is at pos 10 id 800 (outranked by id 700) -> blocked by actor ceiling!
        let lower_actor = evaluate_actor_role_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_ROLES | Permissions::SEND_MESSAGES),
            Some((10i16, Reverse(800u64))),
        );
        assert_eq!(
            validate_delete_role_guard(guild_id, &lower_tie_role, true, true, bot_top, lower_actor)
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn everyone_protections_and_managed_delete_blocks_work() {
        let guild_id = 1_000u64;
        let everyone = sample_role(guild_id, 0, Permissions::VIEW_CHANNEL, false);
        let owner = evaluate_actor_role_access(false, false, true, None, None);

        // Non-permission edits on @everyone are rejected with 400.
        let bad_name = UpdateRoleRequest {
            name: Some("Everyone Else".to_string()),
            permissions: Some(Permissions::VIEW_CHANNEL.bits().to_string()),
            ..Default::default()
        };
        assert_eq!(
            validate_update_role_guard(
                guild_id,
                &everyone,
                &bad_name,
                true,
                Permissions::all(),
                Some((20, Reverse(10))),
                owner,
            )
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );

        // Granting ADMINISTRATOR on @everyone is unconditionally blocked.
        let bad_admin = UpdateRoleRequest {
            permissions: Some(Permissions::ADMINISTRATOR.bits().to_string()),
            confirm_administrator: true,
            ..Default::default()
        };
        assert_eq!(
            validate_update_role_guard(
                guild_id,
                &everyone,
                &bad_admin,
                true,
                Permissions::all(),
                Some((20, Reverse(10))),
                owner,
            )
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );

        // Safe base permission edit on @everyone succeeds.
        let ok_everyone = UpdateRoleRequest {
            permissions: Some(
                (Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES)
                    .bits()
                    .to_string(),
            ),
            ..Default::default()
        };
        let validated = validate_update_role_guard(
            guild_id,
            &everyone,
            &ok_everyone,
            true,
            Permissions::all(),
            Some((20, Reverse(10))),
            owner,
        )
        .unwrap();
        assert_eq!(validated.changed_fields, vec!["permissions"]);
        assert_eq!(validated.added_permissions, Permissions::SEND_MESSAGES);

        // Managed roles cannot be deleted even by guild owner.
        let managed_role = sample_role(2_000, 5, Permissions::empty(), true);
        assert_eq!(
            validate_delete_role_guard(
                guild_id,
                &managed_role,
                true,
                true,
                Some((20, Reverse(10))),
                owner,
            )
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn permission_ceiling_blocks_out_of_ceiling_grants_and_revokes_and_requires_admin_confirm() {
        let guild_id = 1_000u64;
        let role = sample_role(
            2_000,
            5,
            Permissions::VIEW_CHANNEL | Permissions::BAN_MEMBERS,
            false,
        );
        let bot_perms =
            Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
        let actor_access = evaluate_actor_role_access(
            false,
            false,
            false,
            Some(
                Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            ),
            Some((15, Reverse(5))),
        );

        // 1. Unrelated name edit on a role holding BAN_MEMBERS (above bot ceiling) succeeds
        // because permissions are omitted when unchanged!
        let rename_only = UpdateRoleRequest {
            name: Some("Renamed Mod".to_string()),
            ..Default::default()
        };
        let renamed = validate_update_role_guard(
            guild_id,
            &role,
            &rename_only,
            true,
            bot_perms,
            Some((20, Reverse(1))),
            actor_access,
        )
        .unwrap();
        assert_eq!(renamed.changed_fields, vec!["name"]);
        assert!(renamed.permissions.is_none());

        // 2. Trying to revoke BAN_MEMBERS (outside bot/actor ceiling) is blocked with 403.
        let revoke_ban = UpdateRoleRequest {
            permissions: Some(Permissions::VIEW_CHANNEL.bits().to_string()),
            ..Default::default()
        };
        assert_eq!(
            validate_update_role_guard(
                guild_id,
                &role,
                &revoke_ban,
                true,
                bot_perms,
                Some((20, Reverse(1))),
                actor_access,
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );

        // 3. Trying to grant KICK_MEMBERS (outside ceiling) is blocked with 403.
        let grant_kick = UpdateRoleRequest {
            permissions: Some(
                (Permissions::VIEW_CHANNEL | Permissions::BAN_MEMBERS | Permissions::KICK_MEMBERS)
                    .bits()
                    .to_string(),
            ),
            ..Default::default()
        };
        assert_eq!(
            validate_update_role_guard(
                guild_id,
                &role,
                &grant_kick,
                true,
                bot_perms,
                Some((20, Reverse(1))),
                actor_access,
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );

        // 4. Newly granting ADMINISTRATOR requires confirm_administrator=true (400).
        let owner = evaluate_actor_role_access(false, false, true, None, None);
        let grant_admin_unconfirmed = UpdateRoleRequest {
            permissions: Some(
                (Permissions::VIEW_CHANNEL | Permissions::BAN_MEMBERS | Permissions::ADMINISTRATOR)
                    .bits()
                    .to_string(),
            ),
            confirm_administrator: false,
            ..Default::default()
        };
        assert_eq!(
            validate_update_role_guard(
                guild_id,
                &role,
                &grant_admin_unconfirmed,
                true,
                Permissions::all(),
                Some((20, Reverse(1))),
                owner,
            )
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );

        let grant_admin_confirmed = UpdateRoleRequest {
            confirm_administrator: true,
            ..grant_admin_unconfirmed
        };
        assert!(
            validate_update_role_guard(
                guild_id,
                &role,
                &grant_admin_confirmed,
                true,
                Permissions::all(),
                Some((20, Reverse(1))),
                owner,
            )
            .is_ok()
        );

        // 5. Cloning a role holding BAN_MEMBERS when actor lacks BAN_MEMBERS is blocked (403).
        let clone_req = CloneRoleRequest::default();
        assert_eq!(
            validate_clone_role_guard(
                guild_id,
                &role,
                &clone_req,
                20,
                true,
                Permissions::all(),
                Some(20),
                actor_access,
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn restricted_actor_without_custom_roles_fails_closed_on_target_position() {
        let guild_id = 1_000u64;
        // Restricted actor who holds MANAGE_ROLES via @everyone only (no custom roles => actor_top_rank = None).
        let roleless_actor = evaluate_actor_role_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL),
            None,
        );
        assert!(roleless_actor.actor_can_manage_roles);
        assert!(!roleless_actor.actor_unrestricted);
        assert!(roleless_actor.actor_top_rank.is_none());

        let create_req = CreateRoleRequest {
            name: "Positioned".to_string(),
            color: Some(0),
            hoist: Some(false),
            mentionable: Some(false),
            permissions: Some(Permissions::VIEW_CHANNEL.bits().to_string()),
            position: Some(1),
            confirm_administrator: false,
        };
        let create_err = validate_create_role_guard(
            &create_req,
            10,
            true,
            Permissions::all(),
            Some(20),
            roleless_actor,
        )
        .unwrap_err();
        assert_eq!(create_err.0, StatusCode::BAD_REQUEST);

        let src_role = sample_role(2_000, 1, Permissions::VIEW_CHANNEL, false);
        let clone_req = CloneRoleRequest {
            position: Some(1),
            ..Default::default()
        };
        let clone_err = validate_clone_role_guard(
            guild_id,
            &src_role,
            &clone_req,
            10,
            true,
            Permissions::all(),
            Some(20),
            roleless_actor,
        )
        .unwrap_err();
        assert_eq!(clone_err.0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn bot_bound_cosmetic_role_guard_blocks_elevated_additions_with_409() {
        let protected_cases = [
            RoleBotUsageDto {
                key: "tomato_splatted_role".to_string(),
                label: "Splatted".to_string(),
                module: "Tomato Game".to_string(),
            },
            RoleBotUsageDto {
                key: "supporter_role".to_string(),
                label: "Supporter".to_string(),
                module: "Donations".to_string(),
            },
            RoleBotUsageDto {
                key: "approval_unapproved_role".to_string(),
                label: "Waiting Room".to_string(),
                module: "Onboarding & Approval".to_string(),
            },
            RoleBotUsageDto {
                key: "level_reward_10".to_string(),
                label: "Level 10 Reward".to_string(),
                module: "XP & Levels".to_string(),
            },
            RoleBotUsageDto {
                key: "self_role_group_1".to_string(),
                label: "Self-Role: Hobbies".to_string(),
                module: "Self-Roles".to_string(),
            },
        ];

        for usage in &protected_cases {
            for perm in [
                Permissions::MANAGE_NICKNAMES,
                Permissions::MANAGE_THREADS,
                Permissions::MODERATE_MEMBERS,
                Permissions::MANAGE_MESSAGES,
                Permissions::BAN_MEMBERS,
                Permissions::ADMINISTRATOR,
            ] {
                let err = validate_bot_bound_role_permission_additions(
                    "Cosmetic",
                    perm,
                    std::slice::from_ref(usage),
                )
                .unwrap_err();
                assert_eq!(
                    err.0,
                    StatusCode::CONFLICT,
                    "usage={:?} perm={:?}",
                    usage,
                    perm
                );
                assert_eq!(err.1, "protected_bot_role_permissions");
            }

            // Benign additions or empty additions (e.g. removing dangerous perms) remain allowed.
            assert!(
                validate_bot_bound_role_permission_additions(
                    "Cosmetic",
                    Permissions::SEND_MESSAGES | Permissions::ADD_REACTIONS,
                    std::slice::from_ref(usage),
                )
                .is_ok()
            );
            assert!(
                validate_bot_bound_role_permission_additions(
                    "Cosmetic",
                    Permissions::empty(),
                    std::slice::from_ref(usage),
                )
                .is_ok()
            );
        }

        // Staff roles (e.g., Flag Mod) are NOT blocked by cosmetic role guard.
        let staff_usage = vec![RoleBotUsageDto {
            key: "flag_moderator_role".to_string(),
            label: "Flag Mod".to_string(),
            module: "Moderation & Flags".to_string(),
        }];
        assert!(
            validate_bot_bound_role_permission_additions(
                "Moderator",
                Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
                &staff_usage,
            )
            .is_ok()
        );
    }

    #[test]
    fn clone_overwrite_helper_strips_temporary_channel_locks() {
        let lock_bits = Permissions::SEND_MESSAGES | Permissions::SEND_MESSAGES_IN_THREADS;

        // 1. Role had no overwrite before /lock -> skip copying temporary lock mute entirely.
        let snap_no_ow = db::channel_locks::ChannelLockSnapshot {
            guild_id: 1,
            channel_id: 2,
            role_id: 3,
            had_overwrite: false,
            prev_allow: 0,
            prev_deny: 0,
            locked_by: 4,
            locked_at: "2026-12-07T00:00:00Z".to_string(),
            unlock_at: None,
            is_thread: false,
            log_channel_id: None,
            log_message_id: None,
            lock_token: None,
        };
        assert_eq!(
            prepare_clone_overwrite_for_locked_channel(
                Permissions::empty(),
                lock_bits,
                Some(&snap_no_ow),
            ),
            None
        );

        // 2. Role had pre-lock Allow: SEND_MESSAGES + Deny: ATTACH_FILES -> restores pre-lock overwrite.
        let snap_had_ow = db::channel_locks::ChannelLockSnapshot {
            had_overwrite: true,
            prev_allow: Permissions::SEND_MESSAGES.bits() as i64,
            prev_deny: Permissions::ATTACH_FILES.bits() as i64,
            ..snap_no_ow
        };
        assert_eq!(
            prepare_clone_overwrite_for_locked_channel(
                Permissions::empty(),
                Permissions::ATTACH_FILES | lock_bits,
                Some(&snap_had_ow),
            ),
            Some((Permissions::SEND_MESSAGES, Permissions::ATTACH_FILES))
        );

        // 3. Unlocked channel copies live allow & deny unchanged.
        assert_eq!(
            prepare_clone_overwrite_for_locked_channel(
                Permissions::VIEW_CHANNEL,
                Permissions::EMBED_LINKS,
                None,
            ),
            Some((Permissions::VIEW_CHANNEL, Permissions::EMBED_LINKS))
        );
    }
}
