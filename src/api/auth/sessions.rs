use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum_extra::extract::{CookieJar, SignedCookieJar};
use futures_util::stream::{self, StreamExt};
use serde::Serialize;
use serenity::model::id::GuildId;
use serenity::model::permissions::Permissions;
use tracing::{error, warn};

use super::discord::lookup_live_member_status_for_listing;
use super::{
    AdminAuth, AnyStaffSessionAuth, ApiError, BotOwnerAuth, CachedOAuthGuild, MemberAuth,
    MemberSession, SESSION_COOKIE_NAME, StaffCapabilities, StaffSession, removal_cookie,
};
use crate::db;
use crate::db::sessions::PublicSessionDto;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

/// Recommended Discord bot permissions for one-click server invite links.
/// Includes core text/moderation/role/channel/thread/webhook/nickname/audit/embed/file permissions
/// and excludes unused voice/expression bits (`CONNECT`, `SPEAK`, `MOVE_MEMBERS`, `USE_VAD`,
/// `MANAGE_GUILD_EXPRESSIONS`) and `ADMINISTRATOR`.
pub const RECOMMENDED_BOT_PERMISSIONS_FLAGS: Permissions = Permissions::KICK_MEMBERS
    .union(Permissions::BAN_MEMBERS)
    .union(Permissions::MANAGE_CHANNELS)
    .union(Permissions::ADD_REACTIONS)
    .union(Permissions::VIEW_AUDIT_LOG)
    .union(Permissions::VIEW_CHANNEL)
    .union(Permissions::SEND_MESSAGES)
    .union(Permissions::MANAGE_MESSAGES)
    .union(Permissions::EMBED_LINKS)
    .union(Permissions::ATTACH_FILES)
    .union(Permissions::READ_MESSAGE_HISTORY)
    .union(Permissions::USE_EXTERNAL_EMOJIS)
    .union(Permissions::CHANGE_NICKNAME)
    .union(Permissions::MANAGE_NICKNAMES)
    .union(Permissions::MANAGE_ROLES)
    .union(Permissions::MANAGE_WEBHOOKS)
    .union(Permissions::MANAGE_THREADS)
    .union(Permissions::CREATE_PUBLIC_THREADS)
    .union(Permissions::CREATE_PRIVATE_THREADS)
    .union(Permissions::USE_EXTERNAL_STICKERS)
    .union(Permissions::SEND_MESSAGES_IN_THREADS)
    .union(Permissions::MODERATE_MEMBERS);

pub const RECOMMENDED_BOT_PERMISSIONS: u64 = RECOMMENDED_BOT_PERMISSIONS_FLAGS.bits();

#[derive(Debug, Serialize)]
pub struct SessionsListResponse {
    pub sessions: Vec<PublicSessionDto>,
}

#[derive(Debug, Serialize)]
pub struct RevokeSessionResponse {
    pub revoked: bool,
}

