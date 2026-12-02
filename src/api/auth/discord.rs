use serde::Deserialize;
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use tracing::warn;

use super::StaffCapabilities;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
struct DiscordGuildMember {
    nick: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct DiscordUserGuild {
    id: String,
    #[serde(default)]
    owner: bool,
    #[serde(default)]
    permissions: String,
}

pub(super) enum VerifyStaffError {
    DiscordApiUnavailable,
}

/// Compute dashboard RBAC capabilities from a guild and member snapshot.
pub fn capabilities_from_member(
    guild: &serenity::model::guild::Guild,
    member: &serenity::model::guild::Member,
    config: &crate::config::AppConfig,
) -> StaffCapabilities {
    let uid = member.user.id;
    if config.bot_owner_ids.contains(&uid.get()) {
        return StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        };
    }

    let perms = guild.member_permissions(member);
    let is_admin = guild.owner_id == uid || perms.administrator();
    let is_moderator = is_admin
        || perms.contains(Permissions::MODERATE_MEMBERS)
        || member
            .roles
            .iter()
            .any(|r| config.flag_moderator_role_ids.contains(&r.get()));
    let is_welcome_wagon = is_admin
        || config
            .welcome_wagon_role_id
            .is_some_and(|ww| member.roles.contains(&RoleId::new(ww)));
    StaffCapabilities {
        is_admin,
        is_moderator,
        is_welcome_wagon,
    }
}

/// Derive live RBAC capabilities and guild membership from Serenity cache (or Discord REST on cache miss)
/// when the bot is connected. Returns `None` when the bot is offline or Discord REST has a transient error.
pub(super) async fn lookup_live_member_status(
    state: &AppState,
    user_id: u64,
) -> Option<(StaffCapabilities, bool)> {
    if state.config.bot_owner_ids.contains(&user_id) {
        return Some((
            StaffCapabilities {
                is_admin: true,
                is_moderator: true,
                is_welcome_wagon: true,
            },
            true,
        ));
    }

    let gid = state.config.guild_id?;
    let handle = state.discord_handle().await?;
    let uid = std::num::NonZeroU64::new(user_id).map(|nz| UserId::new(nz.get()))?;
    let guild_id = GuildId::new(gid);

    let cached = handle.cache.guild(guild_id).and_then(|guild| {
        let member = guild.members.get(&uid)?;
        Some((
            capabilities_from_member(&guild, member, &state.config),
            true,
        ))
    });
    if cached.is_some() {
        return cached;
    }

    match handle.http.get_member(guild_id, uid).await {
        Ok(member) => {
            let cached_caps = handle
                .cache
                .guild(guild_id)
                .map(|guild| capabilities_from_member(&guild, &member, &state.config));

            if let Some(caps) = cached_caps {
                return Some((caps, true));
            }

            match handle.http.get_guild(guild_id).await {
                Ok(partial) => {
                    let is_admin = partial.owner_id == uid
                        || member.roles.iter().any(|r| {
                            partial.roles.get(r).is_some_and(|role| {
                                role.permissions.contains(Permissions::ADMINISTRATOR)
                            })
                        });
                    let has_mod_perm = member.roles.iter().any(|r| {
                        partial.roles.get(r).is_some_and(|role| {
                            role.permissions.contains(Permissions::MODERATE_MEMBERS)
                        })
                    });
                    let is_moderator = is_admin
                        || has_mod_perm
                        || member
                            .roles
                            .iter()
                            .any(|r| state.config.flag_moderator_role_ids.contains(&r.get()));
                    let is_welcome_wagon = is_admin
                        || state
                            .config
                            .welcome_wagon_role_id
                            .is_some_and(|ww| member.roles.contains(&RoleId::new(ww)));
                    Some((
                        StaffCapabilities {
                            is_admin,
                            is_moderator,
                            is_welcome_wagon,
                        },
                        true,
                    ))
                }
                Err(err) => {
                    warn!(user_id, error = %err, "Failed to fetch guild metadata for live admin check");
                    None
                }
            }
        }
        Err(serenity::Error::Http(http_err))
            if http_err.status_code() == Some(serenity::http::StatusCode::NOT_FOUND) =>
        {
            Some((StaffCapabilities::default(), false))
        }
        Err(err) => {
            warn!(user_id, error = %err, "Transient error checking live guild membership");
            None
        }
    }
}

