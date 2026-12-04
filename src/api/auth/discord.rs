use serde::{Deserialize, Deserializer, Serialize};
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

/// Accept Discord's `permissions` field whether serialized as a v10 decimal string,
/// a legacy integer bitfield, or null/missing.
fn deserialize_permissions_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PermsValue {
        String(String),
        Unsigned(u64),
        Signed(i64),
        Null,
    }

    match Option::<PermsValue>::deserialize(deserializer)? {
        Some(PermsValue::String(s)) => Ok(s),
        Some(PermsValue::Unsigned(n)) => Ok(n.to_string()),
        Some(PermsValue::Signed(n)) if n >= 0 => Ok(n.to_string()),
        Some(PermsValue::Signed(_)) | Some(PermsValue::Null) | None => Ok(String::new()),
    }
}

#[derive(Debug, Deserialize)]
struct RawOAuthGuild {
    id: String,
    name: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    owner: bool,
    #[serde(default, deserialize_with = "deserialize_permissions_string")]
    permissions: String,
    #[serde(default)]
    permissions_new: Option<String>,
}

impl From<RawOAuthGuild> for CachedOAuthGuild {
    fn from(raw: RawOAuthGuild) -> Self {
        let permissions = raw
            .permissions_new
            .filter(|s| !s.is_empty())
            .unwrap_or(raw.permissions);
        Self {
            id: raw.id,
            name: raw.name,
            icon: raw.icon,
            owner: raw.owner,
            permissions,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedOAuthGuild {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub owner: bool,
    #[serde(default, deserialize_with = "deserialize_permissions_string")]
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

    // Fetch `/v10/users/@me/guilds` from OAuth2 to discover mutual and invitable servers.
    // If this call fails transiently, fall back to Bot Owner status and live Serenity cache
    // instead of blocking sign-in for already-connected servers.
    let (oauth_guilds, oauth_guilds_ok): (Vec<CachedOAuthGuild>, bool) = match state
        .http_client
        .get("https://discord.com/api/v10/users/@me/guilds")
        .bearer_auth(oauth_access_token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => match r.json::<Vec<RawOAuthGuild>>().await {
            Ok(raw) => (raw.into_iter().map(CachedOAuthGuild::from).collect(), true),
            Err(err) => {
                warn!(
                    user_id,
                    error = %err,
                    "Failed to deserialize Discord /v10/users/@me/guilds response; falling back to cache"
                );
                (Vec::new(), false)
            }
        },
        Ok(r) => {
            warn!(
                user_id,
                status = %r.status(),
                "Discord /v10/users/@me/guilds returned non-success status; falling back to cache"
            );
            (Vec::new(), false)
        }
        Err(err) => {
            warn!(
                user_id,
                error = %err,
                "Failed to contact Discord /v10/users/@me/guilds; falling back to cache"
            );
            (Vec::new(), false)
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
            let member_url = format!("https://discord.com/api/v10/users/@me/guilds/{gid}/member");
            let member_resp = state
                .http_client
                .get(&member_url)
                .bearer_auth(oauth_access_token)
                .send()
                .await
                .map_err(|err| {
                    warn!(
                        user_id,
                        guild_id = gid,
                        error = %err,
                        "Failed to contact Discord /v10/users/@me/guilds/{gid}/member"
                    );
                    VerifyStaffError::DiscordApiUnavailable
                })?;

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
                warn!(
                    user_id,
                    guild_id = gid,
                    status = %member_resp.status(),
                    "Discord /v10/users/@me/guilds/{gid}/member returned non-success status"
                );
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

    if !oauth_guilds_ok && grants.is_empty() && !is_owner {
        return Err(VerifyStaffError::DiscordApiUnavailable);
    }

    Ok(OAuthGuildVerification {
        grants,
        manageable_guilds,
        primary_nick,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_guild_deserializes_v10_string_and_legacy_integer_permissions() {
        let payload = r#"[
            {
                "id": "123456789012345678",
                "name": "Modern V10 Guild",
                "icon": "abc123",
                "owner": true,
                "permissions": "2251799813685247"
            },
            {
                "id": "223456789012345678",
                "name": "Legacy Integer Guild",
                "icon": null,
                "owner": false,
                "permissions": 2147483647,
                "permissions_new": "562949953421311"
            },
            {
                "id": "323456789012345678",
                "name": "Legacy Integer Only Guild",
                "owner": false,
                "permissions": 32
            },
            {
                "id": "423456789012345678",
                "name": "Null Permissions Guild",
                "permissions": null
            }
        ]"#;

        let raw: Vec<RawOAuthGuild> = serde_json::from_str(payload).unwrap();
        let guilds: Vec<CachedOAuthGuild> = raw.into_iter().map(CachedOAuthGuild::from).collect();

        assert_eq!(guilds.len(), 4);
        assert_eq!(guilds[0].permissions, "2251799813685247");
        assert!(guilds[0].owner);
        // Prefers 64-bit `permissions_new` when present alongside legacy integer `permissions`
        assert_eq!(guilds[1].permissions, "562949953421311");
        assert_eq!(guilds[2].permissions, "32");
        assert_eq!(guilds[3].permissions, "");

        // Round-trip through CachedOAuthGuild JSON storage in sessions.manageable_guilds_json
        let serialized = serde_json::to_string(&guilds).unwrap();
        let round_tripped: Vec<CachedOAuthGuild> = serde_json::from_str(&serialized).unwrap();
        assert_eq!(round_tripped, guilds);
    }
}