#[derive(Debug, Serialize)]
pub struct RevokeUserSessionsResponse {
    pub revoked_count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccessibleGuildSummary {
    pub guild_id: String,
    pub name: String,
    pub bot_nickname: Option<String>,
    pub icon_url: Option<String>,
    pub is_primary: bool,
    pub is_active: bool,
    pub setup_completed: bool,
    pub rehearsal_mode: bool,
    pub rehearsal_started_at: Option<String>,
    pub approval_enabled: bool,
    pub welcome_wagon_enabled: bool,
    pub network_id: Option<i64>,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
    pub capabilities: StaffCapabilities,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvitableGuildSummary {
    pub guild_id: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub invite_url: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct StaffMeResponse {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub capabilities: StaffCapabilities,
    pub is_bot_owner: bool,
    pub primary_guild_id: Option<String>,
    pub bot_client_id: Option<String>,
    pub allowlist_enabled: bool,
    pub managed_guilds: Vec<AccessibleGuildSummary>,
}

#[derive(Debug, Serialize)]
pub struct MyGuildsResponse {
    pub connected_guilds: Vec<AccessibleGuildSummary>,
    pub invitable_guilds: Vec<InvitableGuildSummary>,
    pub primary_guild_id: Option<String>,
    pub is_bot_owner: bool,
    pub bot_client_id: Option<String>,
    pub allowlist_enabled: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberGuildSummary {
    pub guild_id: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub is_primary: bool,
    pub is_member: bool,
    pub has_appealable_cases: bool,
    pub network_name: Option<String>,
    pub share_tomato_economy: bool,
    pub share_privacy_preferences: bool,
    pub share_givebutter_supporters: bool,
}

#[derive(Debug, Serialize)]
pub struct MemberGuildsResponse {
    pub guilds: Vec<MemberGuildSummary>,
    pub primary_guild_id: Option<String>,
}

fn guild_icon_url(guild_id: u64, icon_hash: Option<&str>) -> Option<String> {
    let hash = icon_hash.map(str::trim).filter(|s| !s.is_empty())?;
    let ext = if hash.starts_with("a_") { "gif" } else { "png" };
    Some(format!(
        "https://cdn.discordapp.com/icons/{guild_id}/{hash}.{ext}?size=128"
    ))
}

pub(crate) fn build_bot_invite_url(client_id: Option<&str>, guild_id: u64) -> Option<String> {
    let cid = client_id.map(str::trim).filter(|s| !s.is_empty())?;
    Some(format!(
        "https://discord.com/oauth2/authorize?client_id={cid}&permissions={RECOMMENDED_BOT_PERMISSIONS}&scope=bot%20applications.commands&guild_id={guild_id}&disable_guild_select=true"
    ))
}

/// Maximum number of concurrent Discord REST guild-member probes when resolving accessible guilds.
const GUILD_LISTING_CONCURRENCY: usize = 4;

async fn resolve_accessible_guilds_for_staff(
    state: &AppState,
    session: &StaffSession,
) -> Vec<AccessibleGuildSummary> {
    let active_ids = state.active_guild_ids().await;
    let is_local_bypass =
        session.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let uid = session.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let handle = state.discord_handle().await;

    let (session_grants, revoked_guilds): (
        HashMap<u64, db::sessions::SessionGuildAccessRow>,
        HashSet<u64>,
    ) = match session.session_id.as_deref() {
        Some(sid) => {
            let grants = match db::sessions::list_session_guild_access(&state.pool, sid).await {
                Ok(rows) => rows.into_iter().map(|r| (r.guild_id as u64, r)).collect(),
                Err(err) => {
                    warn!(error = %err, "Failed to load per-guild session access grants");
                    HashMap::new()
                }
            };
            let revoked =
                match db::sessions::list_revoked_guilds_for_session(&state.pool, sid, &active_ids)
                    .await
                {
                    Ok(set) => set,
                    Err(err) => {
                        error!(
                            error = %err,
                            "Failed to load guild revocations for session; failing closed"
                        );
                        return Vec::new();
                    }
                };
            (grants, revoked)
        }
        None => (HashMap::new(), HashSet::new()),
    };
    let has_explicit_grants = !session_grants.is_empty();
    let primary_gid = state.primary_guild_id().await;

    let candidate_ids: Vec<u64> = if session.is_bot_owner {
        active_ids
    } else {
        active_ids
            .into_iter()
            .filter(|gid| !revoked_guilds.contains(gid))
            .collect()
    };

    let session_grants_ref = &session_grants;
    let handle_ref = &handle;

    stream::iter(candidate_ids)
        .map(|gid| async move {
            let has_grant_for_guild = session_grants_ref.contains_key(&gid)
                || (!has_explicit_grants && primary_gid == Some(gid));

            let caps = if session.is_bot_owner || is_local_bypass {
                StaffCapabilities {
                    is_admin: true,
                    is_moderator: true,
                    is_welcome_wagon: true,
                }
            } else if let Some(uid_val) = uid {
                if let Some((live_caps, _)) =
                    lookup_live_member_status_for_listing(state, gid, uid_val, has_grant_for_guild)
                        .await
                {
                    live_caps
                } else if let Some(row) = session_grants_ref.get(&gid) {
                    StaffCapabilities {
                        is_admin: row.is_admin,
                        is_moderator: row.is_moderator,
                        is_welcome_wagon: row.is_welcome_wagon,
                    }
                } else if !has_explicit_grants && primary_gid == Some(gid) {
                    session.capabilities
                } else {
                    StaffCapabilities::default()
                }
            } else {
                StaffCapabilities::default()
            };

            if !caps.has_any_staff_access() {
                return None;
            }

            let gcfg = state.guild_config(gid).await;
            let bot_identity = state.resolve_bot_guild_identity(gid).await;
            let (live_name, live_icon) = handle_ref
                .as_ref()
                .and_then(|h| {
                    h.cache
                        .guild(GuildId::new(gid))
                        .map(|g| (Some(g.name.to_string()), g.icon_url()))
                })
                .unwrap_or((None, None));

            let name = live_name
                .or_else(|| gcfg.guild_name.clone())
                .unwrap_or_else(|| format!("Server {gid}"));
            let icon_url = live_icon.or_else(|| guild_icon_url(gid, gcfg.icon_hash.as_deref()));

            Some(AccessibleGuildSummary {
                guild_id: gid.to_string(),
                name,
                bot_nickname: bot_identity.bot_nickname,
                icon_url,
                is_primary: gcfg.is_primary || primary_gid == Some(gid),
                is_active: gcfg.is_active,
                setup_completed: gcfg.is_setup_completed(),
                rehearsal_mode: gcfg.rehearsal_mode,
                rehearsal_started_at: gcfg.rehearsal_started_at.clone(),
                approval_enabled: gcfg.approval_enabled,
                welcome_wagon_enabled: gcfg.welcome_wagon_enabled,
                network_id: gcfg.network_id,
                network_name: gcfg.network_name.clone(),
                share_tomato_economy: gcfg.share_tomato_economy,
                share_privacy_preferences: gcfg.share_privacy_preferences,
                share_givebutter_supporters: gcfg.share_givebutter_supporters,
                capabilities: caps,
            })
        })
        .buffered(GUILD_LISTING_CONCURRENCY)
        .filter_map(|item| async move { item })
        .collect()
        .await
}

/// Return the currently signed-in staff session, Bot Owner flag, and accessible Discord servers.
pub async fn me(
    AnyStaffSessionAuth(session): AnyStaffSessionAuth,
    State(state): State<AppState>,
) -> Json<StaffMeResponse> {
    let managed_guilds = resolve_accessible_guilds_for_staff(&state, &session).await;
    let primary_gid = state.primary_guild_id().await;

    let effective_caps = if session.capabilities.has_any_staff_access() {
        session.capabilities
    } else {
        managed_guilds
            .first()
            .map(|g| g.capabilities)
            .unwrap_or(session.capabilities)
    };

    Json(StaffMeResponse {
        user_id: session.user_id,
        username: session.username,
        display_name: session.display_name,
        avatar_url: session.avatar_url,
        capabilities: effective_caps,
        is_bot_owner: session.is_bot_owner,
        primary_guild_id: primary_gid.map(|g| g.to_string()),
        bot_client_id: state.config.discord_client_id.clone(),
        allowlist_enabled: !state.config.allowed_guild_ids.is_empty(),
        managed_guilds,
    })
}

/// List connected servers the staff member can manage AND servers they can invite the bot to.
pub async fn list_my_guilds(
    AnyStaffSessionAuth(session): AnyStaffSessionAuth,
    State(state): State<AppState>,
) -> Json<MyGuildsResponse> {
    let connected_guilds = resolve_accessible_guilds_for_staff(&state, &session).await;
    let connected_ids: HashSet<String> = connected_guilds
        .iter()
        .map(|g| g.guild_id.clone())
        .collect();

    let bot_client_id = state.config.discord_client_id.as_deref();
    let invitable_guilds: Vec<InvitableGuildSummary> = session
        .manageable_guilds_json
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Vec<CachedOAuthGuild>>(raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|g| !connected_ids.contains(&g.id))
        .filter_map(|g| {
            let gid = parse_snowflake(&g.id).ok()?.get();
            if !state.is_guild_allowed(gid) {
                return None;
            }
            Some(InvitableGuildSummary {
                guild_id: g.id,
                name: g.name,
                icon_url: guild_icon_url(gid, g.icon.as_deref()),
                invite_url: build_bot_invite_url(bot_client_id, gid),
            })
        })
        .collect();

    let primary_gid = state.primary_guild_id().await;
    Json(MyGuildsResponse {
        connected_guilds,
        invitable_guilds,
        primary_guild_id: primary_gid.map(|g| g.to_string()),
        is_bot_owner: session.is_bot_owner,
        bot_client_id: state.config.discord_client_id.clone(),
        allowlist_enabled: !state.config.allowed_guild_ids.is_empty(),
    })
}

/// List active Discord servers that the signed-in member belongs to (for member self-service portals).
pub async fn list_member_guilds(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Json<MemberGuildsResponse> {
    let active_ids = state.active_guild_ids().await;
    let is_local_bypass =
        member.session_id.is_none() && state.config.local_unauthenticated_bypass_enabled();
    let uid = member.user_id.parse::<u64>().ok().filter(|&id| id > 0);
    let primary_gid = state.primary_guild_id().await;
    let handle = state.discord_handle().await;

    let (session_grants, revoked_guilds): (HashSet<u64>, HashSet<u64>) = match member
        .session_id
        .as_deref()
    {
        Some(sid) => {
            let grants = match db::sessions::list_session_guild_access(&state.pool, sid).await {
                Ok(rows) => rows
                    .into_iter()
                    .filter(|r| r.is_guild_member)
                    .map(|r| r.guild_id as u64)
                    .collect(),
                Err(err) => {
                    warn!(error = %err, "Failed to load per-guild member session grants");
                    HashSet::new()
                }
            };
            let revoked =
                match db::sessions::list_revoked_guilds_for_session(&state.pool, sid, &active_ids)
                    .await
                {
                    Ok(set) => set,
                    Err(err) => {
                        error!(
                            error = %err,
                            "Failed to load guild revocations for member session; failing closed"
                        );
                        return Json(MemberGuildsResponse {
                            guilds: Vec::new(),
                            primary_guild_id: primary_gid.map(|g| g.to_string()),
                        });
                    }
                };
            (grants, revoked)
        }
        None => (HashSet::new(), HashSet::new()),
    };

    let appealable_guilds: HashSet<u64> = if let Some(uid_val) = uid {
        db::moderation_cases::list_guilds_with_user_appealable_cases(&state.pool, uid_val)
            .await
            .unwrap_or_else(|err| {
                warn!(
                    user_id = uid_val,
                    error = %err,
                    "Failed to load guilds with appealable cases for member guild listing"
                );
                Vec::new()
            })
            .into_iter()
            .collect()
    } else {
        HashSet::new()
    };

    let candidate_ids: Vec<u64> = if member.is_bot_owner {
        active_ids
    } else {
        active_ids
            .into_iter()
            .filter(|gid| !revoked_guilds.contains(gid) || appealable_guilds.contains(gid))
            .collect()
    };

    let state_ref = &state;
    let session_grants_ref = &session_grants;
    let revoked_guilds_ref = &revoked_guilds;
    let appealable_guilds_ref = &appealable_guilds;
    let handle_ref = &handle;
    let member_ref = &member;

    let guilds: Vec<MemberGuildSummary> = stream::iter(candidate_ids)
        .map(|gid| async move {
            let is_revoked = !member_ref.is_bot_owner && revoked_guilds_ref.contains(&gid);
            let has_grant_for_guild = !is_revoked
                && (session_grants_ref.contains(&gid)
                    || (session_grants_ref.is_empty()
                        && primary_gid == Some(gid)
                        && member_ref.is_guild_member));

            let is_member = if is_revoked {
                false
            } else if member_ref.is_bot_owner || is_local_bypass {
                true
            } else if let Some(uid_val) = uid {
                if let Some((_, in_guild)) = lookup_live_member_status_for_listing(
                    state_ref,
                    gid,
                    uid_val,
                    has_grant_for_guild,
                )
                .await
                {
                    in_guild
                } else if !session_grants_ref.is_empty() {
                    session_grants_ref.contains(&gid)
                } else {
                    primary_gid == Some(gid) && member_ref.is_guild_member
                }
            } else {
                false
            };

            let has_appealable_cases = appealable_guilds_ref.contains(&gid);
            if !is_member && !has_appealable_cases {
                return None;
            }

            let gcfg = state_ref.guild_config(gid).await;
            let (live_name, live_icon) = handle_ref
                .as_ref()
                .and_then(|h| {
                    h.cache
                        .guild(GuildId::new(gid))
                        .map(|g| (Some(g.name.to_string()), g.icon_url()))
                })
                .unwrap_or((None, None));
            let name = live_name
                .or_else(|| gcfg.guild_name.clone())
                .unwrap_or_else(|| format!("Server {gid}"));
            let icon_url = live_icon.or_else(|| guild_icon_url(gid, gcfg.icon_hash.as_deref()));

            Some(MemberGuildSummary {
                guild_id: gid.to_string(),
                name,
                icon_url,
                is_primary: gcfg.is_primary || primary_gid == Some(gid),
                is_member,
                has_appealable_cases,
                network_name: if is_member {
                    gcfg.network_name.clone()
                } else {
                    None
                },
                share_tomato_economy: is_member && gcfg.share_tomato_economy,
                share_privacy_preferences: is_member && gcfg.share_privacy_preferences,
                share_givebutter_supporters: is_member && gcfg.share_givebutter_supporters,
            })
        })
        .buffered(GUILD_LISTING_CONCURRENCY)
        .filter_map(|item| async move { item })
        .collect()
        .await;

    Json(MemberGuildsResponse {
        guilds,
        primary_guild_id: primary_gid.map(|g| g.to_string()),
    })
}

/// Return the currently signed-in community member (or staff) session.
pub async fn member_me(MemberAuth(session): MemberAuth) -> Json<MemberSession> {
    Json(session)
}

/// Revoke the server-side session row and unconditionally clear the session cookie.
pub async fn logout(
    State(state): State<AppState>,
    signed_jar: SignedCookieJar,
    plain_jar: CookieJar,
) -> (CookieJar, StatusCode) {
    if let Some(cookie) = signed_jar.get(SESSION_COOKIE_NAME)
        && let Err(err) = db::sessions::revoke_session(&state.pool, cookie.value()).await
    {
        warn!(error = %err, "Failed to revoke session row during logout");
    }
    let secure_cookie = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));

    (
        plain_jar.add(removal_cookie(SESSION_COOKIE_NAME, secure_cookie)),
        StatusCode::NO_CONTENT,
    )
}

/// Revoke ALL active sessions for the currently authenticated user ("Sign out everywhere").
pub async fn logout_all(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    plain_jar: CookieJar,
) -> Result<(CookieJar, Json<RevokeUserSessionsResponse>), ApiError> {
    let uid = member.user_id.parse::<u64>().unwrap_or(0);
    let revoked_count = if uid > 0 {
        db::sessions::revoke_all_user_sessions(&state.pool, uid)
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to revoke all user sessions");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to revoke sessions.",
                )
            })?
    } else {
        0
    };

