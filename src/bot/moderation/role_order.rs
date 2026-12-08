use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use poise::serenity_prelude as serenity;
use serenity::Permissions;

use crate::db::guilds::ResolvedGuildConfig;

pub use super::role_guard::RoleRank;

/// Compute Discord's exact role hierarchy rank key: higher `position` wins; equal `position`
/// breaks ties in favor of the smaller (older) snowflake ID.
pub fn role_rank(position: i16, role_id: u64) -> RoleRank {
    (position, Reverse(role_id))
}

/// Guild-level role classification metadata used by both the Discord `/role` hierarchy commands
/// and the Staff Dashboard Roles & Permissions API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOrderInfo {
    pub id: u64,
    pub name: String,
    pub position: i16,
    pub color: u32,
    pub permissions: Permissions,
    pub managed: bool,
    pub hoist: bool,
    pub is_everyone: bool,
    /// `"everyone" | "bot" | "staff" | "splatted" | "reward" | "booster" | "cosmetic" | "onboarding"`
    pub role_kind: String,
    /// Highest XP level reward mapped to this role (if any).
    pub max_reward_level: Option<i64>,
}

impl RoleOrderInfo {
    pub fn rank(&self) -> RoleRank {
        role_rank(self.position, self.id)
    }
}

/// Placement target for `/role move`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleMovePlacement {
    Top,
    Bottom,
    Above(u64),
    Below(u64),
}

/// Summary of a guild's role-ordering capacity below the bot & actor ceilings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleOrderCapacity {
    /// Position of the limiting ceiling role (`min(bot_top, actor_top)` when actor is restricted).
    pub ceiling_pos: Option<i16>,
    /// Number of distinct integer Discord positions strictly in `1 .. ceiling_pos`.
    pub available_slot_count: usize,
    /// Non-`@everyone` role IDs strictly below both bot & actor ceilings, ordered highest -> lowest.
    pub manageable_role_ids: Vec<u64>,
    /// True when manageable roles exist but `available_slot_count < manageable_role_ids.len()`
    /// (for example, when the bot's top role is stuck at `position = 1`).
    pub bot_ceiling_compressed: bool,
    /// True when at least one valid target position (`1 .. ceiling_pos`) exists below the ceiling.
    pub can_reorder_any: bool,
    /// True when every manageable role can be assigned its own distinct integer position.
    pub can_normalize_uniquely: bool,
    /// Non-`@everyone` Discord positions currently shared by 2+ roles: `(position, role_ids_desc)`.
    pub tied_position_groups: Vec<(i16, Vec<u64>)>,
    /// Set of all non-`@everyone` role IDs sharing a position integer with at least one other role.
    pub tied_role_ids: HashSet<u64>,
    /// True if any manageable role currently shares its Discord position integer with another role.
    pub manageable_has_ties: bool,
}

/// Target positions computed for a desired top-to-bottom manageable role order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllocatedPositions {
    /// Complete `(role_id, target_position)` assignments for every manageable role (highest -> lowest).
    pub all: Vec<(u64, i16)>,
    /// Subset of `all` whose target position differs from the role's current Discord position.
    pub changes: Vec<(u64, i16)>,
    /// True when tied or out-of-range positions were normalized into clean sequential slots.
    pub normalized_ties: bool,
}

/// Find every non-`@everyone` Discord `position` integer shared by 2 or more roles.
/// Returns `(position, role_ids_in_discord_rank_order)` sorted from highest position to lowest.
pub fn detect_tied_positions(roles: &[RoleOrderInfo]) -> Vec<(i16, Vec<u64>)> {
    let mut by_pos: HashMap<i16, Vec<&RoleOrderInfo>> = HashMap::new();
    for role in roles {
        if role.is_everyone {
            continue;
        }
        by_pos.entry(role.position).or_default().push(role);
    }

    let mut groups: Vec<(i16, Vec<u64>)> = by_pos
        .into_iter()
        .filter(|(_, list)| list.len() >= 2)
        .map(|(pos, mut list)| {
            list.sort_by_key(|r| Reverse(r.rank()));
            (pos, list.into_iter().map(|r| r.id).collect())
        })
        .collect();
    groups.sort_by_key(|(pos, _)| Reverse(*pos));
    groups
}