pub(super) async fn verify_member_and_staff_capabilities(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
) -> Result<(StaffCapabilities, bool, Option<String>), VerifyStaffError> {
    if state.config.bot_owner_ids.contains(&user_id) {
        return Ok((
            StaffCapabilities {
                is_admin: true,
                is_moderator: true,
                is_welcome_wagon: true,
            },
            true,
            None,
        ));
    }

    let Some(guild_id_raw) = state.config.guild_id else {
        return Ok((StaffCapabilities::default(), false, None));
    };

    if let Some(handle) = state.discord_handle().await
        && let Some(uid_nz) = std::num::NonZeroU64::new(user_id)
    {
        let uid = UserId::new(uid_nz.get());
        let cached = handle
            .cache
            .guild(GuildId::new(guild_id_raw))
            .and_then(|guild| {
                let member = guild.members.get(&uid)?;
                Some((
                    capabilities_from_member(&guild, member, &state.config),
                    true,
                    member.nick.as_deref().map(str::to_string),
                ))
            });
        if let Some(result) = cached {
            return Ok(result);
        }
    }

    // Fallback: query Discord OAuth2 `/users/@me/guilds` and `/users/@me/guilds/{id}/member`.
    let guilds_resp = state
        .http_client
        .get("https://discord.com/api/users/@me/guilds")
        .bearer_auth(oauth_access_token)
        .send()
        .await
        .map_err(|_| VerifyStaffError::DiscordApiUnavailable)?;
    if !guilds_resp.status().is_success() {
        return Err(VerifyStaffError::DiscordApiUnavailable);
    }
    let guilds = guilds_resp
        .json::<Vec<DiscordUserGuild>>()
        .await
        .map_err(|_| VerifyStaffError::DiscordApiUnavailable)?;

    let guild_id_str = guild_id_raw.to_string();
    let Some(g) = guilds.into_iter().find(|g| g.id == guild_id_str) else {
        return Ok((StaffCapabilities::default(), false, None));
    };

    let perms = g.permissions.parse::<u64>().unwrap_or(0);
    const DISCORD_ADMIN_BIT: u64 = 0x8;
    const DISCORD_MOD_MEMBERS_BIT: u64 = 1 << 40;
    let is_admin = g.owner || (perms & DISCORD_ADMIN_BIT) != 0;
    let mut is_moderator = is_admin || (perms & DISCORD_MOD_MEMBERS_BIT) != 0;
    let mut is_welcome_wagon = is_admin;
    let mut nick = None;

    let member_url = format!("https://discord.com/api/users/@me/guilds/{guild_id_raw}/member");
    let member_resp = state
        .http_client
        .get(&member_url)
        .bearer_auth(oauth_access_token)
        .send()
        .await
        .map_err(|_| VerifyStaffError::DiscordApiUnavailable)?;

    if member_resp.status().is_success() {
        if let Ok(member) = member_resp.json::<DiscordGuildMember>().await {
            nick = member.nick;
            for role_str in &member.roles {
                if let Ok(role_id) = role_str.parse::<u64>() {
                    if state.config.flag_moderator_role_ids.contains(&role_id) {
                        is_moderator = true;
                    }
                    if state.config.welcome_wagon_role_id == Some(role_id) {
                        is_welcome_wagon = true;
                    }
                }
            }
        }
    } else if member_resp.status() != reqwest::StatusCode::NOT_FOUND && !is_admin {
        return Err(VerifyStaffError::DiscordApiUnavailable);
    }

    Ok((
        StaffCapabilities {
            is_admin,
            is_moderator,
            is_welcome_wagon,
        },
        true,
        nick,
    ))
}