    let secure_cookie = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));

    Ok((
        plain_jar.add(removal_cookie(SESSION_COOKIE_NAME, secure_cookie)),
        Json(RevokeUserSessionsResponse { revoked_count }),
    ))
}

/// List active sessions belonging to the currently signed-in user (member or staff).
pub async fn list_my_sessions(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
) -> Result<Json<SessionsListResponse>, ApiError> {
    let uid = member.user_id.parse::<u64>().unwrap_or(0);
    let sessions = if uid > 0 {
        db::sessions::list_user_sessions(&state.pool, uid, member.session_id.as_deref())
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to list user sessions");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load sessions.",
                )
            })?
    } else {
        vec![]
    };
    Ok(Json(SessionsListResponse { sessions }))
}

/// Revoke one specific session belonging to the current user by its non-secret `public_id`.
pub async fn revoke_my_session(
    MemberAuth(member): MemberAuth,
    State(state): State<AppState>,
    AxumPath(public_id): AxumPath<String>,
) -> Result<Json<RevokeSessionResponse>, ApiError> {
    let uid = member.user_id.parse::<u64>().unwrap_or(0);
    let revoked = if uid > 0 {
        db::sessions::revoke_session_by_public_id(&state.pool, uid, &public_id)
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to revoke session by public_id");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to revoke session.",
                )
            })?
    } else {
        false
    };
    if !revoked {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "Active session not found.",
        ));
    }
    Ok(Json(RevokeSessionResponse { revoked }))
}

