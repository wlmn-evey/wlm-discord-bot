use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde::Serialize;
use serenity::model::permissions::Permissions;

use super::roles::{ChannelRoleAccessDto, MatrixChannelDto, MatrixRoleDto};

/// Subset of channel-scoped permissions checked for multi-role overwrite clashes,
/// prerequisite blocks, and redundant overwrites.
const AUDITED_CHANNEL_PERMS: &[(Permissions, &str)] = &[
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
    (Permissions::MENTION_EVERYONE, "Mention @everyone"),
];

fn text_audited_mask() -> Permissions {
    Permissions::VIEW_CHANNEL
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::ADD_REACTIONS
        | Permissions::ATTACH_FILES
        | Permissions::EMBED_LINKS
        | Permissions::CREATE_PUBLIC_THREADS
        | Permissions::SEND_MESSAGES_IN_THREADS
        | Permissions::MANAGE_MESSAGES
        | Permissions::MANAGE_THREADS
        | Permissions::MENTION_EVERYONE
}

fn voice_audited_mask() -> Permissions {
    Permissions::VIEW_CHANNEL
        | Permissions::CONNECT
        | Permissions::SPEAK
        | Permissions::STREAM
        | Permissions::SEND_MESSAGES
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::MUTE_MEMBERS
        | Permissions::MOVE_MEMBERS
}

fn permission_labels(perms: Permissions) -> Vec<String> {
    AUDITED_CHANNEL_PERMS
        .iter()
        .filter(|(bit, _)| perms.contains(*bit))
        .map(|(_, label)| (*label).to_string())
        .collect()
}