/// Explicit actor hierarchy ceiling for role-order capacity analysis, avoiding ambiguity
/// between an unrestricted owner and a non-owner actor with no roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorCeiling {
    /// Guild owner or bot owner — bounded only by the bot's top role.
    Owner,
    /// Non-owner actor bounded by their highest role rank.
    Rank(RoleRank),
    /// Non-owner actor with no roles (fails closed: cannot reorder any roles).
    NoRoles,
    /// Explicit alias for a roleless non-owner actor (fails closed: cannot reorder any roles).
    None,
}

/// Analyze how many manageable roles sit strictly below the bot & explicit actor ceilings.
pub fn analyze_role_order_capacity_with_ceiling(
    guild_id: u64,
    roles: &[RoleOrderInfo],
    bot_top_rank: Option<RoleRank>,
    actor_ceiling: ActorCeiling,
) -> RoleOrderCapacity {
    let tied_position_groups = detect_tied_positions(roles);
    let tied_role_ids: HashSet<u64> = tied_position_groups
        .iter()
        .flat_map(|(_, ids)| ids.iter().copied())
        .collect();

    let effective_ceiling_rank = match (bot_top_rank, actor_ceiling) {
        (Some(b), ActorCeiling::Owner) => Some(b),
        (Some(b), ActorCeiling::Rank(a)) => Some(b.min(a)),
        (_, ActorCeiling::NoRoles | ActorCeiling::None) | (None, _) => None,
    };
    let ceiling_pos = effective_ceiling_rank.map(|(pos, _)| pos);
    let available_slot_count = ceiling_pos
        .map(|pos| pos.saturating_sub(1).max(0) as usize)
        .unwrap_or(0);

    let mut manageable: Vec<&RoleOrderInfo> = roles
        .iter()
        .filter(|r| {
            !r.is_everyone
                && r.id != guild_id
                && effective_ceiling_rank.is_some_and(|ceil| r.rank() < ceil)
        })
        .collect();
    manageable.sort_by_key(|r| Reverse(r.rank()));
    let manageable_role_ids: Vec<u64> = manageable.iter().map(|r| r.id).collect();
    let manageable_has_ties = manageable_role_ids
        .iter()
        .any(|id| tied_role_ids.contains(id));

    let bot_ceiling_compressed =
        !manageable_role_ids.is_empty() && available_slot_count < manageable_role_ids.len();
    let can_reorder_any = !manageable_role_ids.is_empty() && available_slot_count >= 1;
    let can_normalize_uniquely =
        !manageable_role_ids.is_empty() && available_slot_count >= manageable_role_ids.len();

    RoleOrderCapacity {
        ceiling_pos,
        available_slot_count,
        manageable_role_ids,
        bot_ceiling_compressed,
        can_reorder_any,
        can_normalize_uniquely,
        tied_position_groups,
        tied_role_ids,
        manageable_has_ties,
    }
}

/// Analyze how many manageable roles sit strictly below the bot & actor ceilings, whether any
/// roles share tied Discord positions, and whether unique integer slots exist to reorder them.
pub fn analyze_role_order_capacity(
    guild_id: u64,
    roles: &[RoleOrderInfo],
    bot_top_rank: Option<RoleRank>,
    actor_top_rank: Option<RoleRank>,
) -> RoleOrderCapacity {
    let ceiling = match actor_top_rank {
        Some(rank) => ActorCeiling::Rank(rank),
        None => ActorCeiling::Owner,
    };
    analyze_role_order_capacity_with_ceiling(guild_id, roles, bot_top_rank, ceiling)
}

