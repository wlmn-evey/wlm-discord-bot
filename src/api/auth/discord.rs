use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use tracing::warn;

use super::StaffCapabilities;
use crate::db::guilds::ResolvedGuildConfig;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

const DISCORD_ADMIN_BIT: u64 = 0x8;
const DISCORD_MANAGE_GUILD_BIT: u64 = 0x20;
const DISCORD_MOD_MEMBERS_BIT: u64 = 1 << 40;

#[derive(Debug, Deserialize)]
struct DiscordGuildMember {
    nick: Option<String>,
    #[serde(default)]
    roles: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedOAuthGuild {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub owner: bool,
    #[serde(default)]
    pub permissions: String,
}

#[derive(Debug)]
pub(super) struct OAuthGuildGrant {
    pub guild_id: u64,
    pub capabilities: StaffCapabilities,
    pub is_guild_member: bool,
    pub nick: Option<String>,
}

#[derive(Debug)]
pub(super) struct OAuthGuildVerification {
    pub grants: Vec<OAuthGuildGrant>,
    pub manageable_guilds: Vec<CachedOAuthGuild>,
    pub primary_nick: Option<String>,
}

pub(super) enum VerifyStaffError {
    DiscordApiUnavailable,
}

/// Compute dashboard RBAC capabilities from a guild and member snapshot using per-guild config.
pub fn capabilities_from_member_with_guild_config(
    guild: &serenity::model::guild::Guild,
    member: &serenity::model::guild::Member,
    config: &crate::config::AppConfig,
    gcfg: &ResolvedGuildConfig,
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
    let is_admin =
        guild.owner_id == uid || perms.administrator() || perms.contains(Permissions::MANAGE_GUILD);
    let is_moderator = is_admin
        || perms.contains(Permissions::MODERATE_MEMBERS)
        || member
            .roles
            .iter()
            .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()));
    let is_welcome_wagon = is_admin
        || gcfg
            .welcome_wagon_role_id
            .is_some_and(|ww| member.roles.contains(&RoleId::new(ww)));
    StaffCapabilities {
        is_admin,
        is_moderator,
        is_welcome_wagon,
    }
}

/// Legacy single-guild helper retained for unit tests / callers with only `AppConfig`.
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
    let is_admin =
        guild.owner_id == uid || perms.administrator() || perms.contains(Permissions::MANAGE_GUILD);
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

