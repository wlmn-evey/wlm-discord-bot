use std::cmp::Reverse;

use poise::serenity_prelude::{Cache, GuildId, Permissions, RoleId};

use crate::bot::moderation::role_guard::{RoleRank, top_role_rank};
use crate::db::guilds::ResolvedGuildConfig;

pub(crate) fn validate_onboarding_role_attrs(
    guild_id: u64,
    role_id: u64,
    managed: bool,
    permissions: Permissions,
    position: i16,
    bot_top: Option<RoleRank>,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    if role_id == guild_id || managed {
        return Err("Onboarding requires a regular Discord role.");
    }
    if permissions.intersects(super::dangerous_self_role_permissions())
        || gcfg.flag_moderator_role_ids.contains(&role_id)
        || gcfg.welcome_wagon_role_id == Some(role_id)
    {
        return Err(
            "Staff roles and roles with elevated Discord permissions cannot be granted by onboarding.",
        );
    }
    if bot_top.is_none_or(|top| top <= (position, Reverse(role_id))) {
        return Err("The bot's highest role must be above the onboarding role.");
    }
    Ok(())
}

/// Discord role changes can make a previously safe onboarding configuration unsafe.
pub(crate) fn check_onboarding_grant(
    cache: &Cache,
    guild_id: GuildId,
    role_id: RoleId,
    gcfg: &ResolvedGuildConfig,
) -> Result<(), &'static str> {
    let guild = cache
        .guild(guild_id)
        .ok_or("Server role information is unavailable.")?;
    let role = guild
        .roles
        .get(&role_id)
        .ok_or("The configured onboarding role is unavailable.")?;
    let bot = guild
        .members
        .get(&cache.current_user().id)
        .ok_or("The bot's role information is unavailable.")?;
    #[allow(deprecated)]
    let bot_permissions = guild.member_permissions(bot);
    if !bot_permissions.intersects(Permissions::ADMINISTRATOR | Permissions::MANAGE_ROLES) {
        return Err("The bot needs Manage Roles to assign onboarding roles.");
    }
    validate_onboarding_role_attrs(
        guild_id.get(),
        role.id.get(),
        role.managed(),
        role.permissions,
        role.position,
        top_role_rank(&guild, &bot.roles),
        gcfg,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_roles_reject_staff_roles_elevated_bits_and_hierarchy_changes() {
        let mut config = ResolvedGuildConfig::default();
        config.flag_moderator_role_ids.insert(90);
        config.welcome_wagon_role_id = Some(91);
        let validate = |id, permissions, position, managed| {
            validate_onboarding_role_attrs(
                100,
                id,
                managed,
                permissions,
                position,
                Some((7, Reverse(70))),
                &config,
            )
        };
        assert!(validate(80, Permissions::VIEW_CHANNEL, 2, false).is_ok());
        for permissions in [
            Permissions::ADMINISTRATOR,
            Permissions::MANAGE_MESSAGES,
            Permissions::MANAGE_ROLES,
        ] {
            assert!(validate(80, permissions, 2, false).is_err());
        }
        for id in [90, 91, 100] {
            assert!(validate(id, Permissions::empty(), 2, false).is_err());
        }
        assert!(validate(80, Permissions::empty(), 8, false).is_err());
        assert!(validate(80, Permissions::empty(), 2, true).is_err());
    }
}