/// Assign a canonical tier priority `(tier, sub_rank)` for recommended server hierarchy ordering
/// (smaller values sit higher in Discord).
fn recommended_tier_key(
    role: &RoleOrderInfo,
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
    supporter_role_id: Option<u64>,
) -> (u8, Reverse<i64>, Reverse<RoleRank>) {
    let rid = role.id;
    let mod_perms = Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::BAN_MEMBERS
        | Permissions::KICK_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_CHANNELS
        | Permissions::MANAGE_NICKNAMES;

    let (tier, sub) = if role.permissions.administrator() {
        (0u8, 0i64)
    } else if gcfg.flag_moderator_role_ids.contains(&rid) || role.permissions.intersects(mod_perms)
    {
        (1u8, i64::from(gcfg.flag_moderator_role_ids.contains(&rid)))
    } else if gcfg.welcome_wagon_role_id == Some(rid) {
        (2u8, 0i64)
    } else if role.role_kind == "staff" {
        (2u8, -1i64)
    } else if role.role_kind == "bot" {
        (3u8, 0i64)
    } else if splatted_role_id == Some(rid) || role.role_kind == "splatted" {
        // Sits strictly below staff/bots and above all rewards/boosters/cosmetics/onboarding so
        // the temporary red splat color always shows on regular members without overriding staff.
        (4u8, 0i64)
    } else if let Some(lvl) = role.max_reward_level {
        (5u8, lvl)
    } else if role.role_kind == "reward" {
        (5u8, 0i64)
    } else if supporter_role_id == Some(rid) || role.role_kind == "booster" {
        (6u8, i64::from(supporter_role_id == Some(rid)))
    } else if gcfg.approval_member_role_id == Some(rid) {
        (8u8, 3i64)
    } else if gcfg.welcome_new_in_town_role_id == Some(rid) {
        (8u8, 2i64)
    } else if gcfg.approval_unapproved_role_id == Some(rid) {
        (8u8, 1i64)
    } else if role.role_kind == "onboarding" {
        (8u8, 0i64)
    } else {
        // Regular cosmetic / custom roles preserve their existing relative Discord order.
        (7u8, 0i64)
    };

    (tier, Reverse(sub), Reverse(role.rank()))
}

/// Compute the recommended top-to-bottom order of manageable roles:
/// 1. Staff (Admins -> Moderators -> Welcome Wagon)
/// 2. Other Bot roles below ceiling
/// 3. 🍅 Splatted (below staff, above all member/cosmetic/reward roles)
/// 4. Level Reward roles (highest level -> lowest)
/// 5. Supporter / Booster roles
/// 6. Cosmetic / custom roles (preserving existing relative order)
/// 7. Onboarding roles (`@Member` -> `@New In Town` -> `@Unapproved`)
pub fn compute_recommended_manageable_order(
    manageable_roles: &[RoleOrderInfo],
    gcfg: &ResolvedGuildConfig,
    splatted_role_id: Option<u64>,
    supporter_role_id: Option<u64>,
) -> Vec<u64> {
    let mut sorted: Vec<&RoleOrderInfo> =
        manageable_roles.iter().filter(|r| !r.is_everyone).collect();
    sorted.sort_by_key(|r| recommended_tier_key(r, gcfg, splatted_role_id, supporter_role_id));
    sorted.into_iter().map(|r| r.id).collect()
}

/// Move a single manageable role to `Top`, `Bottom`, `Above(anchor)`, or `Below(anchor)` within
/// the current top-to-bottom manageable role list.
pub fn compute_role_move_order(
    manageable_ids_desc: &[u64],
    target_role_id: u64,
    placement: RoleMovePlacement,
) -> Result<Vec<u64>, &'static str> {
    let Some(current_idx) = manageable_ids_desc
        .iter()
        .position(|&id| id == target_role_id)
    else {
        return Err(
            "That role cannot be reordered (it is @everyone or sits at/above the bot or your highest role).",
        );
    };

    let mut remaining: Vec<u64> = manageable_ids_desc
        .iter()
        .copied()
        .filter(|&id| id != target_role_id)
        .collect();

    let insert_idx = match placement {
        RoleMovePlacement::Top => 0,
        RoleMovePlacement::Bottom => remaining.len(),
        RoleMovePlacement::Above(anchor_id) => {
            if anchor_id == target_role_id {
                return Err("Pick a different role to position relative to.");
            }
            let Some(pos) = remaining.iter().position(|&id| id == anchor_id) else {
                return Err(
                    "The target anchor role must also be strictly below both the bot's and your highest role.",
                );
            };
            pos
        }
        RoleMovePlacement::Below(anchor_id) => {
            if anchor_id == target_role_id {
                return Err("Pick a different role to position relative to.");
            }
            let Some(pos) = remaining.iter().position(|&id| id == anchor_id) else {
                return Err(
                    "The target anchor role must also be strictly below both the bot's and your highest role.",
                );
            };
            pos + 1
        }
    };

    let _ = current_idx;
    remaining.insert(insert_idx, target_role_id);
    Ok(remaining)
}

