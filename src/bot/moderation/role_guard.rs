use std::cmp::Reverse;

use poise::serenity_prelude as serenity;
use serenity::{Guild, Permissions, Role, RoleId, UserId};

use crate::config::AppConfig;
use crate::db::guilds::ResolvedGuildConfig;

pub type RoleRank = (i16, Reverse<u64>);

/// Discord permissions considered privileged enough to restrict role assignment to Admins/Owners.
pub fn privileged_role_permissions() -> Permissions {
    Permissions::ADMINISTRATOR
        | Permissions::MANAGE_GUILD
        | Permissions::MANAGE_ROLES
        | Permissions::KICK_MEMBERS
        | Permissions::BAN_MEMBERS
        | Permissions::MODERATE_MEMBERS
        | Permissions::MANAGE_CHANNELS
        | Permissions::MANAGE_WEBHOOKS
}

/// Whether assigning or removing `role_id` grants/revokes elevated staff or moderation authority.
pub fn is_privileged_or_staff_role(
    role_id: u64,
    perms: Permissions,
    gcfg: &ResolvedGuildConfig,
) -> bool {
    perms.intersects(privileged_role_permissions())
        || gcfg.flag_moderator_role_ids.contains(&role_id)
        || gcfg.welcome_wagon_role_id == Some(role_id)
}

/// Optional semantic tag for well-known configured server roles.
pub fn role_staff_tag(
    role_id: u64,
    splatted_role_id: Option<u64>,
    gcfg: &ResolvedGuildConfig,
) -> Option<&'static str> {
    if splatted_role_id == Some(role_id) {
        Some("splatted")
    } else if gcfg.flag_moderator_role_ids.contains(&role_id) {
        Some("moderator")
    } else if gcfg.welcome_wagon_role_id == Some(role_id) {
        Some("welcome_wagon")
    } else if gcfg.approval_member_role_id == Some(role_id) {
        Some("member")
    } else if gcfg.welcome_new_in_town_role_id == Some(role_id) {
        Some("new_in_town")
    } else if gcfg.approval_unapproved_role_id == Some(role_id) {
        Some("unapproved")
    } else {
        None
    }
}

pub fn top_role_rank(guild: &Guild, roles: &[RoleId]) -> Option<RoleRank> {
    roles
        .iter()
        .filter_map(|rid| {
            guild
                .roles
                .get(rid)
                .map(|r| (r.position, Reverse(r.id.get())))
        })
        .max()
}

#[derive(Debug, Clone, Copy)]
pub struct RoleChangeCheckInput {
    pub guild_id: u64,
    pub role_id: u64,
    pub role_managed: bool,
    pub role_position: i16,
    pub role_permissions: Permissions,
    pub splatted_role_id: Option<u64>,
    pub bot_top_rank: Option<RoleRank>,
    pub actor_top_rank: Option<RoleRank>,
    pub actor_is_admin: bool,
    pub actor_is_owner_or_bot_owner: bool,
    pub actor_has_manage_roles: bool,
}

/// Pure, unit-testable safety check for adding or removing a single role on a member.
pub fn evaluate_role_change_permission(
    input: &RoleChangeCheckInput,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if input.role_id == input.guild_id {
        return Err("Cannot add or remove the @everyone role.");
    }
    if input.role_managed {
        return Err("Managed integration or booster roles cannot be manually assigned.");
    }
    if input.splatted_role_id == Some(input.role_id) {
        return Err("The cosmetic 🍅 Splatted role is managed via Tomato Game controls.");
    }

    let target_rank: RoleRank = (input.role_position, Reverse(input.role_id));
    match input.bot_top_rank {
        Some(bot_top) if bot_top > target_rank => {}
        _ => {
            return Err("The bot's highest role must sit above this role to manage it.");
        }
    }

    if !input.actor_is_owner_or_bot_owner {
        if !(input.actor_is_admin || input.actor_has_manage_roles) {
            return Err("Discord's Manage Roles or Administrator permission is required.");
        }
        match input.actor_top_rank {
            Some(actor_top) if actor_top > target_rank => {}
            _ => {
                return Err("You can only manage roles ranked below your highest role.");
            }
        }
    }

    if is_privileged_or_staff_role(input.role_id, input.role_permissions, gcfg)
        && !(input.actor_is_admin || input.actor_is_owner_or_bot_owner)
    {
        return Err("Only Server Admins can assign or remove privileged or staff roles.");
    }

    Ok(())
}