/// Derive live RBAC capabilities and guild membership for `(guild_id, user_id)` from Serenity cache
/// (or Discord REST on cache miss) when the bot is connected.
/// Returns `None` when the bot is offline or Discord REST has a transient error.
pub async fn lookup_live_member_status(
    state: &AppState,
    guild_id_raw: u64,
    user_id: u64,
) -> Option<(StaffCapabilities, bool)> {
    if !state.is_guild_allowed(guild_id_raw) {
        return Some((StaffCapabilities::default(), false));
    }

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

    let handle = state.discord_handle().await?;
    let uid = std::num::NonZeroU64::new(user_id).map(|nz| UserId::new(nz.get()))?;
    let guild_id = GuildId::new(guild_id_raw);
    let gcfg = state.guild_config(guild_id_raw).await;

    let cached = handle.cache.guild(guild_id).and_then(|guild| {
        let member = guild.members.get(&uid)?;
        Some((
            capabilities_from_member_with_guild_config(&guild, member, &state.config, &gcfg),
            true,
        ))
    });
    if cached.is_some() {
        return cached;
    }

    match handle.http.get_member(guild_id, uid).await {
        Ok(member) => {
            let cached_caps = handle.cache.guild(guild_id).map(|guild| {
                capabilities_from_member_with_guild_config(&guild, &member, &state.config, &gcfg)
            });

            if let Some(caps) = cached_caps {
                return Some((caps, true));
            }

            match handle.http.get_guild(guild_id).await {
                Ok(partial) => {
                    let is_admin = partial.owner_id == uid
                        || member.roles.iter().any(|r| {
                            partial.roles.get(r).is_some_and(|role| {
                                role.permissions.contains(Permissions::ADMINISTRATOR)
                                    || role.permissions.contains(Permissions::MANAGE_GUILD)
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
                            .any(|r| gcfg.flag_moderator_role_ids.contains(&r.get()));
                    let is_welcome_wagon = is_admin
                        || gcfg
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
                    warn!(
                        guild_id = guild_id_raw,
                        user_id,
                        error = %err,
                        "Failed to fetch guild metadata for live admin check"
                    );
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
            warn!(
                guild_id = guild_id_raw,
                user_id,
                error = %err,
                "Transient error checking live guild membership"
            );
            None
        }
    }
}

/// Evaluate the authenticating Discord user's staff & member capabilities across ALL active
/// allowed guilds, plus capture guilds where the user holds `ADMINISTRATOR`/`MANAGE_GUILD`
/// so the dashboard Server Picker can offer direct bot invites.
pub(super) async fn verify_user_across_guilds(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
) -> Result<OAuthGuildVerification, VerifyStaffError> {
    let active_guilds = state.active_guild_ids().await;
    let primary_gid = state.primary_guild_id().await;
    let is_owner = state.config.is_bot_owner(user_id);

    // Fetch `/users/@me/guilds` from OAuth2 so we can discover both mutual and invitable servers.
    let oauth_guilds: Vec<CachedOAuthGuild> = match state
        .http_client
        .get("https://discord.com/api/users/@me/guilds")
        .bearer_auth(oauth_access_token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r
            .json::<Vec<CachedOAuthGuild>>()
            .await
            .map_err(|_| VerifyStaffError::DiscordApiUnavailable)?,
        Ok(_) | Err(_) => {
            if is_owner {
                Vec::new()
            } else {
                return Err(VerifyStaffError::DiscordApiUnavailable);
            }
        }
    };

    let manageable_guilds: Vec<CachedOAuthGuild> = oauth_guilds
        .iter()
        .filter(|g| {
            let Ok(nz) = parse_snowflake(&g.id) else {
                return false;
            };
            if !state.is_guild_allowed(nz.get()) {
                return false;
            }
            let perms = g.permissions.parse::<u64>().unwrap_or(0);
            g.owner || (perms & (DISCORD_ADMIN_BIT | DISCORD_MANAGE_GUILD_BIT)) != 0
        })
        .cloned()
        .collect();

    let handle = state.discord_handle().await;
    let uid_nz = std::num::NonZeroU64::new(user_id).map(|nz| UserId::new(nz.get()));
    let mut grants = Vec::new();
    let mut primary_nick = None;

    for gid in active_guilds {
        if is_owner {
            let nick = handle.as_ref().zip(uid_nz).and_then(|(h, uid)| {
                h.cache.guild(GuildId::new(gid)).and_then(|g| {
                    g.members
                        .get(&uid)
                        .and_then(|m| m.nick.as_deref().map(str::to_string))
                })
            });
            if primary_gid == Some(gid) && nick.is_some() {
                primary_nick = nick.clone();
            }
            grants.push(OAuthGuildGrant {
                guild_id: gid,
                capabilities: StaffCapabilities {
                    is_admin: true,
                    is_moderator: true,
                    is_welcome_wagon: true,
                },
                is_guild_member: true,
                nick,
            });
            continue;
        }

        let gcfg = state.guild_config(gid).await;

        // Fast path: live Serenity cache
        if let (Some(h), Some(uid)) = (&handle, uid_nz)
            && let Some(cached) = h.cache.guild(GuildId::new(gid)).and_then(|guild| {
                let member = guild.members.get(&uid)?;
                Some((
                    capabilities_from_member_with_guild_config(
                        &guild,
                        member,
                        &state.config,
                        &gcfg,
                    ),
                    member.nick.as_deref().map(str::to_string),
                ))
            })
        {
            if primary_gid == Some(gid) && cached.1.is_some() {
                primary_nick = cached.1.clone();
            }
            grants.push(OAuthGuildGrant {
                guild_id: gid,
                capabilities: cached.0,
                is_guild_member: true,
                nick: cached.1,
            });
            continue;
        }

        // OAuth2 fallback for guilds where the bot is offline or member isn't cached yet
        let gid_str = gid.to_string();
        let Some(g) = oauth_guilds.iter().find(|og| og.id == gid_str) else {
            continue;
        };

        let perms = g.permissions.parse::<u64>().unwrap_or(0);
        let is_admin = g.owner || (perms & (DISCORD_ADMIN_BIT | DISCORD_MANAGE_GUILD_BIT)) != 0;
        let mut is_moderator = is_admin || (perms & DISCORD_MOD_MEMBERS_BIT) != 0;
        let mut is_welcome_wagon = is_admin;
        let mut nick = None;

        // Fetch guild-specific member roles via OAuth2 when custom staff roles are configured
        if !is_admin
            && (!gcfg.flag_moderator_role_ids.is_empty() || gcfg.welcome_wagon_role_id.is_some())
        {
            let member_url = format!("https://discord.com/api/users/@me/guilds/{gid}/member");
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
                            if gcfg.flag_moderator_role_ids.contains(&role_id) {
                                is_moderator = true;
                            }
                            if gcfg.welcome_wagon_role_id == Some(role_id) {
                                is_welcome_wagon = true;
                            }
                        }
                    }
                }
            } else if member_resp.status() != reqwest::StatusCode::NOT_FOUND {
                return Err(VerifyStaffError::DiscordApiUnavailable);
            }
        }

        if primary_gid == Some(gid) && nick.is_some() {
            primary_nick = nick.clone();
        }
        grants.push(OAuthGuildGrant {
            guild_id: gid,
            capabilities: StaffCapabilities {
                is_admin,
                is_moderator,
                is_welcome_wagon,
            },
            is_guild_member: true,
            nick,
        });
    }

    Ok(OAuthGuildVerification {
        grants,
        manageable_guilds,
        primary_nick,
    })
}