/// Allocate valid Discord integer positions strictly within `1 .. ceiling_pos` for a desired
/// top-to-bottom list of manageable roles.
///
/// - When existing slots are already strictly distinct and in-bounds (and `force_normalize` is
///   false), reuses those slots to minimize Discord API churn.
/// - When any roles share tied positions (e.g. multiple roles at `pos = 1`) or `force_normalize`
///   is requested, assigns clean contiguous descending integers `[k, k-1, ..., 1]` as long as
///   `ceiling_pos - 1 >= k`.
/// - Returns an actionable error if `ceiling_pos <= 1` or there are fewer available integer slots
///   below the ceiling than manageable roles.
pub fn allocate_positions_for_order(
    desired_manageable_ids_desc: &[u64],
    current_positions: &HashMap<u64, i16>,
    ceiling_pos: i16,
    force_normalize: bool,
) -> Result<AllocatedPositions, &'static str> {
    if desired_manageable_ids_desc.is_empty() {
        return Err("There are no manageable roles below the hierarchy ceiling to reorder.");
    }
    if ceiling_pos <= 1 {
        return Err(
            "The ceiling role is currently at position #1, leaving no position slots below it. Drag the bot's role above your managed roles once in Discord Server Settings → Roles and save — Discord will assign distinct positions and unlock full reordering.",
        );
    }

    let max_target = ceiling_pos.saturating_sub(1);
    let available_slots = max_target.max(0) as usize;
    let count = desired_manageable_ids_desc.len();

    let mut seen = HashSet::with_capacity(count);
    let mut existing_slots: Vec<i16> = Vec::with_capacity(count);
    for &rid in desired_manageable_ids_desc {
        if !seen.insert(rid) {
            return Err("Duplicate role ID in desired role order.");
        }
        let Some(&pos) = current_positions.get(&rid) else {
            return Err("One or more roles were not found in the current server role list.");
        };
        existing_slots.push(pos);
    }
    existing_slots.sort_by_key(|&p| Reverse(p));

    let slots_distinct_and_in_bounds = existing_slots.iter().all(|&p| p >= 1 && p <= max_target)
        && existing_slots.windows(2).all(|w| w[0] > w[1]);

    let (target_slots, normalized_ties) = if !force_normalize && slots_distinct_and_in_bounds {
        (existing_slots, false)
    } else if available_slots >= count {
        let normalized: Vec<i16> = (1..=count).rev().map(|n| n as i16).collect();
        (normalized, true)
    } else {
        return Err(
            "Not enough unique Discord position slots exist below the bot's highest role for every managed role. Drag the bot's role higher in Discord Server Settings → Roles once so Discord spreads out role positions.",
        );
    };

    let mut all = Vec::with_capacity(count);
    let mut changes = Vec::new();
    for (&rid, &target_pos) in desired_manageable_ids_desc.iter().zip(target_slots.iter()) {
        all.push((rid, target_pos));
        if current_positions.get(&rid).copied() != Some(target_pos) {
            changes.push((rid, target_pos));
        }
    }

    Ok(AllocatedPositions {
        all,
        changes,
        normalized_ties,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_guild_config() -> ResolvedGuildConfig {
        ResolvedGuildConfig {
            guild_id: 100,
            guild_name: None,
            icon_hash: None,
            is_active: true,
            is_primary: true,
            setup_completed_at: None,
            network_id: None,
            network_slug: None,
            network_name: None,
            tomato_scope_key: "guild:100".to_string(),
            privacy_scope_key: "guild:100".to_string(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: true,
            bot_nickname: None,
            approval_enabled: true,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: Some(200),
            approval_member_role_id: Some(300),
            pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: true,
            welcome_wagon_role_id: Some(450),
            welcome_new_in_town_role_id: Some(250),
            welcome_wagon_report_channel_id: None,
            welcome_celebration_channel_id: None,
            welcome_graduation_threshold: 50,
            flag_moderator_role_ids: HashSet::from([500]),
            flag_notify_user_ids: Vec::new(),
            mod_log_channel_id: None,
            flag_alert_channel_id: None,
            level_up_channel_id: None,
            level_up_announcements: true,
            level_up_overflow_only: false,
            sam_excluded_channel_ids: HashSet::new(),
            sam_excluded_category_ids: HashSet::new(),
            sam_report_channel_id: None,
            sam_digest_cadence: "off".to_string(),
            xp_excluded_channel_ids: HashSet::new(),
            xp_excluded_category_ids: HashSet::new(),
            tomato_splatted_role_id: None,
            tomato_splatted_role_disabled: false,
            tomato_splatted_role_enabled: true,
            tomato_chat_drops_enabled: true,
            busy_mode: "balanced".to_string(),
            busy_exempt_channel_ids: HashSet::new(),
            busy_exempt_category_ids: HashSet::new(),
            ..Default::default()
        }
    }

    fn mk_role(
        id: u64,
        name: &str,
        position: i16,
        color: u32,
        perms: Permissions,
        kind: &str,
        max_reward_level: Option<i64>,
    ) -> RoleOrderInfo {
        RoleOrderInfo {
            id,
            name: name.to_string(),
            position,
            color,
            permissions: perms,
            managed: kind == "bot" || kind == "booster",
            hoist: false,
            is_everyone: kind == "everyone",
            role_kind: kind.to_string(),
            max_reward_level,
        }
    }

    #[test]
    fn detects_tied_positions_and_compressed_pos1_bot_ceiling() {
        // Exact reproduction of a newly-configured server where all roles start at position = 1.
        let roles = vec![
            mk_role(
                100,
                "@everyone",
                0,
                0,
                Permissions::VIEW_CHANNEL,
                "everyone",
                None,
            ),
            mk_role(150, "WLMNOP", 1, 0, Permissions::ADMINISTRATOR, "bot", None),
            mk_role(
                200,
                "Unapproved",
                1,
                0x95a5a6,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                300,
                "Member",
                1,
                0x2ecc71,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                450,
                "Welcome Wagon",
                1,
                0xf1c40f,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                500,
                "Moderator",
                1,
                0xe74c3c,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                600,
                "🍅 Splatted",
                1,
                0xef4444,
                Permissions::empty(),
                "splatted",
                None,
            ),
        ];

        let cap = analyze_role_order_capacity(100, &roles, Some(role_rank(1, 150)), None);
        assert_eq!(cap.ceiling_pos, Some(1));
        assert_eq!(cap.available_slot_count, 0);
        assert_eq!(cap.manageable_role_ids, vec![200, 300, 450, 500, 600]);
        assert!(cap.bot_ceiling_compressed);
        assert!(!cap.can_reorder_any);
        assert!(!cap.can_normalize_uniquely);
        assert!(cap.manageable_has_ties);
        assert_eq!(cap.tied_position_groups.len(), 1);
        assert_eq!(cap.tied_position_groups[0].0, 1);
        assert_eq!(
            cap.tied_position_groups[0].1,
            vec![150, 200, 300, 450, 500, 600]
        );

        let pos_map: HashMap<u64, i16> = roles.iter().map(|r| (r.id, r.position)).collect();
        let err = allocate_positions_for_order(&cap.manageable_role_ids, &pos_map, 1, false);
        assert!(err.is_err());
    }

    #[test]
    fn normalizes_tied_roles_when_bot_ceiling_has_room() {
        // Bot dragged up to position 8 while 5 roles below it still share tied position 1.
        let roles = vec![
            mk_role(
                100,
                "@everyone",
                0,
                0,
                Permissions::empty(),
                "everyone",
                None,
            ),
            mk_role(150, "WLMNOP", 8, 0, Permissions::ADMINISTRATOR, "bot", None),
            mk_role(
                200,
                "Unapproved",
                1,
                0x95a5a6,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                300,
                "Member",
                1,
                0x2ecc71,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                450,
                "Welcome Wagon",
                1,
                0xf1c40f,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                500,
                "Moderator",
                1,
                0xe74c3c,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                600,
                "🍅 Splatted",
                1,
                0xef4444,
                Permissions::empty(),
                "splatted",
                None,
            ),
        ];

        let cap = analyze_role_order_capacity(100, &roles, Some(role_rank(8, 150)), None);
        assert_eq!(cap.available_slot_count, 7);
        assert!(!cap.bot_ceiling_compressed);
        assert!(cap.can_reorder_any);
        assert!(cap.can_normalize_uniquely);
        assert!(cap.manageable_has_ties);

        let gcfg = test_guild_config();
        let manageable_infos: Vec<RoleOrderInfo> = roles
            .iter()
            .filter(|r| cap.manageable_role_ids.contains(&r.id))
            .cloned()
            .collect();
        let rec = compute_recommended_manageable_order(&manageable_infos, &gcfg, Some(600), None);
        assert_eq!(rec, vec![500, 450, 600, 300, 200]);

        let pos_map: HashMap<u64, i16> = roles.iter().map(|r| (r.id, r.position)).collect();
        let alloc = allocate_positions_for_order(&rec, &pos_map, 8, false).unwrap();
        assert!(alloc.normalized_ties);
        assert_eq!(
            alloc.all,
            vec![(500, 5), (450, 4), (600, 3), (300, 2), (200, 1)]
        );
        // Role 200 stays at 1, the other 4 move up into distinct positions 5..2.
        assert_eq!(alloc.changes, vec![(500, 5), (450, 4), (600, 3), (300, 2)]);
    }

    #[test]
    fn recommended_order_places_staff_splatted_rewards_supporter_cosmetics_onboarding() {
        let gcfg = test_guild_config();
        let roles = vec![
            mk_role(
                200,
                "Unapproved",
                10,
                0,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                250,
                "New In Town",
                9,
                0,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                300,
                "Member",
                8,
                0x2ecc71,
                Permissions::empty(),
                "onboarding",
                None,
            ),
            mk_role(
                310,
                "Pink Color",
                7,
                0xff88cc,
                Permissions::empty(),
                "cosmetic",
                None,
            ),
            mk_role(
                320,
                "Blue Color",
                6,
                0x3388ff,
                Permissions::empty(),
                "cosmetic",
                None,
            ),
            mk_role(
                330,
                "Supporter",
                5,
                0xf59e0b,
                Permissions::empty(),
                "cosmetic",
                None,
            ),
            mk_role(
                340,
                "Level 5",
                4,
                0x111111,
                Permissions::empty(),
                "reward",
                Some(5),
            ),
            mk_role(
                350,
                "Level 20",
                3,
                0x222222,
                Permissions::empty(),
                "reward",
                Some(20),
            ),
            mk_role(
                600,
                "🍅 Splatted",
                2,
                0xef4444,
                Permissions::empty(),
                "splatted",
                None,
            ),
            mk_role(
                450,
                "Welcome Wagon",
                1,
                0xf1c40f,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                500,
                "Moderator",
                1,
                0xe74c3c,
                Permissions::empty(),
                "staff",
                None,
            ),
            mk_role(
                700,
                "Admin",
                1,
                0x9b59b6,
                Permissions::ADMINISTRATOR,
                "staff",
                None,
            ),
        ];

        let rec = compute_recommended_manageable_order(&roles, &gcfg, Some(600), Some(330));
        assert_eq!(
            rec,
            vec![
                700, // Admin
                500, // Moderator
                450, // Welcome Wagon
                600, // 🍅 Splatted
                350, // Level 20 reward
                340, // Level 5 reward
                330, // Supporter
                310, // Pink Color (preserved above Blue Color)
                320, // Blue Color
                300, // Member
                250, // New In Town
                200, // Unapproved
            ]
        );
    }

    #[test]
    fn move_order_handles_top_bottom_above_below_and_rejects_invalid() {
        let base = vec![500, 450, 600, 300, 200];
        assert_eq!(
            compute_role_move_order(&base, 300, RoleMovePlacement::Top).unwrap(),
            vec![300, 500, 450, 600, 200]
        );
        assert_eq!(
            compute_role_move_order(&base, 500, RoleMovePlacement::Bottom).unwrap(),
            vec![450, 600, 300, 200, 500]
        );
        assert_eq!(
            compute_role_move_order(&base, 200, RoleMovePlacement::Above(450)).unwrap(),
            vec![500, 200, 450, 600, 300]
        );
        assert_eq!(
            compute_role_move_order(&base, 500, RoleMovePlacement::Below(600)).unwrap(),
            vec![450, 600, 500, 300, 200]
        );
        // Self-relative and unmanageable target/anchor are rejected.
        assert!(compute_role_move_order(&base, 300, RoleMovePlacement::Above(300)).is_err());
        assert!(compute_role_move_order(&base, 999, RoleMovePlacement::Top).is_err());
        assert!(compute_role_move_order(&base, 300, RoleMovePlacement::Below(999)).is_err());
    }

    #[test]
    fn allocate_reuses_distinct_slots_to_minimize_churn() {
        let current = HashMap::from([(500, 10i16), (450, 7i16), (300, 4i16), (200, 2i16)]);
        // Swap only 450 and 300.
        let desired = vec![500, 300, 450, 200];
        let alloc = allocate_positions_for_order(&desired, &current, 12, false).unwrap();
        assert!(!alloc.normalized_ties);
        assert_eq!(alloc.all, vec![(500, 10), (300, 7), (450, 4), (200, 2)]);
        assert_eq!(alloc.changes, vec![(300, 7), (450, 4)]);
    }

    #[test]
    fn allocate_rejects_partially_compressed_ceiling_with_clear_error() {
        // Ceiling is 4 (only slots 1, 2, 3 available) but 5 roles sit below it.
        let current = HashMap::from([
            (500, 3i16),
            (450, 2i16),
            (600, 1i16),
            (300, 1i16),
            (200, 1i16),
        ]);
        let desired = vec![500, 450, 600, 300, 200];
        assert!(allocate_positions_for_order(&desired, &current, 4, false).is_err());
    }

    #[test]
    fn actor_ceiling_no_roles_fails_closed() {
        let roles = vec![
            mk_role(
                100,
                "@everyone",
                0,
                0,
                Permissions::empty(),
                "everyone",
                None,
            ),
            mk_role(150, "WLMNOP", 8, 0, Permissions::ADMINISTRATOR, "bot", None),
            mk_role(
                300,
                "Member",
                2,
                0x2ecc71,
                Permissions::empty(),
                "onboarding",
                None,
            ),
        ];
        let cap = analyze_role_order_capacity_with_ceiling(
            100,
            &roles,
            Some(role_rank(8, 150)),
            ActorCeiling::NoRoles,
        );
        assert!(cap.manageable_role_ids.is_empty());
        assert!(!cap.can_reorder_any);
        assert_eq!(cap.ceiling_pos, None);

        let cap_none = analyze_role_order_capacity_with_ceiling(
            100,
            &roles,
            Some(role_rank(8, 150)),
            ActorCeiling::None,
        );
        assert!(cap_none.manageable_role_ids.is_empty());
        assert!(!cap_none.can_reorder_any);
        assert_eq!(cap_none.ceiling_pos, None);
    }
}