/// Evaluate whether `actor_uid` (or local unauthenticated admin when `actor_uid == 0` and
/// `actor_is_admin_session`) can add/remove `role` in `guild`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_role_in_guild(
    guild: &Guild,
    bot_id: UserId,
    actor_uid: u64,
    actor_is_admin_session: bool,
    role: &Role,
    splatted_role_id: Option<u64>,
    config: &AppConfig,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let bot_top_rank = guild
        .members
        .get(&bot_id)
        .and_then(|bm| top_role_rank(guild, &bm.roles));

    let (actor_top_rank, actor_is_admin, actor_is_owner_or_bot_owner, actor_has_manage_roles) =
        if actor_uid == 0 {
            // Local unauthenticated admin dev bypass mode
            (None, actor_is_admin_session, actor_is_admin_session, true)
        } else {
            let actor_id = UserId::new(actor_uid);
            let is_bot_owner = config.bot_owner_ids.contains(&actor_uid);
            let is_guild_owner = guild.owner_id == actor_id;
            let member = guild.members.get(&actor_id);
            let perms = member
                .map(|m| guild.member_permissions(m))
                .unwrap_or_else(Permissions::empty);
            let top = member.and_then(|m| top_role_rank(guild, &m.roles));
            (
                top,
                is_guild_owner || is_bot_owner || perms.administrator(),
                is_guild_owner || is_bot_owner,
                is_guild_owner || is_bot_owner || perms.contains(Permissions::MANAGE_ROLES),
            )
        };

    evaluate_role_change_permission(
        &RoleChangeCheckInput {
            guild_id: guild.id.get(),
            role_id: role.id.get(),
            role_managed: role.managed(),
            role_position: role.position,
            role_permissions: role.permissions,
            splatted_role_id,
            bot_top_rank,
            actor_top_rank,
            actor_is_admin,
            actor_is_owner_or_bot_owner,
            actor_has_manage_roles,
        },
        gcfg,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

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
            approval_enabled: false,
            approval_waiting_room_channel_id: None,
            approval_unapproved_role_id: None,
            approval_member_role_id: None,
            pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
            pronoun_format_hint: None,
            welcome_wagon_enabled: true,
            welcome_wagon_role_id: Some(501),
            welcome_new_in_town_role_id: None,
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

    fn base_input() -> RoleChangeCheckInput {
        RoleChangeCheckInput {
            guild_id: 100,
            role_id: 200,
            role_managed: false,
            role_position: 5,
            role_permissions: Permissions::empty(),
            splatted_role_id: Some(900),
            bot_top_rank: Some((20, Reverse(10))),
            actor_top_rank: Some((15, Reverse(20))),
            actor_is_admin: false,
            actor_is_owner_or_bot_owner: false,
            actor_has_manage_roles: true,
        }
    }

    #[test]
    fn moderator_with_manage_roles_can_toggle_regular_role_below_them() {
        let gcfg = test_guild_config();
        assert!(evaluate_role_change_permission(&base_input(), &gcfg).is_ok());
    }

    #[test]
    fn rejects_everyone_managed_and_splatted_roles() {
        let gcfg = test_guild_config();

        let mut everyone = base_input();
        everyone.role_id = 100;
        assert!(evaluate_role_change_permission(&everyone, &gcfg).is_err());

        let mut managed = base_input();
        managed.role_managed = true;
        assert!(evaluate_role_change_permission(&managed, &gcfg).is_err());

        let mut splatted = base_input();
        splatted.role_id = 900;
        assert!(evaluate_role_change_permission(&splatted, &gcfg).is_err());
    }

    #[test]
    fn enforces_bot_and_actor_role_hierarchy() {
        let gcfg = test_guild_config();

        let mut above_bot = base_input();
        above_bot.role_position = 20;
        above_bot.role_id = 5; // Lower ID wins tie in Discord
        assert!(evaluate_role_change_permission(&above_bot, &gcfg).is_err());

        let mut above_actor = base_input();
        above_actor.role_position = 15;
        above_actor.role_id = 15;
        assert!(evaluate_role_change_permission(&above_actor, &gcfg).is_err());
    }

    #[test]
    fn restricts_privileged_and_staff_roles_to_admins() {
        let gcfg = test_guild_config();

        // Configured Moderator role rejected for non-admin mod
        let mut mod_role = base_input();
        mod_role.role_id = 500;
        assert!(evaluate_role_change_permission(&mod_role, &gcfg).is_err());

        // Configured Welcome Wagon role rejected for non-admin mod
        let mut ww_role = base_input();
        ww_role.role_id = 501;
        assert!(evaluate_role_change_permission(&ww_role, &gcfg).is_err());

        // Role with BAN_MEMBERS rejected for non-admin mod
        let mut ban_role = base_input();
        ban_role.role_permissions = Permissions::BAN_MEMBERS;
        assert!(evaluate_role_change_permission(&ban_role, &gcfg).is_err());

        // Admin above the role succeeds
        ban_role.actor_is_admin = true;
        assert!(evaluate_role_change_permission(&ban_role, &gcfg).is_ok());

        mod_role.actor_is_admin = true;
        assert!(evaluate_role_change_permission(&mod_role, &gcfg).is_ok());
    }
}
