use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use serenity::model::channel::{ChannelType, PermissionOverwriteType};
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;

use crate::api::auth::{ApiError, StaffAuth};
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

use super::roles::MatrixRoleDto;
use super::roles_audit::{
    ConflictFixDto, MultiRoleCascadeResult, PermissionConflictDto,
    compute_multi_role_channel_cascade,
};

/// Exact permissions retained during an active Discord Timeout (Communication Disabled)
/// for non-Administrator / non-Owner members (`VIEW_CHANNEL | READ_MESSAGE_HISTORY`).
pub const TIMEOUT_RETAINED_PERMISSIONS: Permissions = Permissions::from_bits_truncate(
    Permissions::VIEW_CHANNEL.bits() | Permissions::READ_MESSAGE_HISTORY.bits(),
);

/// Permissions that implicitly require `SEND_MESSAGES` in Discord.
pub const SEND_MESSAGES_DEPENDENT_PERMISSIONS: Permissions = Permissions::from_bits_truncate(
    Permissions::ATTACH_FILES.bits()
        | Permissions::EMBED_LINKS.bits()
        | Permissions::MENTION_EVERYONE.bits()
        | Permissions::SEND_TTS_MESSAGES.bits()
        | Permissions::SEND_VOICE_MESSAGES.bits()
        | Permissions::SEND_POLLS.bits(),
);

/// Voice/stage permissions that implicitly require `CONNECT` in Discord.
pub const CONNECT_DEPENDENT_PERMISSIONS: Permissions = Permissions::from_bits_truncate(
    Permissions::SPEAK.bits()
        | Permissions::STREAM.bits()
        | Permissions::USE_VAD.bits()
        | Permissions::PRIORITY_SPEAKER.bits()
        | Permissions::USE_SOUNDBOARD.bits()
        | Permissions::USE_EXTERNAL_SOUNDS.bits()
        | Permissions::USE_EMBEDDED_ACTIVITIES.bits()
        | Permissions::MUTE_MEMBERS.bits()
        | Permissions::DEAFEN_MEMBERS.bits()
        | Permissions::MOVE_MEMBERS.bits()
        | Permissions::REQUEST_TO_SPEAK.bits()
        | Permissions::SET_VOICE_CHANNEL_STATUS.bits(),
);

/// Permissions restricted by an active Discord Timeout (Communication Disabled).
/// Discord enforces an exact allowlist: timed-out non-Administrator / non-Owner members
/// retain ONLY `VIEW_CHANNEL` and `READ_MESSAGE_HISTORY`; every other permission bit is stripped.
pub fn timeout_stripped_permissions() -> Permissions {
    Permissions::all().difference(TIMEOUT_RETAINED_PERMISSIONS)
}

const AUDITED_MEMBER_PERMS: &[(Permissions, &str)] = &[
    (Permissions::VIEW_CHANNEL, "View Channel"),
    (Permissions::SEND_MESSAGES, "Send Messages"),
    (Permissions::READ_MESSAGE_HISTORY, "Read Message History"),
    (Permissions::ADD_REACTIONS, "Add Reactions"),
    (Permissions::ATTACH_FILES, "Attach Files"),
    (Permissions::EMBED_LINKS, "Embed Links"),
    (Permissions::CREATE_PUBLIC_THREADS, "Create Public Threads"),
    (
        Permissions::SEND_MESSAGES_IN_THREADS,
        "Send Messages in Threads",
    ),
    (Permissions::MANAGE_MESSAGES, "Manage Messages"),
    (Permissions::MANAGE_THREADS, "Manage Threads"),
    (Permissions::CONNECT, "Connect"),
    (Permissions::SPEAK, "Speak"),
    (Permissions::STREAM, "Video / Screen Share"),
    (Permissions::MUTE_MEMBERS, "Mute Members"),
    (Permissions::MOVE_MEMBERS, "Move Members"),
];

fn member_perm_labels(perms: Permissions) -> Vec<String> {
    AUDITED_MEMBER_PERMS
        .iter()
        .filter(|(bit, _)| perms.contains(*bit))
        .map(|(_, label)| (*label).to_string())
        .collect()
}

fn summarize_member_base_tags(perms: Permissions, is_owner: bool) -> Vec<String> {
    if is_owner {
        return vec!["Server Owner".to_string()];
    }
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
    ];
    checks
        .iter()
        .filter(|(flag, _)| perms.contains(*flag))
        .map(|(_, label)| (*label).to_string())
        .collect()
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

#[derive(Debug, Deserialize, Default)]
pub struct RoleMemberSearchQuery {
    pub q: Option<String>,
    pub limit: Option<usize>,
    pub include_bots: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct RoleMemberLookupDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub is_bot: bool,
    pub is_owner: bool,
    pub is_timed_out: bool,
    pub communication_disabled_until: Option<String>,
    pub role_ids: Vec<String>,
    pub top_role_color: u32,
}