/// List active staff sessions for THIS guild only (Guild Admin).
pub async fn list_admin_sessions(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<SessionsListResponse>, ApiError> {
    let gid = admin.require_guild_id()?;
    let is_primary = state.primary_guild_id().await == Some(gid);
    let sessions = db::sessions::list_guild_active_sessions(
        &state.pool,
        gid,
        is_primary,
        admin.session_id.as_deref(),
    )
    .await
    .map_err(|err| {
        error!(error = %err, "Failed to list guild admin sessions");
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load sessions.",
        )
    })?;
    Ok(Json(SessionsListResponse { sessions }))
}

/// Force-revoke staff dashboard access for a user in THIS guild (Guild Admin).
pub async fn revoke_admin_user_sessions(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<RevokeUserSessionsResponse>, ApiError> {
    let gid = admin.require_guild_id()?;
    let is_primary = state.primary_guild_id().await == Some(gid);
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    if state.config.is_bot_owner(uid_nz.get()) && !admin.is_bot_owner {
        return Err(ApiError::with_code(
            StatusCode::FORBIDDEN,
            "cannot_revoke_bot_owner",
            "Only a Bot Owner can revoke a Bot Owner's sessions.",
        ));
    }

    let step_up_token =
        crate::api::routes::step_up::extract_step_up_token_from_headers_or_body(&headers, &body);
    let target_id = uid_nz.get().to_string();
    crate::api::routes::step_up::require_and_consume_step_up_token(
        &state,
        &admin,
        gid,
        db::step_up::StepUpAction::SessionRevoke,
        &target_id,
        step_up_token.as_deref(),
    )
    .await?;
    let revoked_count =
        db::sessions::revoke_guild_user_sessions(&state.pool, gid, is_primary, uid_nz.get())
            .await
            .map_err(|err| {
                error!(error = %err, "Failed to force-revoke guild user sessions");
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to revoke user sessions.",
                )
            })?;

    let admin_uid = admin.user_id.parse::<u64>().unwrap_or(0);
    let _ = db::moderation::record_action(
        &state.pool,
        gid,
        "sessions_revoked",
        Some(uid_nz.get()),
        None,
        admin_uid,
        &format!("Force-revoked {revoked_count} active dashboard session(s)"),
    )
    .await;
    db::admin_audit::record(
        &state.pool,
        crate::api::routes::audit_log::staff_audit_entry(
            &admin,
            gid,
            db::admin_audit::AuditCategory::Security,
            "security.sessions_revoked",
            format!("Revoked {revoked_count} dashboard session(s) for member"),
        )
        .target(
            db::admin_audit::AuditTargetType::Session,
            uid_nz.get(),
            format!("User {}", uid_nz.get()),
        )
        .target_user_ref(uid_nz.get())
        .details(serde_json::json!({ "revoked_count": revoked_count })),
    )
    .await;

    Ok(Json(RevokeUserSessionsResponse { revoked_count }))
}