fn parse_perms(raw: &str) -> Permissions {
    raw.trim()
        .parse::<u64>()
        .map(Permissions::from_bits_truncate)
        .unwrap_or_else(|_| Permissions::empty())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ConflictFixDto {
    pub label: String,
    pub detail: String,
    /// `"open_overwrite"`, `"open_cascade"`, `"open_priorities"`, or `"discord_manual"`.
    pub action_kind: String,
    pub channel_id: Option<String>,
    pub role_id: Option<String>,
    pub suggested_allow: Option<String>,
    pub suggested_deny: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PermissionConflictDto {
    pub id: String,
    /// `"error"`, `"warning"`, or `"info"`.
    pub severity: String,
    /// `"overwrite_clash"`, `"admin_bypass"`, `"prerequisite_blocked"`, `"hierarchy"`,
    /// `"waiting_room_leak"`, `"sensitive_channel_exposure"`, `"category_drift"`,
    /// or `"redundant_overwrite"`.
    pub category: String,
    pub title: String,
    pub summary: String,
    pub why_discord_does_this: String,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub role_ids: Vec<String>,
    pub affected_member_count: Option<usize>,
    pub permission_names: Vec<String>,
    pub fixes: Vec<ConflictFixDto>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RoleComboDto {
    pub role_ids: Vec<String>,
    pub member_count: usize,
}

/// Pure multi-role Discord channel permission cascade result (for a member holding
/// `@everyone` plus any slice of additional roles).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiRoleCascadeResult {
    pub admin_bypass: bool,
    pub base_permissions: Permissions,
    pub after_everyone_overwrite: Permissions,
    pub combined_role_deny: Permissions,
    pub combined_role_allow: Permissions,
    pub overridden_denies: Permissions,
    pub after_role_overwrites: Permissions,
    pub effective_permissions: Permissions,
    pub can_view: bool,
    pub can_send: bool,
    pub can_connect: bool,
    pub can_speak: bool,
    pub level: String,
}

/// Pure Discord multi-role permission cascade evaluation matching Discord's exact precedence:
/// 1. Base = `@everyone` base OR union of all selected roles' base permissions.
/// 2. If `ADMINISTRATOR` is in Base, bypass all channel overwrites.
/// 3. Apply `@everyone` channel deny, then `@everyone` channel allow.
/// 4. Collect union of all selected roles' channel denies & allows; apply ALL denies first,
///    then ALL allows second (so peer-role Allow always beats peer-role Deny regardless of position).
/// 5. Apply implicit prerequisites (`VIEW_CHANNEL`, `CONNECT` for voice).
pub fn compute_multi_role_channel_cascade(
    everyone_base: Permissions,
    selected_roles_base: &[Permissions],
    everyone_ow: Option<(Permissions, Permissions)>,
    selected_role_ows: &[(Permissions, Permissions)],
    is_voice_like: bool,
) -> MultiRoleCascadeResult {
    let mut base = everyone_base;
    for &p in selected_roles_base {
        base |= p;
    }

    let mut combined_deny = Permissions::empty();
    let mut combined_allow = Permissions::empty();
    for &(allow, deny) in selected_role_ows {
        combined_deny |= deny;
        combined_allow |= allow;
    }
    let overridden_denies = combined_deny & combined_allow;

    if base.administrator() {
        return MultiRoleCascadeResult {
            admin_bypass: true,
            base_permissions: base,
            after_everyone_overwrite: Permissions::all(),
            combined_role_deny: combined_deny,
            combined_role_allow: combined_allow,
            overridden_denies,
            after_role_overwrites: Permissions::all(),
            effective_permissions: Permissions::all(),
            can_view: true,
            can_send: true,
            can_connect: true,
            can_speak: true,
            level: "admin".to_string(),
        };
    }

    let mut after_everyone = base;
    if let Some((allow, deny)) = everyone_ow {
        after_everyone.remove(deny);
        after_everyone.insert(allow);
    }

    let mut after_roles = after_everyone;
    after_roles.remove(combined_deny);
    after_roles.insert(combined_allow);

    let can_view = after_roles.contains(Permissions::VIEW_CHANNEL);
    if !can_view {
        return MultiRoleCascadeResult {
            admin_bypass: false,
            base_permissions: base,
            after_everyone_overwrite: after_everyone,
            combined_role_deny: combined_deny,
            combined_role_allow: combined_allow,
            overridden_denies,
            after_role_overwrites: after_roles,
            effective_permissions: Permissions::empty(),
            can_view: false,
            can_send: false,
            can_connect: false,
            can_speak: false,
            level: "none".to_string(),
        };
    }

    let mut effective = after_roles;
    if !effective.contains(Permissions::SEND_MESSAGES) {
        effective.remove(
            Permissions::ATTACH_FILES | Permissions::EMBED_LINKS | Permissions::MENTION_EVERYONE,
        );
    }
    let can_connect = effective.contains(Permissions::CONNECT);
    if is_voice_like && !can_connect {
        effective.remove(Permissions::SPEAK | Permissions::STREAM);
    }
    let can_send = effective.contains(Permissions::SEND_MESSAGES);
    let can_speak = can_connect && effective.contains(Permissions::SPEAK);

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

    MultiRoleCascadeResult {
        admin_bypass: false,
        base_permissions: base,
        after_everyone_overwrite: after_everyone,
        combined_role_deny: combined_deny,
        combined_role_allow: combined_allow,
        overridden_denies,
        after_role_overwrites: after_roles,
        effective_permissions: effective,
        can_view: true,
        can_send,
        can_connect,
        can_speak,
        level: level.to_string(),
    }
}

/// Inputs required by the pure guild conflict auditor.
pub struct AuditContext<'a> {
    pub roles: &'a [MatrixRoleDto],
    pub channels: &'a [MatrixChannelDto],
    pub bot_top_role_id: Option<&'a str>,
    pub bot_top_position: Option<i16>,
    pub bot_is_admin: bool,
    pub bot_can_manage_roles: bool,
    pub splatted_role_id: Option<&'a str>,
    pub recommended_splatted_position: Option<i16>,
    pub waiting_room_role_id: Option<&'a str>,
    pub waiting_room_channel_id: Option<&'a str>,
    pub member_role_id: Option<&'a str>,
    pub sensitive_channel_ids: Vec<(String, String)>,
    /// Counts of cached non-bot members holding unordered pair `(min_role_id, max_role_id)`.
    pub role_pair_counts: &'a HashMap<(String, String), usize>,
}

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

fn severity_rank(sev: &str) -> u8 {
    match sev {
        "error" => 0,
        "warning" => 1,
        _ => 2,
    }
}

fn is_bot_assigned_role(role: &MatrixRoleDto) -> bool {
    role.role_kind == "onboarding"
        || role.role_kind == "splatted"
        || role.role_kind == "reward"
        || role.bot_badges.iter().any(|b| {
            b == "Member Role"
                || b == "Waiting Room"
                || b == "New In Town"
                || b == "🍅 Splatted"
                || b.starts_with("Level ")
        })
}

fn is_cosmetic_or_member_tier(role: &MatrixRoleDto) -> bool {
    matches!(
        role.role_kind.as_str(),
        "cosmetic" | "splatted" | "reward" | "booster"
    )
}

fn is_staff_moderation_role(role: &MatrixRoleDto) -> bool {
    if role.role_kind != "staff" {
        return false;
    }
    let perms = parse_perms(&role.permissions);
    // Exclude full Administrators from "outranked by cosmetic" warnings only if desired?
    // Actually even an Admin role shouldn't sit below a cosmetic color role because color
    // and kick/ban hierarchy in Discord STILL depend on role position even with ADMINISTRATOR!
    perms.intersects(
        Permissions::ADMINISTRATOR
            | Permissions::MANAGE_ROLES
            | Permissions::KICK_MEMBERS
            | Permissions::BAN_MEMBERS
            | Permissions::MODERATE_MEMBERS
            | Permissions::MANAGE_NICKNAMES,
    ) || role
        .bot_badges
        .iter()
        .any(|b| b == "Flag Mod" || b == "Welcome Wagon")
}

fn role_rank_from_dto(role: &MatrixRoleDto) -> (i16, Reverse<u64>) {
    (
        role.position,
        Reverse(role.id.parse::<u64>().unwrap_or(u64::MAX)),
    )
}

fn role_at_or_above_bot_ceiling(
    role_pos: i16,
    role_id: &str,
    bot_pos: i16,
    bot_top_role_id: Option<&str>,
) -> bool {
    if role_pos != bot_pos {
        return role_pos > bot_pos;
    }
    // Discord tie-breaks equal role positions by giving higher precedence to the smaller snowflake ID.
    match (
        role_id.parse::<u64>(),
        bot_top_role_id.and_then(|id| id.parse::<u64>().ok()),
    ) {
        (Ok(rid), Some(bid)) => rid <= bid,
        _ => true,
    }
}

/// Analyze live roles, channel overwrites, hierarchy, and real member role overlaps
/// to identify permission conflicts, ineffective rules, and actionable fixes.
pub fn audit_roles_and_permissions(ctx: &AuditContext<'_>) -> Vec<PermissionConflictDto> {
    let mut conflicts: Vec<PermissionConflictDto> = Vec::new();
    let roles_by_id: HashMap<&str, &MatrixRoleDto> =
        ctx.roles.iter().map(|r| (r.id.as_str(), r)).collect();
    let everyone_role = ctx.roles.iter().find(|r| r.is_everyone);
    let everyone_id = everyone_role.map(|r| r.id.as_str());
    let everyone_base = everyone_role
        .map(|r| parse_perms(&r.permissions))
        .unwrap_or_else(Permissions::empty);
    let channels_by_id: HashMap<&str, &MatrixChannelDto> =
        ctx.channels.iter().map(|c| (c.id.as_str(), c)).collect();

    // -------------------------------------------------------------------------
    // 1. Hierarchy & Bot Ceiling Checks
    // -------------------------------------------------------------------------
    if let Some(bot_pos) = ctx.bot_top_position {
        let bot_top_name = ctx
            .bot_top_role_id
            .and_then(|id| roles_by_id.get(id))
            .map(|r| format!("@{} (pos #{})", r.name, bot_pos))
            .unwrap_or_else(|| format!("position #{bot_pos}"));
        for role in ctx.roles {
            if role.is_everyone || !is_bot_assigned_role(role) {
                continue;
            }
            let blocked_by_rank =
                role_at_or_above_bot_ceiling(role.position, &role.id, bot_pos, ctx.bot_top_role_id);
            if !ctx.bot_can_manage_roles || blocked_by_rank {
                let reason = if !ctx.bot_can_manage_roles {
                    "the bot is missing the Manage Roles permission.".to_string()
                } else {
                    format!(
                        "@{} (pos #{}) sits at or above the bot's highest role {bot_top_name}.",
                        role.name, role.position
                    )
                };
                conflicts.push(PermissionConflictDto {
                    id: format!("hierarchy:bot_ceiling:{}", role.id),
                    severity: "error".to_string(),
                    category: "hierarchy".to_string(),
                    title: format!("Bot cannot assign or remove @{}", role.name),
                    summary: format!(
                        "@{} is managed automatically by the bot ({}) but {} Discord will reject automated role assignments with Missing Permissions.",
                        role.name,
                        if role.bot_badges.is_empty() {
                            role.role_kind.clone()
                        } else {
                            role.bot_badges.join(", ")
                        },
                        reason
                    ),
                    why_discord_does_this: if ctx.bot_is_admin {
                        "Even when a bot has Administrator, Discord still strictly enforces role-position hierarchy for assigning, removing, and reordering roles (only the Server Owner bypasses role hierarchy).".to_string()
                    } else {
                        "Discord forbids bots from assigning, removing, or reordering any role at or above the bot's own highest role, even with Manage Roles or Administrator.".to_string()
                    },
                    channel_id: None,
                    channel_name: None,
                    role_ids: vec![role.id.clone()],
                    affected_member_count: Some(role.member_count),
                    permission_names: vec!["Manage Roles".to_string()],
                    fixes: vec![
                        ConflictFixDto {
                            label: "Move bot's top role higher in Discord".to_string(),
                            detail: format!(
                                "In Discord Server Settings → Roles, drag {bot_top_name} above @{} (pos #{}){}.",
                                role.name,
                                role.position,
                                if !ctx.bot_can_manage_roles {
                                    " and enable Manage Roles on it"
                                } else {
                                    ""
                                }
                            ),
                            action_kind: "discord_manual".to_string(),
                            channel_id: None,
                            role_id: Some(role.id.clone()),
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                        ConflictFixDto {
                            label: "View Role Priority Ladder".to_string(),
                            detail: "Inspect the Bot Hierarchy Ceiling line in Role Priority & Hierarchy.".to_string(),
                            action_kind: "open_priorities".to_string(),
                            channel_id: None,
                            role_id: Some(role.id.clone()),
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                    ],
                });
            }
        }
        // Check whether the bot's top role sits at too low a position to give every role below it
        // a distinct Discord integer slot (e.g. when newly-created roles are all tied at pos #1).
        let manageable_below_bot: Vec<&MatrixRoleDto> = ctx
            .roles
            .iter()
            .filter(|r| {
                !r.is_everyone
                    && !role_at_or_above_bot_ceiling(
                        r.position,
                        &r.id,
                        bot_pos,
                        ctx.bot_top_role_id,
                    )
            })
            .collect();
        let available_slots = bot_pos.saturating_sub(1).max(0) as usize;
        let bot_ceiling_compressed = ctx.bot_can_manage_roles
            && !manageable_below_bot.is_empty()
            && available_slots < manageable_below_bot.len();

        if bot_ceiling_compressed {
            let title = if bot_pos <= 1 {
                format!(
                    "Bot role {bot_top_name} is tied at position #1 — role reordering is blocked"
                )
            } else {
                format!(
                    "Bot role {bot_top_name} has only {available_slots} slot(s) for {} managed roles",
                    manageable_below_bot.len()
                )
            };
            let mut involved: Vec<String> = ctx
                .bot_top_role_id
                .map(|id| vec![id.to_string()])
                .unwrap_or_default();
            involved.extend(manageable_below_bot.iter().take(6).map(|r| r.id.clone()));

            conflicts.push(PermissionConflictDto {
                id: "hierarchy:bot_ceiling_compressed".to_string(),
                severity: "error".to_string(),
                category: "hierarchy".to_string(),
                title,
                summary: format!(
                    "{} role(s) sit below {bot_top_name}, but Discord only allows setting positions in 1..{} strictly below the bot's top role. Until {bot_top_name} is dragged higher once in Discord, roles stay tied by creation order and automated/dashboard reordering cannot spread them out.",
                    manageable_below_bot.len(),
                    bot_pos.saturating_sub(1).max(1)
                ),
                why_discord_does_this: "Discord creates new roles at position #1 without renumbering existing roles, and forbids bots from moving any role to a position greater than or equal to the bot's own highest role position (even with Administrator).".to_string(),
                channel_id: None,
                channel_name: None,
                role_ids: involved,
                affected_member_count: None,
                permission_names: vec!["Role Hierarchy".to_string(), "Manage Roles".to_string()],
                fixes: vec![
                    ConflictFixDto {
                        label: "Drag bot role to the top once in Discord".to_string(),
                        detail: format!(
                            "Open Discord Server Settings → Roles, drag {bot_top_name} above all managed roles, and click Save Changes. Discord will assign unique positions 1..N and immediately unlock dashboard and /role reordering."
                        ),
                        action_kind: "discord_manual".to_string(),
                        channel_id: None,
                        role_id: ctx.bot_top_role_id.map(str::to_string),
                        suggested_allow: None,
                        suggested_deny: None,
                    },
                    ConflictFixDto {
                        label: "View Role Priority & Recommended Order".to_string(),
                        detail: "Inspect the current ladder and recommended role order in Role Priority & Hierarchy.".to_string(),
                        action_kind: "open_priorities".to_string(),
                        channel_id: None,
                        role_id: ctx.bot_top_role_id.map(str::to_string),
                        suggested_allow: None,
                        suggested_deny: None,
                    },
                ],
            });
        }

        // Tied Discord role positions (two or more non-@everyone roles sharing an integer position).
        let mut roles_by_pos: HashMap<i16, Vec<&MatrixRoleDto>> = HashMap::new();
        for role in ctx.roles {
            if role.is_everyone {
                continue;
            }
            roles_by_pos.entry(role.position).or_default().push(role);
        }
        let mut tied_groups: Vec<(i16, Vec<&MatrixRoleDto>)> = roles_by_pos
            .into_iter()
            .filter(|(_, list)| list.len() >= 2)
            .collect();
        tied_groups.sort_by_key(|(pos, _)| Reverse(*pos));
        let has_ties_beyond_compressed_bot = !tied_groups.is_empty()
            && (!bot_ceiling_compressed || tied_groups.iter().any(|(pos, _)| *pos != bot_pos));
        if has_ties_beyond_compressed_bot {
            let tied_role_count: usize = tied_groups.iter().map(|(_, g)| g.len()).sum();
            let group_desc: Vec<String> = tied_groups
                .iter()
                .take(3)
                .map(|(pos, g)| {
                    let names = g
                        .iter()
                        .take(4)
                        .map(|r| format!("@{}", r.name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("pos #{pos} ({names})")
                })
                .collect();
            let involved: Vec<String> = tied_groups
                .iter()
                .flat_map(|(_, g)| g.iter().map(|r| r.id.clone()))
                .take(8)
                .collect();
            conflicts.push(PermissionConflictDto {
                id: "hierarchy:tied_positions".to_string(),
                severity: "warning".to_string(),
                category: "hierarchy".to_string(),
                title: format!(
                    "{tied_role_count} roles share tied Discord position(s)"
                ),
                summary: format!(
                    "Duplicate role positions detected at {}. When roles tie on position, Discord silently ranks older roles above newer ones, which can make @Member override @Moderator or @🍅 Splatted display colors.",
                    group_desc.join("; ")
                ),
                why_discord_does_this: "Discord allows multiple roles to share the same position number and falls back to snowflake ID (creation order) to pick which role wins display color and moderation hierarchy.".to_string(),
                channel_id: None,
                channel_name: None,
                role_ids: involved,
                affected_member_count: None,
                permission_names: vec!["Role Hierarchy".to_string(), "Display Color".to_string()],
                fixes: vec![ConflictFixDto {
                    label: "Normalize Tied Positions in Role Priority".to_string(),
                    detail: "Open Role Priority & Hierarchy and click Normalize Tied Positions (or Apply Recommended Order) to give every managed role its own unique position.".to_string(),
                    action_kind: "open_priorities".to_string(),
                    channel_id: None,
                    role_id: None,
                    suggested_allow: None,
                    suggested_deny: None,
                }],
            });
        }
    }

    // Cosmetic / Reward / Onboarding / Splatted roles sitting above Staff roles
    // (evaluated using Discord's exact `(position, Reverse(snowflake_id))` tie-breaker!)
    let staff_roles: Vec<&MatrixRoleDto> = ctx
        .roles
        .iter()
        .filter(|r| is_staff_moderation_role(r))
        .collect();
    if let Some(lowest_staff) = staff_roles.iter().min_by_key(|r| role_rank_from_dto(r)) {
        let lowest_staff_rank = role_rank_from_dto(lowest_staff);
        for role in ctx.roles {
            if role.is_everyone
                || role.managed
                || (!is_cosmetic_or_member_tier(role) && role.role_kind != "onboarding")
            {
                continue;
            }
            let role_rank = role_rank_from_dto(role);
            if role_rank > lowest_staff_rank {
                let outranked_staff: Vec<&MatrixRoleDto> = staff_roles
                    .iter()
                    .copied()
                    .filter(|s| role_rank > role_rank_from_dto(s))
                    .collect();
                let staff_names = outranked_staff
                    .iter()
                    .take(3)
                    .map(|s| format!("@{}", s.name))
                    .collect::<Vec<_>>()
                    .join(", ");
                let tied_with_staff = outranked_staff.iter().any(|s| s.position == role.position);
                let mut involved = vec![role.id.clone()];
                involved.extend(outranked_staff.iter().map(|s| s.id.clone()));

                let kind_label = if role.role_kind == "onboarding" {
                    "Member/onboarding role"
                } else {
                    "Cosmetic/reward role"
                };
                let tie_clause = if tied_with_staff {
                    format!(
                        " (tied at position #{}, where Discord's creation-order tie-breaker puts @{} ahead)",
                        role.position, role.name
                    )
                } else {
                    format!(" (position #{})", role.position)
                };

                conflicts.push(PermissionConflictDto {
                    id: format!("hierarchy:cosmetic_above_staff:{}", role.id),
                    severity: "error".to_string(),
                    category: "hierarchy".to_string(),
                    title: format!("{kind_label} @{} outranks staff ({staff_names})", role.name),
                    summary: format!(
                        "@{}{tie_clause} sits above {staff_names}. Staff members with lower hierarchy rank cannot timeout, kick, ban, or manage nicknames for anyone wearing @{}, and its color overrides staff display colors.",
                        role.name, role.name
                    ),
                    why_discord_does_this: "Discord enforces strict role-position hierarchy (and snowflake ID tie-breaking when positions match) for moderation actions and username colors — a moderator cannot act on anyone whose highest role is at or above their own highest role.".to_string(),
                    channel_id: None,
                    channel_name: None,
                    role_ids: involved,
                    affected_member_count: Some(role.member_count),
                    permission_names: vec!["Role Hierarchy".to_string()],
                    fixes: vec![ConflictFixDto {
                        label: format!("Move @{} below {staff_names}", role.name),
                        detail: format!(
                            "Open Role Priority & Hierarchy and apply Recommended Order (or drag @{} below {staff_names}).",
                            role.name
                        ),
                        action_kind: "open_priorities".to_string(),
                        channel_id: None,
                        role_id: Some(role.id.clone()),
                        suggested_allow: None,
                        suggested_deny: None,
                    }],
                });
            }
        }
    }

    // Splatted color shadowed by higher colored non-staff role (including snowflake-ID ties!)
    if let Some(splatted_id) = ctx.splatted_role_id
        && let Some(splatted_role) = roles_by_id.get(splatted_id)
    {
        let splatted_rank = role_rank_from_dto(splatted_role);
        let shadowing: Vec<&MatrixRoleDto> = ctx
            .roles
            .iter()
            .filter(|r| {
                r.id != splatted_id
                    && !r.is_everyone
                    && r.color != 0
                    && role_rank_from_dto(r) > splatted_rank
                    && !is_staff_moderation_role(r)
                    && r.role_kind != "bot"
                    && Some(r.id.as_str()) != ctx.bot_top_role_id
            })
            .collect();
        if ctx.recommended_splatted_position.is_some() || !shadowing.is_empty() {
            let shadow_names = if shadowing.is_empty() {
                "higher colored cosmetic roles".to_string()
            } else {
                shadowing
                    .iter()
                    .take(3)
                    .map(|r| format!("@{}", r.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut involved = vec![splatted_role.id.clone()];
            involved.extend(shadowing.iter().take(3).map(|r| r.id.clone()));

            let fix = if let Some(rec_pos) = ctx.recommended_splatted_position {
                ConflictFixDto {
                    label: "Auto-Position 🍅 Splatted Above Cosmetics".to_string(),
                    detail: format!(
                        "Open Role Priority & Hierarchy and click Auto-Position to move @{} up to position #{rec_pos} (still safely below staff).",
                        splatted_role.name
                    ),
                    action_kind: "open_priorities".to_string(),
                    channel_id: None,
                    role_id: Some(splatted_role.id.clone()),
                    suggested_allow: None,
                    suggested_deny: None,
                }
            } else {
                ConflictFixDto {
                    label: "Review Role Order in Role Priority & Hierarchy".to_string(),
                    detail: format!(
                        "Ensure @{} sits above {shadow_names} and below staff roles (if roles are tied at position #1, drag the bot role up once in Discord first).",
                        splatted_role.name
                    ),
                    action_kind: "open_priorities".to_string(),
                    channel_id: None,
                    role_id: Some(splatted_role.id.clone()),
                    suggested_allow: None,
                    suggested_deny: None,
                }
            };

            conflicts.push(PermissionConflictDto {
                id: format!("hierarchy:splatted_color:{splatted_id}"),
                severity: "warning".to_string(),
                category: "hierarchy".to_string(),
                title: format!("@{} color is shadowed by {shadow_names}", splatted_role.name),
                summary: format!(
                    "@{} is at position #{}, ranked below {shadow_names}. Members who also wear those colored roles will keep their old username color instead of turning tomato red when splatted.",
                    splatted_role.name, splatted_role.position
                ),
                why_discord_does_this: "Discord displays the color of a member's highest-ranked role (by position, then creation order on ties) that has a non-default color.".to_string(),
                channel_id: None,
                channel_name: None,
                role_ids: involved,
                affected_member_count: Some(splatted_role.member_count),
                permission_names: vec!["Display Color".to_string()],
                fixes: vec![fix],
            });
        }
    }

    // Mutually exclusive Waiting Room + Member overlap on real members
    if let (Some(wr_id), Some(mem_id)) = (ctx.waiting_room_role_id, ctx.member_role_id)
        && wr_id != mem_id
    {
        let overlap = ctx
            .role_pair_counts
            .get(&canonical_pair(wr_id, mem_id))
            .copied()
            .unwrap_or(0);
        if overlap > 0 {
            let wr_name = roles_by_id
                .get(wr_id)
                .map(|r| r.name.as_str())
                .unwrap_or("Waiting Room");
            let mem_name = roles_by_id
                .get(mem_id)
                .map(|r| r.name.as_str())
                .unwrap_or("Member");
            conflicts.push(PermissionConflictDto {
                id: format!("waiting_room:dual_roles:{wr_id}:{mem_id}"),
                severity: "error".to_string(),
                category: "waiting_room_leak".to_string(),
                title: format!(
                    "{overlap} {} hold both @{wr_name} and @{mem_name}",
                    if overlap == 1 { "member" } else { "members" }
                ),
                summary: format!(
                    "@{wr_name} and @{mem_name} are meant to be mutually exclusive. Because Discord unions base permissions and lets role Allows override role Denies, members holding both roles get full @{mem_name} access while still appearing unapproved."
                ),
                why_discord_does_this: "Discord combines all roles a member holds: any Allow overwrite on @Member overrides a Deny overwrite on @Waiting Room.".to_string(),
                channel_id: ctx.waiting_room_channel_id.map(str::to_string),
                channel_name: ctx
                    .waiting_room_channel_id
                    .and_then(|cid| channels_by_id.get(cid))
                    .map(|c| c.name.clone()),
                role_ids: vec![wr_id.to_string(), mem_id.to_string()],
                affected_member_count: Some(overlap),
                permission_names: vec!["View Channel".to_string(), "Send Messages".to_string()],
                fixes: vec![
                    ConflictFixDto {
                        label: "Simulate this role mix in Cascade Visualizer".to_string(),
                        detail: format!(
                            "Inspect what a member with both @{wr_name} + @{mem_name} can access across your channels."
                        ),
                        action_kind: "open_cascade".to_string(),
                        channel_id: ctx
                            .channels
                            .iter()
                            .find(|c| {
                                c.kind != "category"
                                    && Some(c.id.as_str()) != ctx.waiting_room_channel_id
                            })
                            .map(|c| c.id.clone()),
                        role_id: None,
                        suggested_allow: None,
                        suggested_deny: None,
                    },
                    ConflictFixDto {
                        label: "Review Waiting Room members".to_string(),
                        detail: "Open Welcome Wagon → Waiting Room or remove the stale role in Discord so each member only holds one onboarding state.".to_string(),
                        action_kind: "discord_manual".to_string(),
                        channel_id: None,
                        role_id: Some(wr_id.to_string()),
                        suggested_allow: None,
                        suggested_deny: None,
                    },
                ],
            });
        }
    }

    // -------------------------------------------------------------------------
    // 2. Per-Channel Permission Cascade & Overwrite Checks
    // -------------------------------------------------------------------------
    let sensitive_map: HashMap<&str, &str> = ctx
        .sensitive_channel_ids
        .iter()
        .map(|(cid, label)| (cid.as_str(), label.as_str()))
        .collect();

    for ch in ctx.channels {
        let is_category = ch.kind == "category";
        let is_voice_like = ch.kind == "voice" || ch.kind == "stage";
        let audit_mask = if is_voice_like {
            voice_audited_mask()
        } else {
            text_audited_mask()
        };

        let everyone_cell: Option<&ChannelRoleAccessDto> =
            everyone_id.and_then(|eid| ch.access.get(eid));
        let everyone_ow = everyone_cell
            .map(|c| {
                (
                    parse_perms(&c.overwrite_allow),
                    parse_perms(&c.overwrite_deny),
                )
            })
            .unwrap_or_else(|| (Permissions::empty(), Permissions::empty()));

        // 2a. Waiting room channel visibility & isolation checks
        if !is_category
            && let (Some(wr_cid), Some(wr_rid)) =
                (ctx.waiting_room_channel_id, ctx.waiting_room_role_id)
            && let Some(wr_cell) = ch.access.get(wr_rid)
        {
            let wr_name = roles_by_id
                .get(wr_rid)
                .map(|r| r.name.as_str())
                .unwrap_or("Waiting Room");
            if ch.id == wr_cid && !wr_cell.can_view {
                let current_allow = parse_perms(&wr_cell.overwrite_allow);
                let current_deny = parse_perms(&wr_cell.overwrite_deny);
                let fix_allow = current_allow | Permissions::VIEW_CHANNEL;
                let fix_deny = current_deny - Permissions::VIEW_CHANNEL;
                conflicts.push(PermissionConflictDto {
                    id: format!("waiting_room:locked_out:{}:{}", ch.id, wr_rid),
                    severity: "error".to_string(),
                    category: "waiting_room_leak".to_string(),
                    title: format!("@{wr_name} cannot view #{} (Waiting Room)", ch.name),
                    summary: format!(
                        "Unapproved newcomers with @{wr_name} cannot see their own waiting room channel #{}, so they won't see the pronoun onboarding card.",
                        ch.name
                    ),
                    why_discord_does_this: "Missing View Channel hides the channel completely, overriding all other permissions.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![wr_rid.to_string()],
                    affected_member_count: roles_by_id.get(wr_rid).map(|r| r.member_count),
                    permission_names: vec!["View Channel".to_string()],
                    fixes: vec![ConflictFixDto {
                        label: format!("Allow View Channel for @{wr_name}"),
                        detail: format!(
                            "Set View Channel to Allow on @{wr_name} in #{}.",
                            ch.name
                        ),
                        action_kind: "open_overwrite".to_string(),
                        channel_id: Some(ch.id.clone()),
                        role_id: Some(wr_rid.to_string()),
                        suggested_allow: Some(fix_allow.bits().to_string()),
                        suggested_deny: Some(fix_deny.bits().to_string()),
                    }],
                });
            } else if ch.id != wr_cid
                && ctx.member_role_id.is_some()
                && wr_cell.can_view
                && wr_cell.can_send
                && wr_cell.level != "admin"
            {
                // Unapproved waiting-room role can post in a channel outside the waiting room!
                let current_allow = parse_perms(&wr_cell.overwrite_allow);
                let current_deny = parse_perms(&wr_cell.overwrite_deny);
                let fix_allow =
                    current_allow - Permissions::VIEW_CHANNEL - Permissions::SEND_MESSAGES;
                let fix_deny = current_deny | Permissions::VIEW_CHANNEL;
                conflicts.push(PermissionConflictDto {
                    id: format!("waiting_room:can_post_outside:{}:{}", ch.id, wr_rid),
                    severity: "warning".to_string(),
                    category: "waiting_room_leak".to_string(),
                    title: format!("Unapproved @{wr_name} can chat in #{}", ch.name),
                    summary: format!(
                        "Newcomers in @{wr_name} currently have View + Send Messages in #{} (outside your configured waiting room channel).",
                        ch.name
                    ),
                    why_discord_does_this: "Because @everyone inherits base permissions unless explicitly denied, unapproved roles can see and chat in channels where @everyone is left open.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![wr_rid.to_string()],
                    affected_member_count: roles_by_id.get(wr_rid).map(|r| r.member_count),
                    permission_names: vec!["View Channel".to_string(), "Send Messages".to_string()],
                    fixes: vec![
                        ConflictFixDto {
                            label: format!("Deny View Channel for @{wr_name} in #{}", ch.name),
                            detail: format!(
                                "Restrict @{wr_name} in #{} (or deny View Channel for @everyone and allow @Member instead).",
                                ch.name
                            ),
                            action_kind: "open_overwrite".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(wr_rid.to_string()),
                            suggested_allow: Some(fix_allow.bits().to_string()),
                            suggested_deny: Some(fix_deny.bits().to_string()),
                        },
                        ConflictFixDto {
                            label: "Inspect in Cascade Visualizer".to_string(),
                            detail: format!("Trace why @{wr_name} currently gets chat access in #{}.", ch.name),
                            action_kind: "open_cascade".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: None,
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                    ],
                });
            }
        }

        // 2b. Sensitive staff channels viewable by @everyone or @Member
        if !is_category && let Some(channel_purpose) = sensitive_map.get(ch.id.as_str()) {
            let mut exposed_roles: Vec<&MatrixRoleDto> = Vec::new();
            if let Some(ev_role) = everyone_role
                && everyone_cell.is_some_and(|c| c.can_view)
            {
                exposed_roles.push(ev_role);
            }
            if let Some(mem_id) = ctx.member_role_id
                && let Some(mem_role) = roles_by_id.get(mem_id)
                && ch.access.get(mem_id).is_some_and(|c| c.can_view)
                && !exposed_roles.iter().any(|r| r.id == mem_role.id)
            {
                exposed_roles.push(mem_role);
            }
            if !exposed_roles.is_empty() {
                let names = exposed_roles
                    .iter()
                    .map(|r| {
                        if r.is_everyone {
                            "@everyone".to_string()
                        } else {
                            format!("@{}", r.name)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" & ");
                let target_role = exposed_roles[0];
                let target_cell = ch.access.get(&target_role.id);
                let cur_allow = target_cell
                    .map(|c| parse_perms(&c.overwrite_allow))
                    .unwrap_or_else(Permissions::empty);
                let cur_deny = target_cell
                    .map(|c| parse_perms(&c.overwrite_deny))
                    .unwrap_or_else(Permissions::empty);
                let fix_allow = cur_allow - Permissions::VIEW_CHANNEL;
                let fix_deny = cur_deny | Permissions::VIEW_CHANNEL;

                conflicts.push(PermissionConflictDto {
                    id: format!("sensitive:exposed:{}", ch.id),
                    severity: "error".to_string(),
                    category: "sensitive_channel_exposure".to_string(),
                    title: format!("Staff {channel_purpose} #{} is visible to {names}", ch.name),
                    summary: format!(
                        "#{} is configured as your {channel_purpose}, but {names} currently has View Channel access. Regular members may see moderation logs or staff reports.",
                        ch.name
                    ),
                    why_discord_does_this: "Unless @everyone is explicitly denied View Channel on private staff channels, all members inherit View Channel from server base permissions.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: exposed_roles.iter().map(|r| r.id.clone()).collect(),
                    affected_member_count: Some(target_role.member_count),
                    permission_names: vec!["View Channel".to_string()],
                    fixes: vec![
                        ConflictFixDto {
                            label: format!(
                                "Deny View Channel for {}",
                                if target_role.is_everyone {
                                    "@everyone".to_string()
                                } else {
                                    format!("@{}", target_role.name)
                                }
                            ),
                            detail: format!(
                                "Deny View Channel for {} in #{}, and ensure only staff roles have explicit Allow View Channel.",
                                if target_role.is_everyone {
                                    "@everyone".to_string()
                                } else {
                                    format!("@{}", target_role.name)
                                },
                                ch.name
                            ),
                            action_kind: "open_overwrite".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(target_role.id.clone()),
                            suggested_allow: Some(fix_allow.bits().to_string()),
                            suggested_deny: Some(fix_deny.bits().to_string()),
                        },
                        ConflictFixDto {
                            label: "Inspect in Cascade Visualizer".to_string(),
                            detail: format!("Trace why {names} can currently see #{}.", ch.name),
                            action_kind: "open_cascade".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: None,
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                    ],
                });
            }
        }

        // 2c. Category Drift that EXPANDS @everyone access compared to parent category
        if !is_category
            && ch.synced_with_parent == Some(false)
            && let (Some(pid), Some(eid)) = (ch.parent_id.as_deref(), everyone_id)
            && let (Some(parent), Some(ch_ev)) = (channels_by_id.get(pid), everyone_cell)
            && let Some(parent_ev) = parent.access.get(eid)
        {
            let expanded_view = !parent_ev.can_view && ch_ev.can_view;
            let expanded_send = parent_ev.can_view
                && !parent_ev.can_send
                && ch_ev.can_view
                && ch_ev.can_send
                && !is_voice_like;
            if expanded_view || expanded_send {
                let mut expanded_perms = Vec::new();
                if expanded_view {
                    expanded_perms.push("View Channel".to_string());
                }
                if expanded_send {
                    expanded_perms.push("Send Messages".to_string());
                }
                let parent_ev_allow = parse_perms(&parent_ev.overwrite_allow);
                let parent_ev_deny = parse_perms(&parent_ev.overwrite_deny);
                conflicts.push(PermissionConflictDto {
                    id: format!("category_drift:expanded:{}", ch.id),
                    severity: "warning".to_string(),
                    category: "category_drift".to_string(),
                    title: format!(
                        "#{} grants @everyone {} despite locked category 📁 {}",
                        ch.name,
                        expanded_perms.join(" & "),
                        parent.name
                    ),
                    summary: format!(
                        "#{} is out of sync with its parent category 📁 {}. The category restricts @everyone, but this channel overrides that and grants {}.",
                        ch.name,
                        parent.name,
                        expanded_perms.join(" & ")
                    ),
                    why_discord_does_this: "Discord does NOT inherit category permissions at runtime — once a channel is unsynced, its own overwrites completely replace the category's rules.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![eid.to_string()],
                    affected_member_count: everyone_role.map(|r| r.member_count),
                    permission_names: expanded_perms,
                    fixes: vec![
                        ConflictFixDto {
                            label: "Match category's @everyone overwrite".to_string(),
                            detail: format!(
                                "Apply 📁 {}'s @everyone overwrite to #{} (or click Sync Permissions in Discord).",
                                parent.name, ch.name
                            ),
                            action_kind: "open_overwrite".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(eid.to_string()),
                            suggested_allow: Some(parent_ev_allow.bits().to_string()),
                            suggested_deny: Some(parent_ev_deny.bits().to_string()),
                        },
                        ConflictFixDto {
                            label: "Inspect in Cascade Visualizer".to_string(),
                            detail: format!("Check effective @everyone permissions in #{}.", ch.name),
                            action_kind: "open_cascade".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: None,
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                    ],
                });
            }
        }

        // Gather non-@everyone roles with explicit overwrites on this channel
        let mut explicit_denies: Vec<(&MatrixRoleDto, Permissions, Permissions)> = Vec::new();
        let mut explicit_allows: Vec<(&MatrixRoleDto, Permissions, Permissions)> = Vec::new();

        for role in ctx.roles {
            let Some(cell) = ch.access.get(&role.id) else {
                continue;
            };
            let allow = parse_perms(&cell.overwrite_allow);
            let deny = parse_perms(&cell.overwrite_deny);
            let role_base = parse_perms(&role.permissions);

            // 2d. Admin Bypass: Explicit DENY on an Administrator role
            if !role.is_everyone && cell.level == "admin" && !deny.is_empty() {
                let denied_labels = permission_labels(deny);
                let perm_names = if denied_labels.is_empty() {
                    vec!["Channel Deny".to_string()]
                } else {
                    denied_labels
                };
                conflicts.push(PermissionConflictDto {
                    id: format!("admin_bypass:{}:{}", ch.id, role.id),
                    severity: "warning".to_string(),
                    category: "admin_bypass".to_string(),
                    title: format!("Channel deny on @{} is ignored in #{}", role.name, ch.name),
                    summary: format!(
                        "#{} explicitly denies {} for @{}, but @{} has server-wide Administrator, so those denies have zero effect.",
                        ch.name,
                        perm_names.join(", "),
                        role.name,
                        role.name
                    ),
                    why_discord_does_this: "Discord's Administrator permission bypasses every channel permission overwrite completely — you cannot lock Administrators out of any channel.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![role.id.clone()],
                    affected_member_count: Some(role.member_count),
                    permission_names: perm_names,
                    fixes: vec![
                        ConflictFixDto {
                            label: "Remove Administrator or clean up dead rule".to_string(),
                            detail: format!(
                                "If @{} should be restricted in #{}, remove Administrator in Discord Role Settings. Otherwise clear the dead deny overwrite in Discord.",
                                role.name, ch.name
                            ),
                            action_kind: "discord_manual".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(role.id.clone()),
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                        ConflictFixDto {
                            label: "Inspect in Cascade Visualizer".to_string(),
                            detail: "See how Administrator short-circuits Stage 1 of the cascade.".to_string(),
                            action_kind: "open_cascade".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: None,
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                    ],
                });
                continue;
            }

            if !role.is_everyone && cell.has_explicit_overwrite {
                if !(deny & audit_mask).is_empty() {
                    explicit_denies.push((role, allow, deny));
                }
                if !(allow & audit_mask).is_empty() {
                    explicit_allows.push((role, allow, deny));
                }
            }

            // 2e. Prerequisite Blocked: Allowed permissions nullified by missing View / Connect / Send
            if !is_category && cell.level != "admin" {
                let effective = parse_perms(&cell.effective_permissions);
                let usable_allow = allow & audit_mask;

                // Case A: Allowed channel actions, but cannot View Channel
                let non_view_allows = usable_allow - Permissions::VIEW_CHANNEL;
                if !cell.can_view && !non_view_allows.is_empty() {
                    let labels = permission_labels(non_view_allows);
                    let fix_allow = allow | Permissions::VIEW_CHANNEL;
                    let fix_deny = deny - Permissions::VIEW_CHANNEL;
                    let role_display = if role.is_everyone {
                        "@everyone".to_string()
                    } else {
                        format!("@{}", role.name)
                    };
                    conflicts.push(PermissionConflictDto {
                        id: format!("prereq:no_view:{}:{}", ch.id, role.id),
                        severity: "warning".to_string(),
                        category: "prerequisite_blocked".to_string(),
                        title: format!(
                            "{role_display} allows {} in #{} but cannot View Channel",
                            labels.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                            ch.name
                        ),
                        summary: format!(
                            "{role_display} has explicit Allow for {} in #{}, but View Channel is OFF. Members with only this role cannot see #{} at all, so those allows do nothing.",
                            labels.join(", "),
                            ch.name,
                            ch.name
                        ),
                        why_discord_does_this: "In Discord, View Channel is a hard prerequisite for all channel permissions — without it, Send Messages, Reactions, and Voice Connect are silently blocked.".to_string(),
                        channel_id: Some(ch.id.clone()),
                        channel_name: Some(ch.name.clone()),
                        role_ids: vec![role.id.clone()],
                        affected_member_count: Some(role.member_count),
                        permission_names: labels,
                        fixes: vec![
                            ConflictFixDto {
                                label: format!("Also Allow View Channel for {role_display}"),
                                detail: format!(
                                    "Turn View Channel to Allow on {role_display} in #{} so those permissions take effect.",
                                    ch.name
                                ),
                                action_kind: "open_overwrite".to_string(),
                                channel_id: Some(ch.id.clone()),
                                role_id: Some(role.id.clone()),
                                suggested_allow: Some(fix_allow.bits().to_string()),
                                suggested_deny: Some(fix_deny.bits().to_string()),
                            },
                            ConflictFixDto {
                                label: "Inspect in Cascade Visualizer".to_string(),
                                detail: "See Stage 5 prerequisites blocking these permissions.".to_string(),
                                action_kind: "open_cascade".to_string(),
                                channel_id: Some(ch.id.clone()),
                                role_id: None,
                                suggested_allow: None,
                                suggested_deny: None,
                            },
                        ],
                    });
                } else if cell.can_view && is_voice_like {
                    // Case B: Voice channel allows SPEAK/STREAM without CONNECT
                    let voice_dep = usable_allow & (Permissions::SPEAK | Permissions::STREAM);
                    if !cell.can_connect && !voice_dep.is_empty() {
                        let labels = permission_labels(voice_dep);
                        let fix_allow = allow | Permissions::CONNECT;
                        let fix_deny = deny - Permissions::CONNECT;
                        let role_display = if role.is_everyone {
                            "@everyone".to_string()
                        } else {
                            format!("@{}", role.name)
                        };
                        conflicts.push(PermissionConflictDto {
                            id: format!("prereq:no_connect:{}:{}", ch.id, role.id),
                            severity: "warning".to_string(),
                            category: "prerequisite_blocked".to_string(),
                            title: format!(
                                "{role_display} allows {} in 🔊 {} without Connect",
                                labels.join(", "),
                                ch.name
                            ),
                            summary: format!(
                                "{role_display} explicitly allows {} in {}, but Connect is OFF — members cannot join the voice channel to use it.",
                                labels.join(", "),
                                ch.name
                            ),
                            why_discord_does_this: "Speak and Video/Screen Share require Connect to be enabled in the same voice or stage channel.".to_string(),
                            channel_id: Some(ch.id.clone()),
                            channel_name: Some(ch.name.clone()),
                            role_ids: vec![role.id.clone()],
                            affected_member_count: Some(role.member_count),
                            permission_names: labels,
                            fixes: vec![ConflictFixDto {
                                label: format!("Also Allow Connect for {role_display}"),
                                detail: format!("Enable Connect on {role_display} in {}.", ch.name),
                                action_kind: "open_overwrite".to_string(),
                                channel_id: Some(ch.id.clone()),
                                role_id: Some(role.id.clone()),
                                suggested_allow: Some(fix_allow.bits().to_string()),
                                suggested_deny: Some(fix_deny.bits().to_string()),
                            }],
                        });
                    }
                } else if cell.can_view && !is_voice_like {
                    // Case C: Text channel allows ATTACH_FILES / EMBED_LINKS without SEND_MESSAGES
                    let send_dep =
                        usable_allow & (Permissions::ATTACH_FILES | Permissions::EMBED_LINKS);
                    if !effective.contains(Permissions::SEND_MESSAGES) && !send_dep.is_empty() {
                        let labels = permission_labels(send_dep);
                        let fix_allow = allow | Permissions::SEND_MESSAGES;
                        let fix_deny = deny - Permissions::SEND_MESSAGES;
                        let role_display = if role.is_everyone {
                            "@everyone".to_string()
                        } else {
                            format!("@{}", role.name)
                        };
                        conflicts.push(PermissionConflictDto {
                            id: format!("prereq:no_send:{}:{}", ch.id, role.id),
                            severity: "info".to_string(),
                            category: "prerequisite_blocked".to_string(),
                            title: format!(
                                "{role_display} allows {} in #{} without Send Messages",
                                labels.join(", "),
                                ch.name
                            ),
                            summary: format!(
                                "{role_display} explicitly allows {} in #{}, but Send Messages is OFF (read-only), so members cannot post files or links.",
                                labels.join(", "),
                                ch.name
                            ),
                            why_discord_does_this: "Attach Files and Embed Links only take effect when Send Messages is also active in the channel.".to_string(),
                            channel_id: Some(ch.id.clone()),
                            channel_name: Some(ch.name.clone()),
                            role_ids: vec![role.id.clone()],
                            affected_member_count: Some(role.member_count),
                            permission_names: labels,
                            fixes: vec![
                                ConflictFixDto {
                                    label: format!("Allow Send Messages for {role_display}"),
                                    detail: format!(
                                        "Enable Send Messages if {role_display} should post in #{}.",
                                        ch.name
                                    ),
                                    action_kind: "open_overwrite".to_string(),
                                    channel_id: Some(ch.id.clone()),
                                    role_id: Some(role.id.clone()),
                                    suggested_allow: Some(fix_allow.bits().to_string()),
                                    suggested_deny: Some(fix_deny.bits().to_string()),
                                },
                                ConflictFixDto {
                                    label: "Clear unused media allow".to_string(),
                                    detail: "If read-only is intended, set Attach Files / Embed Links back to Inherit.".to_string(),
                                    action_kind: "open_overwrite".to_string(),
                                    channel_id: Some(ch.id.clone()),
                                    role_id: Some(role.id.clone()),
                                    suggested_allow: Some((allow - send_dep).bits().to_string()),
                                    suggested_deny: Some(deny.bits().to_string()),
                                },
                            ],
                        });
                    }
                }
            }

            // 2f. Redundant Explicit Allows on non-@everyone roles (ticking time-bomb for deny roles!)
            if !is_category
                && !role.is_everyone
                && cell.level != "admin"
                && cell.has_explicit_overwrite
            {
                let mut inherited = everyone_base | role_base;
                inherited.remove(everyone_ow.1);
                inherited.insert(everyone_ow.0);

                // Specifically flag redundant explicit ALLOWS on core permissions (View/Send/Connect/Speak)
                // when inherited ALREADY grants them AND nobody denied them on @everyone.
                let core_mask = if is_voice_like {
                    Permissions::VIEW_CHANNEL | Permissions::CONNECT | Permissions::SPEAK
                } else {
                    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES
                };
                let redundant_allows = (allow & core_mask) & inherited & !everyone_ow.1;
                if !redundant_allows.is_empty() && deny.is_empty() {
                    let labels = permission_labels(redundant_allows);
                    let cleaned_allow = allow - redundant_allows;
                    conflicts.push(PermissionConflictDto {
                        id: format!("redundant:allow:{}:{}", ch.id, role.id),
                        severity: "info".to_string(),
                        category: "redundant_overwrite".to_string(),
                        title: format!(
                            "Redundant Allow ({}) on @{} in #{}",
                            labels.join(", "),
                            role.name,
                            ch.name
                        ),
                        summary: format!(
                            "@{} already inherits {} in #{} from server base permissions. Keeping an explicit Allow here can accidentally override Deny roles (like Waiting Room or Muted) on members who hold both roles.",
                            role.name,
                            labels.join(", "),
                            ch.name
                        ),
                        why_discord_does_this: "Any explicit role Allow overrides explicit Denies from other roles on the same member, whereas Inherit (/) lets Deny roles work cleanly.".to_string(),
                        channel_id: Some(ch.id.clone()),
                        channel_name: Some(ch.name.clone()),
                        role_ids: vec![role.id.clone()],
                        affected_member_count: Some(role.member_count),
                        permission_names: labels,
                        fixes: vec![ConflictFixDto {
                            label: "Switch redundant Allow back to Inherit".to_string(),
                            detail: format!(
                                "Set {} back to Inherit (/) on @{} in #{} — effective access stays identical, and Deny roles will work reliably.",
                                permission_labels(redundant_allows).join(", "),
                                role.name,
                                ch.name
                            ),
                            action_kind: "open_overwrite".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(role.id.clone()),
                            suggested_allow: Some(cleaned_allow.bits().to_string()),
                            suggested_deny: Some(deny.bits().to_string()),
                        }],
                    });
                }
            }
        }

        // 2g. Multi-Role Allow-Beats-Deny Clashes on the same channel!
        for &(deny_role, _deny_role_allow, deny_role_deny) in &explicit_denies {
            for &(allow_role, allow_role_allow, allow_role_deny) in &explicit_allows {
                if deny_role.id == allow_role.id {
                    continue;
                }
                let clashed = (deny_role_deny & allow_role_allow) & audit_mask;
                if clashed.is_empty() {
                    continue;
                }
                let shared_members = ctx
                    .role_pair_counts
                    .get(&canonical_pair(&deny_role.id, &allow_role.id))
                    .copied()
                    .unwrap_or(0);

                // Suppress low-signal latent noise when a staff/bot role intentionally allows access
                // over a restriction role AND zero members hold both roles simultaneously.
                let allow_is_privileged =
                    allow_role.role_kind == "staff" || allow_role.role_kind == "bot";
                if shared_members == 0 && allow_is_privileged {
                    continue;
                }

                let perm_names = permission_labels(clashed);
                let severity = if shared_members > 0
                    || deny_role.role_kind == "onboarding"
                    || allow_role.role_kind == "onboarding"
                {
                    "error"
                } else {
                    "warning"
                };

                let fixed_allow_role_allow = allow_role_allow - clashed;
                let member_clause = if shared_members > 0 {
                    format!(
                        "Currently affects {} {} holding both roles.",
                        shared_members,
                        if shared_members == 1 {
                            "member"
                        } else {
                            "members"
                        }
                    )
                } else {
                    "0 members currently hold both roles, but anyone who receives both will bypass the deny."
                        .to_string()
                };

                let pos_note = if deny_role.position > allow_role.position {
                    format!(
                        " Even though @{} (pos #{}) is ranked HIGHER than @{} (pos #{}), @{}'s Allow still wins!",
                        deny_role.name,
                        deny_role.position,
                        allow_role.name,
                        allow_role.position,
                        allow_role.name
                    )
                } else {
                    String::new()
                };

                conflicts.push(PermissionConflictDto {
                    id: format!(
                        "clash:{}:{}:{}",
                        ch.id, deny_role.id, allow_role.id
                    ),
                    severity: severity.to_string(),
                    category: "overwrite_clash".to_string(),
                    title: format!(
                        "@{} Allow overrides @{} Deny for {} in #{}",
                        allow_role.name,
                        deny_role.name,
                        perm_names.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                        ch.name
                    ),
                    summary: format!(
                        "In #{}, @{} explicitly DENIES {}, while @{} explicitly ALLOWS it.{pos_note} {member_clause}",
                        ch.name,
                        deny_role.name,
                        perm_names.join(", "),
                        allow_role.name
                    ),
                    why_discord_does_this: "Discord evaluates ALL role channel Denies first, then ALL role channel Allows second. An explicit Allow on any role always overrides an explicit Deny on another role — role hierarchy order does not matter.".to_string(),
                    channel_id: Some(ch.id.clone()),
                    channel_name: Some(ch.name.clone()),
                    role_ids: vec![deny_role.id.clone(), allow_role.id.clone()],
                    affected_member_count: Some(shared_members),
                    permission_names: perm_names,
                    fixes: vec![
                        ConflictFixDto {
                            label: "Inspect mix in Cascade Visualizer".to_string(),
                            detail: format!(
                                "Step through how @{} + @{} combine in #{} at Stage 3 vs Stage 4.",
                                deny_role.name, allow_role.name, ch.name
                            ),
                            action_kind: "open_cascade".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: None,
                            suggested_allow: None,
                            suggested_deny: None,
                        },
                        ConflictFixDto {
                            label: format!("Set @{} Allow back to Inherit", allow_role.name),
                            detail: format!(
                                "Change {} on @{} in #{} from Allow (✓) to Inherit (/) so @{}'s Deny can actually block members who hold both roles.",
                                permission_labels(clashed).join(", "),
                                allow_role.name,
                                ch.name,
                                deny_role.name
                            ),
                            action_kind: "open_overwrite".to_string(),
                            channel_id: Some(ch.id.clone()),
                            role_id: Some(allow_role.id.clone()),
                            suggested_allow: Some(fixed_allow_role_allow.bits().to_string()),
                            suggested_deny: Some(allow_role_deny.bits().to_string()),
                        },
                    ],
                });
            }
        }
    }

    // Sort highest severity first, then by affected member count desc, then deterministic id
    conflicts.sort_by(|a, b| {
        severity_rank(&a.severity)
            .cmp(&severity_rank(&b.severity))
            .then_with(|| {
                Reverse(a.affected_member_count.unwrap_or(0))
                    .cmp(&Reverse(b.affected_member_count.unwrap_or(0)))
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    conflicts
}

/// Extract anonymized multi-role stack presets from cached guild members, sorted by frequency.
/// Each entry represents a unique set of 2+ non-`@everyone` roles held together by real members.
pub fn summarize_member_role_combos(
    member_role_sets: &[Vec<String>],
    max_combos: usize,
) -> Vec<RoleComboDto> {
    let mut counts: HashMap<Vec<String>, usize> = HashMap::new();
    for roles in member_role_sets {
        let mut unique: Vec<String> = roles
            .iter()
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if unique.len() < 2 {
            continue;
        }
        unique.sort();
        *counts.entry(unique).or_insert(0) += 1;
    }

    let mut combos: Vec<RoleComboDto> = counts
        .into_iter()
        .map(|(role_ids, member_count)| RoleComboDto {
            role_ids,
            member_count,
        })
        .collect();
    combos.sort_by(|a, b| {
        b.member_count
            .cmp(&a.member_count)
            .then_with(|| a.role_ids.cmp(&b.role_ids))
    });
    combos.truncate(max_combos);
    combos
}