#[derive(Debug, Serialize)]
pub struct RoleMemberSearchResponse {
    pub members: Vec<RoleMemberLookupDto>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MemberPermissionsProfileDto {
    pub id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
    pub is_bot: bool,
    pub is_guild_owner: bool,
    pub is_administrator: bool,
    pub joined_at: Option<String>,
    pub is_timed_out: bool,
    pub communication_disabled_until: Option<String>,
    pub role_ids: Vec<String>,
    pub top_role_id: Option<String>,
    pub top_role_position: i16,
    pub color_winner_role_id: Option<String>,
    pub shadowed_colored_role_ids: Vec<String>,
    pub hoist_winner_role_id: Option<String>,
    pub bot_can_manage_member: bool,
    pub unmanageable_role_ids: Vec<String>,
    pub base_permissions: String,
    pub permission_tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MemberChannelPermissionDto {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub synced_with_parent: Option<bool>,
    /// `"owner"`, `"admin"`, `"read_write"`, `"read_only"`, `"timed_out"`, or `"none"`.
    pub level: String,
    pub can_view: bool,
    pub can_send: bool,
    pub can_read_history: bool,
    pub can_react: bool,
    pub can_connect: bool,
    pub can_speak: bool,
    pub can_manage: bool,
    pub has_member_overwrite: bool,
    pub member_overwrite_allow: String,
    pub member_overwrite_deny: String,
    pub overridden_role_denies: String,
    pub effective_permissions: String,
    pub issue_count: usize,
    pub max_issue_severity: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MemberPermissionsResponse {
    pub bot_connected: bool,
    pub member: Option<MemberPermissionsProfileDto>,
    pub viewable_channels_count: usize,
    pub writable_channels_count: usize,
    pub read_only_channels_count: usize,
    pub hidden_channels_count: usize,
    pub member_overwrite_channel_count: usize,
    pub clash_channel_count: usize,
    pub issues: Vec<PermissionConflictDto>,
    pub channels: Vec<MemberChannelPermissionDto>,
}

/// Pure Discord per-member channel permission cascade result, extending multi-role cascade with:
/// - Guild Owner bypass
/// - Stage 5: Direct per-member channel overwrite (`PermissionOverwriteType::Member(uid)`)
/// - Stage 6: Active Discord timeout (`communication_disabled_until`) & implicit prerequisites
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberChannelCascadeResult {
    pub role_cascade: MultiRoleCascadeResult,
    pub owner_or_admin_bypass: bool,
    pub has_member_overwrite: bool,
    pub member_allow: Permissions,
    pub member_deny: Permissions,
    pub timeout_applied: bool,
    pub effective_permissions: Permissions,
    pub can_view: bool,
    pub can_send: bool,
    pub can_read_history: bool,
    pub can_react: bool,
    pub can_connect: bool,
    pub can_speak: bool,
    pub can_manage: bool,
    pub level: String,
}

#[allow(clippy::too_many_arguments)]
pub fn compute_member_channel_cascade(
    is_guild_owner: bool,
    is_timed_out: bool,
    everyone_base: Permissions,
    member_roles_base: &[Permissions],
    everyone_ow: Option<(Permissions, Permissions)>,
    member_role_ows: &[(Permissions, Permissions)],
    member_ow: Option<(Permissions, Permissions)>,
    is_voice_like: bool,
) -> MemberChannelCascadeResult {
    compute_member_channel_cascade_for_kind(
        is_guild_owner,
        is_timed_out,
        everyone_base,
        member_roles_base,
        everyone_ow,
        member_role_ows,
        member_ow,
        if is_voice_like { "voice" } else { "text" },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compute_member_channel_cascade_for_kind(
    is_guild_owner: bool,
    is_timed_out: bool,
    everyone_base: Permissions,
    member_roles_base: &[Permissions],
    everyone_ow: Option<(Permissions, Permissions)>,
    member_role_ows: &[(Permissions, Permissions)],
    member_ow: Option<(Permissions, Permissions)>,
    channel_kind: &str,
) -> MemberChannelCascadeResult {
    let is_stage = channel_kind == "stage";
    let is_voice_like = channel_kind == "voice" || is_stage;
    let role_cascade = compute_multi_role_channel_cascade(
        everyone_base,
        member_roles_base,
        everyone_ow,
        member_role_ows,
        is_voice_like,
    );

    let (has_member_overwrite, member_allow, member_deny) = match member_ow {
        Some((allow, deny)) => (!(allow.is_empty() && deny.is_empty()), allow, deny),
        None => (false, Permissions::empty(), Permissions::empty()),
    };

    if is_guild_owner || role_cascade.admin_bypass {
        return MemberChannelCascadeResult {
            role_cascade,
            owner_or_admin_bypass: true,
            has_member_overwrite,
            member_allow,
            member_deny,
            timeout_applied: false,
            effective_permissions: Permissions::all(),
            can_view: true,
            can_send: true,
            can_read_history: true,
            can_react: true,
            can_connect: true,
            can_speak: true,
            can_manage: true,
            level: if is_guild_owner {
                "owner".to_string()
            } else {
                "admin".to_string()
            },
        };
    }

    // Stage 5: Apply direct per-member channel overwrite on top of Stage 4 (after_role_overwrites).
    let mut after_member = role_cascade.after_role_overwrites;
    if has_member_overwrite {
        after_member.remove(member_deny);
        after_member.insert(member_allow);
    }

    // Stage 6a: Active timeout enforces Discord's exact allowlist (`VIEW_CHANNEL | READ_MESSAGE_HISTORY`)
    // for non-Owner / non-Administrator members.
    let mut effective = after_member;
    let mut timeout_applied = false;
    if is_timed_out {
        let retained = effective & TIMEOUT_RETAINED_PERMISSIONS;
        if effective != retained {
            timeout_applied = true;
        }
        effective = retained;
    }

    // Stage 6b: Implicit prerequisites.
    let can_view = effective.contains(Permissions::VIEW_CHANNEL);
    if !can_view {
        return MemberChannelCascadeResult {
            role_cascade,
            owner_or_admin_bypass: false,
            has_member_overwrite,
            member_allow,
            member_deny,
            timeout_applied,
            effective_permissions: Permissions::empty(),
            can_view: false,
            can_send: false,
            can_read_history: false,
            can_react: false,
            can_connect: false,
            can_speak: false,
            can_manage: false,
            level: "none".to_string(),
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

    let level = if timeout_applied {
        "timed_out"
    } else if is_stage {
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

    MemberChannelCascadeResult {
        role_cascade,
        owner_or_admin_bypass: false,
        has_member_overwrite,
        member_allow,
        member_deny,
        timeout_applied,
        effective_permissions: effective,
        can_view: true,
        can_send,
        can_read_history,
        can_react,
        can_connect,
        can_speak,
        can_manage,
        level: level.to_string(),
    }
}

/// Input snapshot of a single channel's overwrites for pure member-level auditing.
pub struct MemberChannelAuditInput {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub parent_name: Option<String>,
    pub synced_with_parent: Option<bool>,
    pub everyone_ow: Option<(Permissions, Permissions)>,
    pub member_role_ows: Vec<(String, Permissions, Permissions)>,
    pub member_ow: Option<(Permissions, Permissions)>,
}

/// Context for pure per-member permissions & conflict auditing.
pub struct MemberAuditContext<'a> {
    pub profile: &'a MemberPermissionsProfileDto,
    pub everyone_base: Permissions,
    pub roles_by_id: &'a HashMap<String, MatrixRoleDto>,
    pub channels: &'a [MemberChannelAuditInput],
    pub waiting_room_role_id: Option<&'a str>,
    pub waiting_room_channel_id: Option<&'a str>,
    pub member_role_id: Option<&'a str>,
    pub splatted_role_id: Option<&'a str>,
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "error" => 0,
        "warning" => 1,
        _ => 2,
    }
}

fn update_max_severity(slot: &mut Option<String>, candidate: &str) {
    let replace = match slot.as_deref() {
        None => true,
        Some(cur) => severity_rank(candidate) < severity_rank(cur),
    };
    if replace {
        *slot = Some(candidate.to_string());
    }
}

/// Output of pure per-member channel evaluation and conflict auditing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAuditReport {
    pub channels: Vec<MemberChannelPermissionDto>,
    pub issues: Vec<PermissionConflictDto>,
    pub viewable_channels_count: usize,
    pub writable_channels_count: usize,
    pub read_only_channels_count: usize,
    pub hidden_channels_count: usize,
    pub member_overwrite_channel_count: usize,
    pub clash_channel_count: usize,
}

/// Pure member permissions evaluator + conflict auditor.
pub fn evaluate_and_audit_member(ctx: &MemberAuditContext<'_>) -> MemberAuditReport {
    let p = ctx.profile;
    let mut issues: Vec<PermissionConflictDto> = Vec::new();
    let role_set: HashSet<&str> = p.role_ids.iter().map(String::as_str).collect();

    let member_roles_base: Vec<Permissions> = p
        .role_ids
        .iter()
        .filter_map(|rid| ctx.roles_by_id.get(rid))
        .map(|r| {
            r.permissions
                .parse::<u64>()
                .map(Permissions::from_bits_truncate)
                .unwrap_or_else(|_| Permissions::empty())
        })
        .collect();

    // -------------------------------------------------------------------------
    // 1. Account-Level Diagnostics (Timeout, Owner/Admin, Onboarding, Hierarchy, Color)
    // -------------------------------------------------------------------------
    if p.is_timed_out {
        let until_str = p.communication_disabled_until.as_deref().unwrap_or("soon");
        let bypass_note = if p.is_guild_owner || p.is_administrator {
            " (Note: Owner/Administrator bypasses timeout restrictions.)"
        } else {
            " Discord automatically strips all permissions except View Channel and Read Message History across all channels until the timeout expires."
        };
        issues.push(PermissionConflictDto {
            id: format!("member:timeout:{}", p.id),
            severity: if p.is_guild_owner || p.is_administrator {
                "info".to_string()
            } else {
                "error".to_string()
            },
            category: "timeout_active".to_string(),
            title: format!("{} is currently timed out in Discord", p.display_name),
            summary: format!(
                "Active Discord timeout until {until_str}.{bypass_note}"
            ),
            why_discord_does_this: "Discord applies active timeouts after all role and channel overwrites, silently blocking chat and voice actions even when roles allow them.".to_string(),
            channel_id: None,
            channel_name: None,
            role_ids: vec![],
            affected_member_count: Some(1),
            permission_names: vec![
                "Send Messages".to_string(),
                "Add Reactions".to_string(),
                "Connect".to_string(),
                "Speak".to_string(),
            ],
            fixes: vec![ConflictFixDto {
                label: "Remove timeout in Staff Dossier or Discord".to_string(),
                detail: "Open this member's Staff Dossier to clear their active timeout if they should be able to chat now.".to_string(),
                action_kind: "open_dossier".to_string(),
                channel_id: None,
                role_id: None,
                suggested_allow: None,
                suggested_deny: None,
            }],
        });
    }

    // Mutually exclusive Waiting Room + Member roles
    if let (Some(wr_id), Some(mem_id)) = (ctx.waiting_room_role_id, ctx.member_role_id)
        && wr_id != mem_id
    {
        let has_wr = role_set.contains(wr_id);
        let has_mem = role_set.contains(mem_id);
        let wr_name = ctx
            .roles_by_id
            .get(wr_id)
            .map(|r| r.name.as_str())
            .unwrap_or("Waiting Room");
        let mem_name = ctx
            .roles_by_id
            .get(mem_id)
            .map(|r| r.name.as_str())
            .unwrap_or("Member");

        if has_wr && has_mem {
            issues.push(PermissionConflictDto {
                id: format!("member:dual_onboarding:{}", p.id),
                severity: "error".to_string(),
                category: "waiting_room_leak".to_string(),
                title: format!(
                    "{} holds both @{wr_name} and @{mem_name}",
                    p.display_name
                ),
                summary: format!(
                    "@{wr_name} and @{mem_name} are mutually exclusive onboarding roles. Holding both causes @{mem_name}'s Allow overwrites to override @{wr_name}'s restrictions while keeping them flagged as unapproved."
                ),
                why_discord_does_this: "Discord unions all roles on a user and lets explicit role Allows beat explicit role Denies.".to_string(),
                channel_id: ctx.waiting_room_channel_id.map(str::to_string),
                channel_name: None,
                role_ids: vec![wr_id.to_string(), mem_id.to_string()],
                affected_member_count: Some(1),
                permission_names: vec!["View Channel".to_string(), "Send Messages".to_string()],
                fixes: vec![ConflictFixDto {
                    label: "Approve or remove stale onboarding role".to_string(),
                    detail: format!(
                        "Remove @{wr_name} (if approved) or remove @{mem_name} (if still unapproved) via Staff Dossier or Discord."
                    ),
                    action_kind: "open_dossier".to_string(),
                    channel_id: None,
                    role_id: Some(wr_id.to_string()),
                    suggested_allow: None,
                    suggested_deny: None,
                }],
            });
        } else if !has_wr && !has_mem && !p.is_bot && !p.is_guild_owner && !p.is_administrator {
            issues.push(PermissionConflictDto {
                id: format!("member:stranded_onboarding:{}", p.id),
                severity: "warning".to_string(),
                category: "waiting_room_leak".to_string(),
                title: format!(
                    "{} has neither @{wr_name} nor @{mem_name}",
                    p.display_name
                ),
                summary: format!(
                    "This member is missing both @{wr_name} and @{mem_name}, so they only get @everyone permissions and may be stranded without access to gated server channels."
                ),
                why_discord_does_this: "Without an onboarding role, a member only inherits @everyone base permissions and overwrites.".to_string(),
                channel_id: ctx.waiting_room_channel_id.map(str::to_string),
                channel_name: None,
                role_ids: vec![],
                affected_member_count: Some(1),
                permission_names: vec!["View Channel".to_string()],
                fixes: vec![ConflictFixDto {
                    label: "Approve member in Staff Dossier".to_string(),
                    detail: format!("Assign @{mem_name} (or @{wr_name}) so they have proper channel access."),
                    action_kind: "open_dossier".to_string(),
                    channel_id: None,
                    role_id: None,
                    suggested_allow: None,
                    suggested_deny: None,
                }],
            });
        }
    }

    // Bot hierarchy ceiling preventing role management on this user
    if !p.bot_can_manage_member && !p.is_bot {
        let top_name = p
            .top_role_id
            .as_deref()
            .and_then(|rid| ctx.roles_by_id.get(rid))
            .map(|r| format!("@{}", r.name))
            .unwrap_or_else(|| "a role above the bot".to_string());
        issues.push(PermissionConflictDto {
            id: format!("member:bot_ceiling:{}", p.id),
            severity: "info".to_string(),
            category: "hierarchy".to_string(),
            title: if p.is_guild_owner {
                format!("{} is the Server Owner (full bypass)", p.display_name)
            } else {
                format!("Bot cannot moderate {} (outranked by {top_name})", p.display_name)
            },
            summary: if p.is_guild_owner {
                "Discord's Server Owner always has full Administrator permissions in every channel and cannot be timed out, kicked, or renamed by bots.".to_string()
            } else {
                format!(
                    "{}'s highest role ({top_name}) sits at or above the bot's top role, so bot commands like timeout, nickname edits, or managing roles above the bot ceiling will be rejected by Discord.",
                    p.display_name
                )
            },
            why_discord_does_this: "Discord blocks bots from moderating members whose highest role is at or above the bot's highest role (and never allows moderating the Server Owner).".to_string(),
            channel_id: None,
            channel_name: None,
            role_ids: p.unmanageable_role_ids.clone(),
            affected_member_count: Some(1),
            permission_names: vec!["Role Hierarchy".to_string()],
            fixes: vec![ConflictFixDto {
                label: "Review Role Priority Ladder".to_string(),
                detail: "Check where this user's roles sit relative to the Bot Hierarchy Ceiling.".to_string(),
                action_kind: "open_priorities".to_string(),
                channel_id: None,
                role_id: p.top_role_id.clone(),
                suggested_allow: None,
                suggested_deny: None,
            }],
        });
    }

    // Color shadowing (specifically highlight if Splatted is shadowed, or general info if multiple colored roles)
    if let Some(winner_id) = p.color_winner_role_id.as_deref()
        && !p.shadowed_colored_role_ids.is_empty()
    {
        let winner_name = ctx
            .roles_by_id
            .get(winner_id)
            .map(|r| r.name.as_str())
            .unwrap_or("higher role");
        let shadowed_names: Vec<String> = p
            .shadowed_colored_role_ids
            .iter()
            .filter_map(|id| ctx.roles_by_id.get(id).map(|r| format!("@{}", r.name)))
            .collect();
        let splatted_shadowed = ctx
            .splatted_role_id
            .is_some_and(|sid| p.shadowed_colored_role_ids.iter().any(|id| id == sid));
        let mut involved = vec![winner_id.to_string()];
        involved.extend(p.shadowed_colored_role_ids.iter().cloned());
        issues.push(PermissionConflictDto {
            id: format!("member:color_shadow:{}", p.id),
            severity: if splatted_shadowed {
                "warning".to_string()
            } else {
                "info".to_string()
            },
            category: "hierarchy".to_string(),
            title: format!(
                "@{} overrides display color of {}",
                winner_name,
                shadowed_names.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
            ),
            summary: format!(
                "{} wears multiple colored roles; @{} sits highest so its username display color wins over {}. Channel visibility and permissions are unaffected.",
                p.display_name,
                winner_name,
                shadowed_names.join(", ")
            ),
            why_discord_does_this: "Discord displays the color of a member's highest-positioned role with a non-default color.".to_string(),
            channel_id: None,
            channel_name: None,
            role_ids: involved,
            affected_member_count: Some(1),
            permission_names: vec!["Display Color".to_string()],
            fixes: vec![ConflictFixDto {
                label: "Adjust role order in Role Priority".to_string(),
                detail: "Drag the preferred colored role higher in Role Priority & Hierarchy if you want it to take visual priority.".to_string(),
                action_kind: "open_priorities".to_string(),
                channel_id: None,
                role_id: Some(winner_id.to_string()),
                suggested_allow: None,
                suggested_deny: None,
            }],
        });
    }

    // -------------------------------------------------------------------------
    // 2. Per-Channel Evaluation & Member-Specific Conflict Detection
    // -------------------------------------------------------------------------
    let mut channels_out = Vec::with_capacity(ctx.channels.len());
    let mut viewable_count = 0usize;
    let mut writable_count = 0usize;
    let mut read_only_count = 0usize;
    let mut hidden_count = 0usize;
    let mut member_ow_channels = 0usize;
    let mut clash_channels = 0usize;

    for ch in ctx.channels {
        let raw_role_ows: Vec<(Permissions, Permissions)> = ch
            .member_role_ows
            .iter()
            .map(|(_, a, d)| (*a, *d))
            .collect();

        let res = compute_member_channel_cascade_for_kind(
            p.is_guild_owner,
            p.is_timed_out,
            ctx.everyone_base,
            &member_roles_base,
            ch.everyone_ow,
            &raw_role_ows,
            ch.member_ow,
            &ch.kind,
        );

        let mut ch_issue_count = 0usize;
        let mut ch_max_sev: Option<String> = None;

        if res.can_view {
            viewable_count += 1;
            if matches!(res.level.as_str(), "owner" | "admin" | "read_write") {
                writable_count += 1;
            } else {
                read_only_count += 1;
            }
        } else {
            hidden_count += 1;
        }

        // 2a. Direct per-member overwrite on this channel!
        if res.has_member_overwrite {
            member_ow_channels += 1;
            let allow_labels = member_perm_labels(res.member_allow);
            let deny_labels = member_perm_labels(res.member_deny);
            let mut parts = Vec::new();
            if !allow_labels.is_empty() {
                parts.push(format!("Allow: {}", allow_labels.join(", ")));
            }
            if !deny_labels.is_empty() {
                parts.push(format!("Deny: {}", deny_labels.join(", ")));
            }
            let detail_summary = if parts.is_empty() {
                "Custom user overwrite set".to_string()
            } else {
                parts.join(" · ")
            };
            let perm_names: Vec<String> = allow_labels.into_iter().chain(deny_labels).collect();
            let sev = "warning";
            ch_issue_count += 1;
            update_max_severity(&mut ch_max_sev, sev);
            issues.push(PermissionConflictDto {
                id: format!("member:direct_ow:{}:{}", ch.id, p.id),
                severity: sev.to_string(),
                category: "member_overwrite".to_string(),
                title: format!(
                    "Direct user overwrite on #{} overrides role rules",
                    ch.name
                ),
                summary: format!(
                    "{} has a per-member overwrite directly on #{} ({detail_summary}).{}",
                    p.display_name,
                    ch.name,
                    if res.owner_or_admin_bypass {
                        " Because they have Owner/Administrator bypass, denies here are ignored."
                    } else {
                        " Per-member overwrites override every role overwrite in this channel."
                    }
                ),
                why_discord_does_this: "Discord evaluates per-member channel overwrites at Stage 5 — AFTER @everyone and ALL role overwrites — so role changes will not override a direct user overwrite.".to_string(),
                channel_id: Some(ch.id.clone()),
                channel_name: Some(ch.name.clone()),
                role_ids: vec![],
                affected_member_count: Some(1),
                permission_names: perm_names,
                fixes: vec![ConflictFixDto {
                    label: format!("Review #{} cascade", ch.name),
                    detail: format!(
                        "Inspect Stage 5 in #{} to verify whether this user-specific overwrite is still needed (remove it in Discord Channel Settings → Permissions if role-based rules should govern).",
                        ch.name
                    ),
                    action_kind: "inspect_user_channel".to_string(),
                    channel_id: Some(ch.id.clone()),
                    role_id: None,
                    suggested_allow: None,
                    suggested_deny: None,
                }],
            });
        }

        // 2b. Role-vs-Role Allow-Beats-Deny clashes on THIS user in THIS channel!
        // Pair each denying role with each allowing role that actually intersects on the SAME
        // overridden permission bits rather than blaming `first()` vs `first()`.
        let overridden = res.role_cascade.overridden_denies;
        if !res.owner_or_admin_bypass && !overridden.is_empty() {
            let deny_roles: Vec<(&str, &str, Permissions)> = ch
                .member_role_ows
                .iter()
                .filter(|(_, _, d)| d.intersects(overridden))
                .map(|(rid, _, d)| {
                    let name = ctx
                        .roles_by_id
                        .get(rid)
                        .map(|r| r.name.as_str())
                        .unwrap_or("role");
                    (rid.as_str(), name, *d)
                })
                .collect();
            let allow_roles: Vec<(&str, &str, Permissions, Permissions)> = ch
                .member_role_ows
                .iter()
                .filter(|(_, a, _)| a.intersects(overridden))
                .map(|(rid, a, d)| {
                    let name = ctx
                        .roles_by_id
                        .get(rid)
                        .map(|r| r.name.as_str())
                        .unwrap_or("role");
                    (rid.as_str(), name, *a, *d)
                })
                .collect();

            let mut channel_had_clash = false;
            for &(deny_rid, deny_name, deny_d) in &deny_roles {
                for &(allow_rid, allow_name, allow_a, allow_d) in &allow_roles {
                    if deny_rid == allow_rid {
                        continue;
                    }
                    let pair_clash = (deny_d & allow_a) & overridden;
                    if pair_clash.is_empty() {
                        continue;
                    }
                    let pair_perm_names = member_perm_labels(pair_clash);
                    if pair_perm_names.is_empty() {
                        continue;
                    }

                    channel_had_clash = true;
                    let sev = "error";
                    ch_issue_count += 1;
                    update_max_severity(&mut ch_max_sev, sev);
                    let fixed_allow = allow_a - pair_clash;
                    issues.push(PermissionConflictDto {
                        id: format!("member:role_clash:{}:{}:{}", ch.id, deny_rid, allow_rid),
                        severity: sev.to_string(),
                        category: "overwrite_clash".to_string(),
                        title: format!(
                            "Conflicting roles in #{}: @{allow_name} Allow overrides @{deny_name} Deny ({})",
                            ch.name,
                            pair_perm_names
                                .iter()
                                .take(2)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        summary: format!(
                            "{} holds both @{deny_name} (DENY {}) and @{allow_name} (ALLOW {}) in #{}. Discord lets @{allow_name}'s Allow win over @{deny_name}'s Deny.",
                            p.display_name,
                            pair_perm_names.join(", "),
                            pair_perm_names.join(", "),
                            ch.name
                        ),
                        why_discord_does_this: "Discord applies ALL role Denies at Stage 3, then ALL role Allows at Stage 4 — so an explicit Allow on any role a user wears cancels out an explicit Deny on another role.".to_string(),
                        channel_id: Some(ch.id.clone()),
                        channel_name: Some(ch.name.clone()),
                        role_ids: vec![deny_rid.to_string(), allow_rid.to_string()],
                        affected_member_count: Some(1),
                        permission_names: pair_perm_names,
                        fixes: vec![
                            ConflictFixDto {
                                label: format!("Inspect #{} cascade", ch.name),
                                detail: format!(
                                    "See Stage 3 vs Stage 4 for {} in #{}.",
                                    p.display_name, ch.name
                                ),
                                action_kind: "inspect_user_channel".to_string(),
                                channel_id: Some(ch.id.clone()),
                                role_id: None,
                                suggested_allow: None,
                                suggested_deny: None,
                            },
                            ConflictFixDto {
                                label: format!("Change @{allow_name} Allow to Inherit"),
                                detail: format!(
                                    "Clear the explicit Allow on @{allow_name} in #{} so @{deny_name}'s Deny takes effect.",
                                    ch.name
                                ),
                                action_kind: "open_overwrite".to_string(),
                                channel_id: Some(ch.id.clone()),
                                role_id: Some(allow_rid.to_string()),
                                suggested_allow: Some(fixed_allow.bits().to_string()),
                                suggested_deny: Some(allow_d.bits().to_string()),
                            },
                        ],
                    });
                }
            }
            if channel_had_clash {
                clash_channels += 1;
            }
        }

        // 2c. Explicit Allow nullified by missing View Channel or Connect for this user
        if !res.owner_or_admin_bypass && !res.can_view {
            let explicit_allows = (res.role_cascade.combined_role_allow | res.member_allow)
                - Permissions::VIEW_CHANNEL;
            let blocked_labels = member_perm_labels(explicit_allows);
            if !blocked_labels.is_empty() {
                ch_issue_count += 1;
                update_max_severity(&mut ch_max_sev, "warning");
                issues.push(PermissionConflictDto {
                    id: format!("member:prereq_no_view:{}:{}", ch.id, p.id),
                    severity: "warning".to_string(),
                    category: "prerequisite_blocked".to_string(),
                    title: format!(
                        "{} has allowed {} in #{} but cannot View Channel",
                        p.display_name,
                        blocked_labels.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                        ch.name
                    ),
                    summary: format!(
                        "One of {}'s roles or overwrites allows {} in #{}, but View Channel is OFF, so #{} is completely hidden to them.",
                        p.display_name,
                        blocked_labels.join(", "),
                        ch.name,
                        ch.name
                    ),
                    why_discord_does_this: "Without View Channel, Discord blocks all other permissions in that channel.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![],
                    affected_member_count: Some(1),
                    permission_names: blocked_labels,
                    fixes: vec![ConflictFixDto {
                        label: format!("Inspect #{} cascade", ch.name),
                        detail: format!("See why View Channel is OFF in #{}.", ch.name),
                        action_kind: "inspect_user_channel".to_string(),
                        channel_id: Some(ch.id.clone()),
                        role_id: None,
                        suggested_allow: None,
                        suggested_deny: None,
                    }],
                });
            }
        }

        // 2d. Admin/Owner bypass with ignored explicit denies on this user
        if res.owner_or_admin_bypass
            && !(res.role_cascade.combined_role_deny | res.member_deny).is_empty()
        {
            let ignored = member_perm_labels(res.role_cascade.combined_role_deny | res.member_deny);
            if !ignored.is_empty() {
                ch_issue_count += 1;
                update_max_severity(&mut ch_max_sev, "info");
                issues.push(PermissionConflictDto {
                    id: format!("member:admin_ignored_deny:{}:{}", ch.id, p.id),
                    severity: "info".to_string(),
                    category: "admin_bypass".to_string(),
                    title: format!("Channel denies in #{} are bypassed by Owner/Admin", ch.name),
                    summary: format!(
                        "#{} has explicit denies ({}) matching {}'s roles or user overwrite, but they are ignored because {} has Owner/Administrator access.",
                        ch.name,
                        ignored.join(", "),
                        p.display_name,
                        p.display_name
                    ),
                    why_discord_does_this: "Server Owners and Administrator roles bypass all channel overwrites in Discord.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![],
                    affected_member_count: Some(1),
                    permission_names: ignored,
                    fixes: vec![ConflictFixDto {
                        label: format!("Inspect #{} cascade", ch.name),
                        detail: "See Stage 1 bypass in the cascade breakdown.".to_string(),
                        action_kind: "inspect_user_channel".to_string(),
                        channel_id: Some(ch.id.clone()),
                        role_id: None,
                        suggested_allow: None,
                        suggested_deny: None,
                    }],
                });
            }
        }

        channels_out.push(MemberChannelPermissionDto {
            id: ch.id.clone(),
            name: ch.name.clone(),
            kind: ch.kind.clone(),
            parent_id: ch.parent_id.clone(),
            parent_name: ch.parent_name.clone(),
            synced_with_parent: ch.synced_with_parent,
            level: res.level,
            can_view: res.can_view,
            can_send: res.can_send,
            can_read_history: res.can_read_history,
            can_react: res.can_react,
            can_connect: res.can_connect,
            can_speak: res.can_speak,
            can_manage: res.can_manage,
            has_member_overwrite: res.has_member_overwrite,
            member_overwrite_allow: res.member_allow.bits().to_string(),
            member_overwrite_deny: res.member_deny.bits().to_string(),
            overridden_role_denies: res.role_cascade.overridden_denies.bits().to_string(),
            effective_permissions: res.effective_permissions.bits().to_string(),
            issue_count: ch_issue_count,
            max_issue_severity: ch_max_sev,
        });
    }

    issues.sort_by(|a, b| {
        severity_rank(&a.severity)
            .cmp(&severity_rank(&b.severity))
            .then_with(|| a.id.cmp(&b.id))
    });

    MemberAuditReport {
        channels: channels_out,
        issues,
        viewable_channels_count: viewable_count,
        writable_channels_count: writable_count,
        read_only_channels_count: read_only_count,
        hidden_channels_count: hidden_count,
        member_overwrite_channel_count: member_ow_channels,
        clash_channel_count: clash_channels,
    }
}

/// `GET /api/roles/members` — Staff-accessible member picker for the User Permissions Debugger.
pub async fn search_roles_members(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Query(query): Query<RoleMemberSearchQuery>,
) -> Result<Json<RoleMemberSearchResponse>, ApiError> {
    let (Some(gid), Some(handle)) = (staff.guild_id_u64, state.discord_handle().await) else {
        return Ok(Json(RoleMemberSearchResponse { members: vec![] }));
    };

    let needle = query
        .q
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(25).clamp(1, 75);
    let include_bots = query.include_bots.unwrap_or(false);
    let now_unix = chrono::Utc::now().timestamp();

    // Copy lightweight matching member snapshots out of Serenity's guild DashMap read guard
    // BEFORE sorting so gateway cache writes are never stalled behind string lowercasing/sorting.
    struct MemberSearchSnapshot {
        id: u64,
        username: String,
        display_name: String,
        avatar_url: String,
        is_bot: bool,
        is_owner: bool,
        timeout_iso: Option<String>,
        role_ids: Vec<u64>,
    }

    let (role_meta, raw_members): (HashMap<u64, (i16, u32)>, Vec<MemberSearchSnapshot>) = handle
        .cache
        .guild(GuildId::new(gid))
        .map(|g| {
            let role_meta: HashMap<u64, (i16, u32)> = g
                .roles
                .iter()
                .map(|r| (r.id.get(), (r.position, r.colour.0)))
                .collect();
            let list: Vec<MemberSearchSnapshot> = g
                .members
                .iter()
                .filter(|m| include_bots || !m.user.bot())
                .map(|m| {
                    let timeout_iso = m
                        .communication_disabled_until
                        .filter(|ts| ts.unix_timestamp() > now_unix)
                        .map(|ts| ts.to_rfc3339());
                    MemberSearchSnapshot {
                        id: m.user.id.get(),
                        username: m.user.name.to_string(),
                        display_name: m.display_name().to_string(),
                        avatar_url: m.face(),
                        is_bot: m.user.bot(),
                        is_owner: m.user.id == g.owner_id,
                        timeout_iso,
                        role_ids: m.roles.iter().map(|r| r.get()).collect(),
                    }
                })
                .collect();
            (role_meta, list)
        })
        .unwrap_or_default();

    let mut matched: Vec<(String, RoleMemberLookupDto)> = raw_members
        .into_iter()
        .filter_map(|m| {
            let display_lower = m.display_name.to_lowercase();
            if let Some(q) = &needle {
                let matches = display_lower.contains(q)
                    || m.username.to_lowercase().contains(q)
                    || m.id.to_string().contains(q);
                if !matches {
                    return None;
                }
            }
            let mut role_pairs: Vec<(i16, Reverse<u64>, u64, u32)> = m
                .role_ids
                .iter()
                .filter_map(|rid| {
                    role_meta
                        .get(rid)
                        .map(|&(pos, color)| (pos, Reverse(*rid), *rid, color))
                })
                .collect();
            role_pairs.sort_by_key(|&(pos, rev, _, _)| Reverse((pos, rev)));
            let top_role_color = role_pairs
                .iter()
                .find(|&&(_, _, _, color)| color != 0)
                .map(|&(_, _, _, color)| color)
                .unwrap_or(0);
            Some((
                display_lower,
                RoleMemberLookupDto {
                    id: m.id.to_string(),
                    username: m.username,
                    display_name: m.display_name,
                    avatar_url: m.avatar_url,
                    is_bot: m.is_bot,
                    is_owner: m.is_owner,
                    is_timed_out: m.timeout_iso.is_some(),
                    communication_disabled_until: m.timeout_iso,
                    role_ids: role_pairs
                        .iter()
                        .map(|&(_, _, id, _)| id.to_string())
                        .collect(),
                    top_role_color,
                },
            ))
        })
        .collect();

    matched.sort_by(|(a_key, _), (b_key, _)| a_key.cmp(b_key));
    matched.truncate(limit);
    let members: Vec<RoleMemberLookupDto> = matched.into_iter().map(|(_, dto)| dto).collect();

    Ok(Json(RoleMemberSearchResponse { members }))
}

/// `GET /api/roles/members/{user_id}/permissions` — Full per-user permissions profile,
/// channel-by-channel effective access, per-member overwrites, and user-specific conflict audit.
pub async fn get_member_permissions(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    Path(user_id_raw): Path<String>,
) -> Result<Json<MemberPermissionsResponse>, ApiError> {
    let uid = parse_snowflake(&user_id_raw)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("User ID: {msg}")))?
        .get();
    let gid = staff.require_guild_id()?;

    let Some(handle) = state.discord_handle().await else {
        return Ok(Json(MemberPermissionsResponse {
            bot_connected: false,
            member: None,
            viewable_channels_count: 0,
            writable_channels_count: 0,
            read_only_channels_count: 0,
            hidden_channels_count: 0,
            member_overwrite_channel_count: 0,
            clash_channel_count: 0,
            issues: vec![],
            channels: vec![],
        }));
    };

    let gcfg = state.guild_config(gid).await;
    let splatted_role_id_str = gcfg.tomato_splatted_role_id.map(|id| id.to_string());

    let bot_uid = handle.cache.current_user().id;
    let target_uid = UserId::new(uid);
    let guild_id = GuildId::new(gid);
    let now_unix = chrono::Utc::now().timestamp();

    // Snapshot lightweight guild data out of Serenity's DashMap read guard BEFORE sorting
    // channels, evaluating cascades, and running `evaluate_and_audit_member`.
    struct ChannelSnapshot {
        id: ChannelId,
        name: String,
        kind: ChannelType,
        position: u16,
        parent_id: Option<ChannelId>,
        overwrites: Vec<serenity::model::channel::PermissionOverwrite>,
    }

    struct GuildMemberPermSnapshot {
        guild_owner_id: UserId,
        member: serenity::model::guild::Member,
        roles_map: HashMap<RoleId, serenity::model::guild::Role>,
        bot_role_ids: Vec<RoleId>,
        channels: Vec<ChannelSnapshot>,
    }

    // Fetch live channels, roles, bot member, and target member from Discord HTTP (with cache fallback)
    // so recent role changes, overwrite edits, hierarchy drags, or timeouts are always reflected accurately.
    let (live_channels_res, live_roles_res, live_bot_member_res, live_target_member_res) = tokio::join!(
        guild_id.channels(&handle.http),
        guild_id.roles(&handle.http),
        guild_id.member(&handle.http, bot_uid),
        guild_id.member(&handle.http, target_uid),
    );
    let live_channels_opt: Option<Vec<ChannelSnapshot>> = live_channels_res.ok().map(|chs| {
        chs.into_iter()
            .filter(|ch| {
                !matches!(
                    ch.base.kind,
                    ChannelType::PublicThread
                        | ChannelType::PrivateThread
                        | ChannelType::NewsThread
                )
            })
            .map(|ch| ChannelSnapshot {
                id: ch.id,
                name: ch.base.name.to_string(),
                kind: ch.base.kind,
                position: ch.position,
                parent_id: ch.parent_id,
                overwrites: ch.permission_overwrites.to_vec(),
            })
            .collect()
    });
    let live_roles_map: Option<HashMap<RoleId, serenity::model::guild::Role>> = live_roles_res
        .ok()
        .map(|roles| roles.into_iter().map(|r| (r.id, r)).collect());
    let live_bot_member = live_bot_member_res.ok();
    let live_target_member = live_target_member_res.ok();

    let snapshot = handle
        .cache
        .guild(guild_id)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Guild metadata is still syncing. Try again in a moment.",
            )
        })
        .and_then(|guild| {
            let member = match live_target_member {
                Some(m) => m,
                None => guild.members.get(&target_uid).cloned().ok_or_else(|| {
                    ApiError::new(
                        StatusCode::NOT_FOUND,
                        "Member not found in this Discord server.",
                    )
                })?,
            };
            let roles_map: HashMap<RoleId, serenity::model::guild::Role> = match live_roles_map {
                Some(map) => map,
                None => guild.roles.iter().map(|r| (r.id, r.clone())).collect(),
            };
            let bot_role_ids: Vec<RoleId> = match &live_bot_member {
                Some(bm) => bm.roles.iter().copied().collect(),
                None => guild
                    .members
                    .get(&bot_uid)
                    .map(|bm| bm.roles.iter().copied().collect())
                    .unwrap_or_default(),
            };
            let channels: Vec<ChannelSnapshot> = match live_channels_opt {
                Some(live_channels) => live_channels,
                None => guild
                    .viewable_channels
                    .iter()
                    .map(|ch| ChannelSnapshot {
                        id: ch.id,
                        name: ch.base.name.to_string(),
                        kind: ch.base.kind,
                        position: ch.position,
                        parent_id: ch.parent_id,
                        overwrites: ch.permission_overwrites.to_vec(),
                    })
                    .collect(),
            };
            Ok(GuildMemberPermSnapshot {
                guild_owner_id: guild.owner_id,
                member,
                roles_map,
                bot_role_ids,
                channels,
            })
        })?;

    let GuildMemberPermSnapshot {
        guild_owner_id,
        member,
        roles_map,
        bot_role_ids,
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

    let mut bot_perms = everyone_perms;
    for rid in &bot_role_ids {
        if let Some(r) = roles_map.get(rid) {
            bot_perms |= r.permissions;
        }
    }
    if bot_uid == guild_owner_id || bot_perms.administrator() {
        bot_perms = Permissions::all();
    }
    let bot_can_manage_roles =
        bot_perms.administrator() || bot_perms.contains(Permissions::MANAGE_ROLES);
    let bot_top_rank = top_rank_of(&bot_role_ids).map(|(pos, rev, _)| (pos, rev));

    let is_guild_owner = member.user.id == guild_owner_id;
    let mut member_roles: Vec<_> = member
        .roles
        .iter()
        .filter(|rid| **rid != everyone_role_id)
        .filter_map(|rid| roles_map.get(rid))
        .collect();
    member_roles.sort_by_key(|r| Reverse((r.position, Reverse(r.id.get()))));

    let mut base_perms = everyone_perms;
    for r in &member_roles {
        base_perms |= r.permissions;
    }
    let is_administrator = is_guild_owner || base_perms.administrator();

    let top_role = member_roles.first().copied();
    let member_top_rank = top_role.map(|r| (r.position, Reverse(r.id.get())));
    let bot_can_manage_member = !is_guild_owner
        && bot_can_manage_roles
        && bot_top_rank.is_some_and(|b| member_top_rank.is_none_or(|m| b > m));

    let unmanageable_role_ids: Vec<String> = member_roles
        .iter()
        .filter(|r| {
            !bot_can_manage_roles
                || bot_top_rank.is_none_or(|b| b <= (r.position, Reverse(r.id.get())))
        })
        .map(|r| r.id.get().to_string())
        .collect();

    let colored_ids: Vec<String> = member_roles
        .iter()
        .filter(|r| r.colour.0 != 0)
        .map(|r| r.id.get().to_string())
        .collect();
    let color_winner_role_id = colored_ids.first().cloned();
    let shadowed_colored_role_ids = if colored_ids.len() > 1 {
        colored_ids[1..].to_vec()
    } else {
        vec![]
    };
    let hoist_winner_role_id = member_roles
        .iter()
        .find(|r| r.hoist())
        .map(|r| r.id.get().to_string());

    let timeout_iso = member
        .communication_disabled_until
        .filter(|ts| ts.unix_timestamp() > now_unix)
        .map(|ts| ts.to_rfc3339());

    let profile = MemberPermissionsProfileDto {
        id: member.user.id.get().to_string(),
        username: member.user.name.to_string(),
        display_name: member.display_name().to_string(),
        avatar_url: member.face(),
        is_bot: member.user.bot(),
        is_guild_owner,
        is_administrator,
        joined_at: member.joined_at.map(|ts| ts.to_rfc3339()),
        is_timed_out: timeout_iso.is_some(),
        communication_disabled_until: timeout_iso,
        role_ids: member_roles
            .iter()
            .map(|r| r.id.get().to_string())
            .collect(),
        top_role_id: top_role.map(|r| r.id.get().to_string()),
        top_role_position: top_role.map(|r| r.position).unwrap_or(0),
        color_winner_role_id,
        shadowed_colored_role_ids,
        hoist_winner_role_id,
        bot_can_manage_member,
        unmanageable_role_ids,
        base_permissions: base_perms.bits().to_string(),
        permission_tags: summarize_member_base_tags(base_perms, is_guild_owner),
    };

    let mut pos_counts: HashMap<i16, usize> = HashMap::new();
    for r in roles_map.values() {
        if r.id != everyone_role_id {
            *pos_counts.entry(r.position).or_insert(0) += 1;
        }
    }
    let roles_by_id: HashMap<String, MatrixRoleDto> = roles_map
        .values()
        .map(|r| {
            let rid = r.id.get();
            (
                rid.to_string(),
                MatrixRoleDto {
                    id: rid.to_string(),
                    name: r.name.to_string(),
                    color: r.colour.0,
                    position: r.position,
                    managed: r.managed(),
                    hoist: r.hoist(),
                    mentionable: r.mentionable(),
                    is_everyone: r.id == everyone_role_id,
                    is_bot_top_role: false,
                    member_count: 0,
                    permissions: r.permissions.bits().to_string(),
                    permission_tags: vec![],
                    role_kind: String::new(),
                    bot_badges: vec![],
                    can_reorder: false,
                    reorder_blocked_reason: None,
                    is_position_tied: r.id != everyone_role_id
                        && pos_counts.get(&r.position).copied().unwrap_or(0) >= 2,
                    viewable_channels_count: 0,
                    writable_channels_count: 0,
                    permission_count: r.permissions.bits().count_ones() as usize,
                    permission_groups: vec![],
                    dangerous_perms: vec![],
                    channel_overwrite_count: 0,
                    bot_usages: vec![],
                    managed_source: None,
                    editable_by_bot: false,
                    editable_by_actor: false,
                    edit_blocked_reason: None,
                    deletable: false,
                    delete_blocked_reason: None,
                    cloneable: false,
                    clone_blocked_reason: None,
                },
            )
        })
        .collect();

    // Order non-category channels by category & Discord position
    let channels_by_id: HashMap<ChannelId, &ChannelSnapshot> =
        channels.iter().map(|ch| (ch.id, ch)).collect();
    let mut category_pos: HashMap<ChannelId, (u16, u64)> = HashMap::new();
    for ch in &channels {
        if ch.kind == ChannelType::Category {
            category_pos.insert(ch.id, (ch.position, ch.id.get()));
        }
    }
    let mut sorted_channels: Vec<&ChannelSnapshot> = channels
        .iter()
        .filter(|ch| ch.kind != ChannelType::Category)
        .collect();
    sorted_channels.sort_by_key(|ch| {
        let cat_key = if let Some(pid) = ch.parent_id {
            let (p_pos, p_id) = category_pos
                .get(&pid)
                .copied()
                .unwrap_or((u16::MAX, pid.get()));
            (1u8, p_pos, p_id)
        } else {
            (0u8, 0u16, 0u64)
        };
        (
            cat_key,
            channel_kind_sort_group(ch.kind),
            ch.position,
            ch.id.get(),
        )
    });

    let member_role_id_set: HashSet<RoleId> = member_roles.iter().map(|r| r.id).collect();
    let mut channel_inputs = Vec::with_capacity(sorted_channels.len());
    for ch in sorted_channels {
        let parent_ch = ch
            .parent_id
            .and_then(|pid| channels_by_id.get(&pid).copied());
        let parent_name = parent_ch.map(|p| p.name.clone());
        let synced_with_parent = parent_ch.map(|p| {
            ch.overwrites.len() == p.overwrites.len()
                && ch.overwrites.iter().all(|ow| p.overwrites.contains(ow))
        });

        let mut everyone_ow = None;
        let mut member_role_ows = Vec::new();
        let mut member_ow = None;
        for ow in &ch.overwrites {
            match ow.kind {
                PermissionOverwriteType::Role(rid) if rid == everyone_role_id => {
                    everyone_ow = Some((ow.allow, ow.deny));
                }
                PermissionOverwriteType::Role(rid) if member_role_id_set.contains(&rid) => {
                    member_role_ows.push((rid.get().to_string(), ow.allow, ow.deny));
                }
                PermissionOverwriteType::Member(mid) if mid == target_uid => {
                    member_ow = Some((ow.allow, ow.deny));
                }
                _ => {}
            }
        }

        channel_inputs.push(MemberChannelAuditInput {
            id: ch.id.get().to_string(),
            name: ch.name.clone(),
            kind: channel_kind_label(ch.kind).to_string(),
            parent_id: ch.parent_id.map(|p| p.get().to_string()),
            parent_name,
            synced_with_parent,
            everyone_ow,
            member_role_ows,
            member_ow,
        });
    }

    let wr_role_str = gcfg.approval_unapproved_role_id.map(|id| id.to_string());
    let wr_ch_str = gcfg
        .approval_waiting_room_channel_id
        .map(|id| id.to_string());
    let mem_role_str = gcfg.approval_member_role_id.map(|id| id.to_string());

    let audit_ctx = MemberAuditContext {
        profile: &profile,
        everyone_base: everyone_perms,
        roles_by_id: &roles_by_id,
        channels: &channel_inputs,
        waiting_room_role_id: wr_role_str.as_deref(),
        waiting_room_channel_id: wr_ch_str.as_deref(),
        member_role_id: mem_role_str.as_deref(),
        splatted_role_id: splatted_role_id_str.as_deref(),
    };
    let report = evaluate_and_audit_member(&audit_ctx);

    Ok(Json(MemberPermissionsResponse {
        bot_connected: true,
        member: Some(profile),
        viewable_channels_count: report.viewable_channels_count,
        writable_channels_count: report.writable_channels_count,
        read_only_channels_count: report.read_only_channels_count,
        hidden_channels_count: report.hidden_channels_count,
        member_overwrite_channel_count: report.member_overwrite_channel_count,
        clash_channel_count: report.clash_channel_count,
        issues: report.issues,
        channels: report.channels,
    }))
}