/// List all active sessions across all servers (Bot Owner only).
pub async fn list_owner_sessions(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
) -> Result<Json<SessionsListResponse>, ApiError> {
    let sessions = db::sessions::list_all_active_sessions(&state.pool, owner.session_id.as_deref())
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to list global owner sessions");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load sessions.",
            )
        })?;
    Ok(Json(SessionsListResponse { sessions }))
}

/// Force-revoke all sessions globally for a Discord user (Bot Owner only).
pub async fn revoke_owner_user_sessions(
    BotOwnerAuth(owner): BotOwnerAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<RevokeUserSessionsResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let revoked_count = db::sessions::revoke_all_user_sessions(&state.pool, uid_nz.get())
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to force-revoke global user sessions");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to revoke user sessions.",
            )
        })?;
    db::admin_audit::record(
        &state.pool,
        crate::api::routes::audit_log::staff_audit_entry(
            &owner,
            0,
            db::admin_audit::AuditCategory::Security,
            "security.sessions_revoked_global",
            format!("Revoked {revoked_count} global session(s) for member"),
        )
        .target(
            db::admin_audit::AuditTargetType::Session,
            uid_nz.get(),
            format!("User {}", uid_nz.get()),
        )
        .target_user_ref(uid_nz.get())
        .details(serde_json::json!({ "revoked_count": revoked_count })),
    )
    .await;
    Ok(Json(RevokeUserSessionsResponse { revoked_count }))
}
