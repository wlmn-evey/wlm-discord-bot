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

#[derive(Debug)]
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
    lookup_live_member_status_for_listing(state, guild_id_raw, user_id, true).await
}

/// Like `lookup_live_member_status`, with an explicit `has_session_grant` flag used by multi-guild
/// auth listing endpoints:
/// - Cache hits immediately return live capabilities and clear any negative-cache entry.
/// - When the guild's member cache is already populated (non-empty) and the user has no
///   `session_guild_access` grant for `guild_id_raw`, skips Discord REST `get_member` entirely
///   to avoid sequential multi-guild 404 storms.
/// - Otherwise consults `AppState`'s short-TTL negative cache before issuing Discord REST `get_member`.
pub(super) async fn lookup_live_member_status_for_listing(
    state: &AppState,
    guild_id_raw: u64,
    user_id: u64,
    has_session_grant: bool,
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

    let (cached, guild_cache_populated) = match handle.cache.guild(guild_id) {
        Some(guild) => {
            let populated = !guild.members.is_empty();
            let hit = guild.members.get(&uid).map(|member| {
                (
                    capabilities_from_member_with_guild_config(
                        &guild,
                        member,
                        &state.config,
                        &gcfg,
                    ),
                    true,
                )
            });
            (hit, populated)
        }
        None => (None, false),
    };
    if let Some(hit) = cached {
        state.clear_member_not_found(guild_id_raw, user_id);
        return Some(hit);
    }

    if guild_cache_populated && !has_session_grant {
        return Some((StaffCapabilities::default(), false));
    }

    if state.is_member_negatively_cached(guild_id_raw, user_id) {
        return Some((StaffCapabilities::default(), false));
    }

    match handle.http.get_member(guild_id, uid).await {
        Ok(member) => {
            state.clear_member_not_found(guild_id_raw, user_id);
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
            state.record_member_not_found(guild_id_raw, user_id);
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
    verify_user_across_guilds_with_api_base(
        state,
        user_id,
        oauth_access_token,
        &state.config.discord_api_base_url,
    )
    .await
}

pub(crate) async fn verify_user_across_guilds_with_api_base(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
    api_base: &str,
) -> Result<OAuthGuildVerification, VerifyStaffError> {
    let active_guilds = state.active_guild_ids().await;
    let primary_gid = state.primary_guild_id().await;
    verify_user_across_guilds_inner(
        state,
        user_id,
        oauth_access_token,
        api_base,
        active_guilds,
        primary_gid,
    )
    .await
}

async fn verify_user_across_guilds_inner(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
    api_base: &str,
    active_guilds: Vec<u64>,
    primary_gid: Option<u64>,
) -> Result<OAuthGuildVerification, VerifyStaffError> {
    let api_base = api_base.trim_end_matches('/');
    let is_owner = state.config.is_bot_owner(user_id);

    // Fetch `/v10/users/@me/guilds` from OAuth2 to discover mutual and invitable servers.
    // If this call fails transiently, fall back to Bot Owner status and live Serenity cache
    // instead of blocking sign-in for already-connected servers.
    let (oauth_guilds, oauth_guilds_ok): (Vec<CachedOAuthGuild>, bool) = match state
        .http_client
        .get(format!("{api_base}/users/@me/guilds"))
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
    let mut transient_member_errors: usize = 0;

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
            let member_url = format!("{api_base}/users/@me/guilds/{gid}/member");
            let member_resp = match state
                .http_client
                .get(&member_url)
                .bearer_auth(oauth_access_token)
                .send()
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    warn!(
                        user_id,
                        guild_id = gid,
                        error = %err,
                        "Failed to contact Discord /v10/users/@me/guilds/{gid}/member; degrading per-guild"
                    );
                    transient_member_errors += 1;
                    continue;
                }
            };

            if member_resp.status().is_success() {
                match member_resp.json::<DiscordGuildMember>().await {
                    Ok(member) => {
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
                    Err(err) => {
                        warn!(
                            user_id,
                            guild_id = gid,
                            error = %err,
                            "Failed to decode Discord /v10/users/@me/guilds/{gid}/member response; degrading per-guild"
                        );
                        transient_member_errors += 1;
                        continue;
                    }
                }
            } else if member_resp.status() == reqwest::StatusCode::NOT_FOUND {
                // User is no longer a member of this guild (left/kicked mid-login) — never grant membership.
                continue;
            } else {
                warn!(
                    user_id,
                    guild_id = gid,
                    status = %member_resp.status(),
                    "Discord /v10/users/@me/guilds/{gid}/member returned non-success status; degrading per-guild"
                );
                transient_member_errors += 1;
                continue;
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

    if !is_owner && grants.is_empty() && (!oauth_guilds_ok || transient_member_errors > 0) {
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

    fn mock_oauth_state(guilds: &[(u64, Vec<u64>)]) -> AppState {
        use crate::config::AppConfig;

        let mut env = std::collections::HashMap::new();
        env.insert(
            "SESSION_SECRET".into(),
            "oauth-unit-test-secret-with-more-than-32-chars".into(),
        );
        if let Some((first_gid, _)) = guilds.first() {
            env.insert("GUILD_ID".into(), first_gid.to_string());
        }
        let config = AppConfig::from_map(&env);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres@127.0.0.1:1/unused")
            .expect("lazy pool");
        let mut state = AppState::new(
            pool,
            config.clone(),
            vec![],
            tokio_util::sync::CancellationToken::new(),
        );
        // Connect directly to the in-process loopback mock Discord API regardless of HTTP_PROXY env vars.
        state.http_client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("loopback test reqwest client");
        let now = std::time::Instant::now();
        for (gid, mod_roles) in guilds {
            let resolved = ResolvedGuildConfig {
                guild_id: *gid,
                guild_name: None,
                icon_hash: None,
                is_active: true,
                is_primary: config.guild_id == Some(*gid),
                setup_completed_at: None,
                network_id: None,
                network_slug: None,
                network_name: None,
                tomato_scope_key: crate::db::networks::guild_scope_key(*gid),
                privacy_scope_key: crate::db::networks::guild_scope_key(*gid),
                share_tomato_economy: false,
                share_privacy_preferences: false,
                share_givebutter_supporters: false,
                bot_nickname: None,
                approval_enabled: false,
                approval_waiting_room_channel_id: None,
                approval_unapproved_role_id: None,
                approval_member_role_id: None,
                pronoun_regex: crate::config::DEFAULT_PRONOUN_REGEX.to_string(),
                pronoun_format_hint: None,
                welcome_wagon_enabled: false,
                welcome_wagon_role_id: None,
                welcome_new_in_town_role_id: None,
                welcome_wagon_report_channel_id: None,
                welcome_celebration_channel_id: None,
                welcome_graduation_threshold: 50,
                flag_moderator_role_ids: mod_roles.iter().copied().collect(),
                flag_notify_user_ids: Vec::new(),
                mod_log_channel_id: None,
                flag_alert_channel_id: None,
                level_up_channel_id: None,
                level_up_announcements: false,
                level_up_overflow_only: false,
                sam_excluded_channel_ids: std::collections::HashSet::new(),
                sam_excluded_category_ids: std::collections::HashSet::new(),
                sam_report_channel_id: None,
                sam_digest_cadence: "off".to_string(),
                xp_excluded_channel_ids: std::collections::HashSet::new(),
                xp_excluded_category_ids: std::collections::HashSet::new(),
                tomato_splatted_role_id: None,
                tomato_splatted_role_enabled: false,
                tomato_splatted_role_disabled: true,
                tomato_chat_drops_enabled: false,
                busy_mode: "balanced".to_string(),
                busy_exempt_channel_ids: std::collections::HashSet::new(),
                busy_exempt_category_ids: std::collections::HashSet::new(),
                ..ResolvedGuildConfig::default()
            };
            state
                .guild_config_cache
                .insert(*gid, (now, std::sync::Arc::new(resolved)));
        }
        state
    }

    async fn spawn_mock_discord_api(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn verify_user_across_guilds_skips_404_and_degrades_on_secondary_5xx_or_429() {
        use axum::http::StatusCode;
        use axum::routing::get;
        use axum::{Json, Router};

        const G1: u64 = 1_382_491_029_384_756_001;
        const G2: u64 = 1_382_491_029_384_756_002;
        const G3: u64 = 1_382_491_029_384_756_003;
        const MOD_ROLE: u64 = 888_000_000_000_000_001;
        const UID: u64 = 777_000_000_000_000_042;

        // Scenario 1: G1 succeeds (200 with mod role), G2 returns 404 (left mid-login), G3 returns 429
        let router = Router::new()
            .route(
                "/users/@me/guilds",
                get(|| async {
                    Json(serde_json::json!([
                        { "id": G1.to_string(), "name": "Guild One", "owner": false, "permissions": "0" },
                        { "id": G2.to_string(), "name": "Guild Two", "owner": false, "permissions": "0" },
                        { "id": G3.to_string(), "name": "Guild Three", "owner": false, "permissions": "0" }
                    ]))
                }),
            )
            .route(
                &format!("/users/@me/guilds/{G1}/member"),
                get(|| async {
                    (
                        StatusCode::OK,
                        Json(serde_json::json!({
                            "roles": [MOD_ROLE.to_string()],
                            "nick": "PrimaryNick"
                        })),
                    )
                }),
            )
            .route(
                &format!("/users/@me/guilds/{G2}/member"),
                get(|| async { StatusCode::NOT_FOUND }),
            )
            .route(
                &format!("/users/@me/guilds/{G3}/member"),
                get(|| async { StatusCode::TOO_MANY_REQUESTS }),
            );

        let api_base = spawn_mock_discord_api(router).await;
        let state = mock_oauth_state(&[
            (G1, vec![MOD_ROLE]),
            (G2, vec![MOD_ROLE]),
            (G3, vec![MOD_ROLE]),
        ]);

        let result = verify_user_across_guilds_inner(
            &state,
            UID,
            "fake-token",
            &api_base,
            vec![G1, G2, G3],
            Some(G1),
        )
        .await
        .expect("secondary 404 and 429 must not fail login when primary guild succeeds");

        assert_eq!(result.grants.len(), 1, "only G1 should be granted");
        assert_eq!(result.grants[0].guild_id, G1);
        assert!(result.grants[0].is_guild_member);
        assert!(result.grants[0].capabilities.is_moderator);
        assert_eq!(result.primary_nick.as_deref(), Some("PrimaryNick"));

        // Scenario 2: Every candidate guild returns 404 -> Ok with 0 grants (never phantom membership)
        let router_all_404 = Router::new()
            .route(
                "/users/@me/guilds",
                get(|| async {
                    Json(serde_json::json!([
                        { "id": G1.to_string(), "name": "Guild One", "owner": false, "permissions": "0" }
                    ]))
                }),
            )
            .route(
                &format!("/users/@me/guilds/{G1}/member"),
                get(|| async { StatusCode::NOT_FOUND }),
            );
        let api_base_404 = spawn_mock_discord_api(router_all_404).await;
        let res_404 = verify_user_across_guilds_inner(
            &state,
            UID,
            "fake-token",
            &api_base_404,
            vec![G1],
            Some(G1),
        )
        .await
        .expect("404 member check is not an API outage");
        assert!(
            res_404.grants.is_empty(),
            "404 guild must never produce is_guild_member: true"
        );

        // Scenario 3: ALL candidate guilds fail transiently (429 + 503) -> Err(DiscordApiUnavailable)
        let router_all_transient = Router::new()
            .route(
                "/users/@me/guilds",
                get(|| async {
                    Json(serde_json::json!([
                        { "id": G1.to_string(), "name": "Guild One", "owner": false, "permissions": "0" },
                        { "id": G2.to_string(), "name": "Guild Two", "owner": false, "permissions": "0" }
                    ]))
                }),
            )
            .route(
                &format!("/users/@me/guilds/{G1}/member"),
                get(|| async { StatusCode::TOO_MANY_REQUESTS }),
            )
            .route(
                &format!("/users/@me/guilds/{G2}/member"),
                get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let api_base_err = spawn_mock_discord_api(router_all_transient).await;
        let err = verify_user_across_guilds_inner(
            &state,
            UID,
            "fake-token",
            &api_base_err,
            vec![G1, G2],
            Some(G1),
        )
        .await
        .expect_err("all candidate guilds failing transiently must return DiscordApiUnavailable");
        assert!(matches!(err, VerifyStaffError::DiscordApiUnavailable));
    }
}
