use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Key;
use tracing::error;

use super::discord::lookup_live_member_status;
use super::{
    ApiError, MemberSession, RequestedGuildId, SESSION_COOKIE_NAME, StaffCapabilities,
    StaffSession, constant_time_token_eq,
};
use crate::db;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

/// Authenticated Discord member (regular member OR staff) backed by a signed session cookie.
#[derive(Debug, Clone)]
pub struct MemberAuth(pub MemberSession);

/// Optional member session extractor (returns `None` for anonymous visitors).
#[derive(Debug, Clone)]
pub struct OptionalMemberAuth(pub Option<MemberSession>);

/// Authenticated caller for external-project / member Public Q&A API writes.
#[derive(Debug, Clone)]
pub struct PublicQaActor {
    pub user_id: u64,
    pub guild_id: Option<u64>,
    pub is_guild_member: bool,
    pub is_staff: bool,
    pub via_api_key: bool,
}

/// Optional Public Q&A actor (for enriching public read endpoints with `is_author` / `my_vote`).
#[derive(Debug, Clone)]
pub struct OptionalPublicQaActor(pub Option<PublicQaActor>);

/// Authenticated staff session identity (not bound to a specific guild yet; used by `/api/auth/me`
/// and `/api/auth/guilds` for the Server Picker and Switcher).
#[derive(Debug, Clone)]
pub struct AnyStaffSessionAuth(pub StaffSession);

/// Base guild-scoped extractor: any authenticated staff member (Welcome Wagon, Moderator, or Admin)
/// verified for the request's target `guild_id`.
#[derive(Debug, Clone)]
pub struct StaffAuth(pub StaffSession);

/// Restricted guild-scoped extractor: Welcome Wagon volunteers or Admins in the target guild.
#[derive(Debug, Clone)]
pub struct WelcomeWagonAuth(pub StaffSession);

/// Restricted guild-scoped extractor: Moderators or Admins in the target guild.
#[derive(Debug, Clone)]
pub struct ModeratorAuth(pub StaffSession);

/// Restricted guild-scoped extractor: Guild Administrators or Bot Owners in the target guild.
#[derive(Debug, Clone)]
pub struct AdminAuth(pub StaffSession);

/// Global platform extractor: strictly restricted to Discord users in `BOT_OWNER_IDS`
/// (or local unauthenticated loopback dev bypass).
#[derive(Debug, Clone)]
pub struct BotOwnerAuth(pub StaffSession);

/// Unauthenticated/public guild-context extractor resolving:
/// `/api/guilds/{guild_id}/...` -> `X-WLM-Guild-Id` -> `?guild_id=` -> primary guild.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedGuild(pub Option<u64>);

/// Strict version of [`ResolvedGuild`] returning `400 guild_required` when no server exists yet
/// and `404 guild_not_found` when the resolved guild does not exist on this bot instance.
#[derive(Debug, Clone, Copy)]
pub struct RequiredGuild(pub u64);

struct LoadedSession {
    uid: u64,
    username: String,
    display_name: String,
    avatar_url: Option<String>,
    legacy_caps: StaffCapabilities,
    legacy_is_guild_member: bool,
    session_scope: String,
    session_id: String,
    manageable_guilds_json: Option<String>,
    secure: bool,
}

/// Resolve the target Discord `guild_id` for this HTTP request:
/// 1. `RequestedGuildId` extension inserted by `/api/guilds/{guild_id}/...` rewrite middleware
/// 2. `X-WLM-Guild-Id` header (validated snowflake + allowlist check)
/// 3. `?guild_id=` query parameter (for public/member endpoints, validated + allowlist check)
/// 4. Primary guild (`guilds.is_primary` -> `PRIMARY_GUILD_ID`/`GUILD_ID` -> first active guild)
pub(crate) async fn resolve_requested_guild_id(
    parts: &Parts,
    state: &AppState,
) -> Result<Option<u64>, ApiError> {
    if let Some(RequestedGuildId(gid)) = parts.extensions.get::<RequestedGuildId>().copied() {
        if !state.is_guild_allowed(gid) {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "guild_not_allowed",
                "This Discord server is not enabled on this bot instance.",
            ));
        }
        return Ok(Some(gid));
    }

    if let Some(header) = parts.headers.get("x-wlm-guild-id") {
        let hdr = header.to_str().map(str::trim).map_err(|_| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "invalid_guild_id",
                "Invalid server selection.",
            )
        })?;
        let gid = parse_snowflake(hdr)
            .map_err(|msg| {
                ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "invalid_guild_id",
                    format!("Invalid X-WLM-Guild-Id header: {msg}"),
                )
            })?
            .get();
        if !state.is_guild_allowed(gid) {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "guild_not_allowed",
                "This Discord server is not enabled on this bot instance.",
            ));
        }
        return Ok(Some(gid));
    }

    if let Some(query) = parts.uri.query() {
        for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
            if k == "guild_id" {
                let gid = parse_snowflake(v.trim())
                    .map_err(|msg| {
                        ApiError::with_code(
                            StatusCode::BAD_REQUEST,
                            "invalid_guild_id",
                            format!("Invalid guild_id parameter: {msg}"),
                        )
                    })?
                    .get();
                if !state.is_guild_allowed(gid) {
                    return Err(ApiError::with_code(
                        StatusCode::FORBIDDEN,
                        "guild_not_allowed",
                        "This Discord server is not enabled on this bot instance.",
                    ));
                }
                return Ok(Some(gid));
            }
        }
    }

    Ok(state.primary_guild_id().await)
}

async fn load_cookie_session(
    parts: &mut Parts,
    state: &AppState,
) -> Result<LoadedSession, ApiError> {
    let jar = SignedCookieJar::<Key>::from_request_parts(parts, state)
        .await
        .map_err(|_| {
            ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
                "Missing or invalid session cookie.",
            )
        })?;

    let Some(cookie) = jar.get(SESSION_COOKIE_NAME) else {
        return Err(ApiError::with_code(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "Authentication required.",
        ));
    };

    let secure = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));

    let session_id = cookie.value().to_string();
    let row = db::sessions::get_active_session(&state.pool, &session_id)
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to query session store");
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Session lookup failed.")
        })?
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "session_expired",
                "Session expired or revoked. Please sign in again.",
            )
            .clearing_session(secure)
        })?;

    let uid = crate::serde_snowflake::from_db_id(row.user_id)
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "session_expired",
                "Invalid session user identity. Please sign in again.",
            )
            .clearing_session(secure)
        })?
        .get();

    let _ = db::sessions::touch_session_last_seen(
        &state.pool,
        &session_id,
        row.last_seen_at.as_deref(),
    )
    .await;

    Ok(LoadedSession {
        uid,
        username: row.username,
        display_name: row.display_name,
        avatar_url: row.avatar_url,
        legacy_caps: StaffCapabilities {
            is_admin: row.is_admin,
            is_moderator: row.is_moderator,
            is_welcome_wagon: row.is_welcome_wagon,
        },
        legacy_is_guild_member: row.is_guild_member,
        session_scope: row.session_scope,
        session_id: row.id,
        manageable_guilds_json: row.manageable_guilds_json,
        secure,
    })
}

/// An unavailable grant store is not evidence of a legacy session or a lost
/// staff role. Keep the session intact and ask the client to retry.
fn grant_lookup_error(err: sqlx::Error) -> ApiError {
    error!(error = %err, "Unable to read saved server permissions");
    ApiError::with_code(
        StatusCode::SERVICE_UNAVAILABLE,
        "auth_unavailable",
        "Unable to verify your server permissions right now. Please try again.",
    )
}

/// Resolve live (or persisted) capabilities and membership for `(session, guild_id)` with strict
/// tenant isolation:
/// - Bot Owners always receive full capabilities on any allowed guild (global session revocation
///   is already enforced in `load_cookie_session`, so per-guild revocations by secondary guild
///   admins cannot lock Bot Owners out of a server).
/// - For non-Bot-Owners, durably checks `session_guild_revocations` FIRST so per-guild
///   force-revocation cannot be bypassed by live Discord role re-hydration (fails closed with
///   `503` on DB error).
/// - When Discord is connected, live cache/REST is authoritative and syncs `session_guild_access`.
/// - When Discord is offline, uses `session_guild_access` for `(session_id, guild_id)`.
/// - Only falls back to legacy `sessions` booleans when the session has ZERO `session_guild_access`
///   rows AND `guild_id` matches the primary guild.
async fn resolve_capabilities_for_guild(
    state: &AppState,
    loaded: &LoadedSession,
    guild_id: Option<u64>,
) -> Result<(StaffCapabilities, bool), ApiError> {
    if state.config.is_bot_owner(loaded.uid) {
        return Ok((
            StaffCapabilities {
                is_admin: true,
                is_moderator: true,
                is_welcome_wagon: true,
            },
            true,
        ));
    }

    if let Some(gid) = guild_id {
        match db::sessions::is_session_revoked_for_guild(&state.pool, &loaded.session_id, gid).await
        {
            Ok(true) => {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "session_revoked_for_guild",
                    "Your session for this server has been revoked. Please sign in again.",
                ));
            }
            Ok(false) => {}
            Err(err) => {
                error!(
                    guild_id = gid,
                    user_id = loaded.uid,
                    error = %err,
                    "Failed to check per-guild session revocation; failing closed"
                );
                return Err(ApiError::with_code(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "auth_unavailable",
                    "Unable to verify session status right now. Please try again.",
                ));
            }
        }
    }

    let Some(gid) = guild_id else {
        return Ok((loaded.legacy_caps, loaded.legacy_is_guild_member));
    };

    if !state.is_guild_allowed(gid) {
        return Ok((StaffCapabilities::default(), false));
    }

    if let Some((fresh_caps, fresh_member)) =
        lookup_live_member_status(state, gid, loaded.uid).await
    {
        let _ = db::sessions::upsert_session_guild_access(
            &state.pool,
            &loaded.session_id,
            gid,
            fresh_caps.is_admin,
            fresh_caps.is_moderator,
            fresh_caps.is_welcome_wagon,
            fresh_member,
        )
        .await;
        return Ok((fresh_caps, fresh_member));
    }

    if let Some(row) = db::sessions::get_session_guild_access(&state.pool, &loaded.session_id, gid)
        .await
        .map_err(grant_lookup_error)?
    {
        return Ok((
            StaffCapabilities {
                is_admin: row.is_admin,
                is_moderator: row.is_moderator,
                is_welcome_wagon: row.is_welcome_wagon,
            },
            row.is_guild_member,
        ));
    }

    // Strict tenant isolation: if this session has explicit `session_guild_access` rows for other
    // guilds, never leak legacy primary booleans onto an ungranted guild.
    let existing_grants = db::sessions::list_session_guild_access(&state.pool, &loaded.session_id)
        .await
        .map_err(grant_lookup_error)?;
    if !existing_grants.is_empty() {
        return Ok((StaffCapabilities::default(), false));
    }

    let primary_gid = state.primary_guild_id().await;
    if primary_gid == Some(gid) {
        Ok((loaded.legacy_caps, loaded.legacy_is_guild_member))
    } else {
        Ok((StaffCapabilities::default(), false))
    }
}

impl FromRequestParts<AppState> for MemberAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let target_guild_id = resolve_requested_guild_id(parts, state).await?;
        if state.config.local_unauthenticated_bypass_enabled() {
            if has_proxy_headers(parts) || !has_loopback_or_absent_host(parts) {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "local_bypass_rejected",
                    "Local development bypass cannot be used through proxies or non-loopback hosts.",
                ));
            }
            return Ok(MemberAuth(MemberSession {
                user_id: "0".to_string(),
                username: "local-dev".to_string(),
                display_name: "Local Dev Member".to_string(),
                avatar_url: None,
                is_staff: true,
                is_guild_member: true,
                capabilities: StaffCapabilities {
                    is_admin: true,
                    is_moderator: true,
                    is_welcome_wagon: true,
                },
                is_bot_owner: true,
                guild_id: target_guild_id.map(|g| g.to_string()),
                guild_id_u64: target_guild_id,
                session_id: None,
                manageable_guilds_json: None,
            }));
        }

        let loaded = load_cookie_session(parts, state).await?;
        let (live_caps, is_guild_member) =
            resolve_capabilities_for_guild(state, &loaded, target_guild_id).await?;
        Ok(MemberAuth(MemberSession {
            user_id: loaded.uid.to_string(),
            username: loaded.username,
            display_name: loaded.display_name,
            avatar_url: loaded.avatar_url,
            is_staff: live_caps.has_any_staff_access(),
            is_guild_member,
            capabilities: live_caps,
            is_bot_owner: state.config.is_bot_owner(loaded.uid),
            guild_id: target_guild_id.map(|g| g.to_string()),
            guild_id_u64: target_guild_id,
            session_id: Some(loaded.session_id),
            manageable_guilds_json: loaded.manageable_guilds_json,
        }))
    }
}

impl FromRequestParts<AppState> for OptionalMemberAuth {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let target_guild_id = resolve_requested_guild_id(parts, state)
            .await
            .ok()
            .flatten();
        match load_cookie_session(parts, state).await {
            Ok(loaded) => match resolve_capabilities_for_guild(state, &loaded, target_guild_id)
                .await
            {
                Ok((live_caps, is_guild_member)) => Ok(OptionalMemberAuth(Some(MemberSession {
                    user_id: loaded.uid.to_string(),
                    username: loaded.username,
                    display_name: loaded.display_name,
                    avatar_url: loaded.avatar_url,
                    is_staff: live_caps.has_any_staff_access(),
                    is_guild_member,
                    capabilities: live_caps,
                    is_bot_owner: state.config.is_bot_owner(loaded.uid),
                    guild_id: target_guild_id.map(|g| g.to_string()),
                    guild_id_u64: target_guild_id,
                    session_id: Some(loaded.session_id),
                    manageable_guilds_json: loaded.manageable_guilds_json,
                }))),
                Err(_) => Ok(OptionalMemberAuth(None)),
            },
            Err(_) => Ok(OptionalMemberAuth(None)),
        }
    }
}

fn extract_bearer_token(parts: &Parts) -> Option<&str> {
    let raw = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("Bearer ")
        .or_else(|| trimmed.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

async fn resolve_bearer_qa_actor(
    parts: &Parts,
    state: &AppState,
    provided_token: &str,
) -> Result<PublicQaActor, ApiError> {
    let Some(expected_key) = state
        .config
        .public_qa_api_key
        .as_deref()
        .filter(|k| !k.is_empty())
    else {
        return Err(ApiError::with_code(
            StatusCode::UNAUTHORIZED,
            "api_key_not_configured",
            "Bearer API key authentication is not enabled on this server.",
        ));
    };

    if !constant_time_token_eq(provided_token, expected_key) {
        return Err(ApiError::with_code(
            StatusCode::UNAUTHORIZED,
            "invalid_api_key",
            "Invalid Public Q&A API key.",
        ));
    }

    let user_id_raw = parts
        .headers
        .get("x-wlm-user-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "missing_user_id",
                "Header `X-WLM-User-Id` with a valid Discord user snowflake is required when using Bearer API key auth.",
            )
        })?;

    let uid = parse_snowflake(user_id_raw)
        .map_err(|msg| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "invalid_user_id",
                format!("Invalid `X-WLM-User-Id` header: {msg}"),
            )
        })?
        .get();

    let target_guild_id = resolve_requested_guild_id(parts, state).await?;
    let (is_staff, is_guild_member) = match target_guild_id {
        Some(gid) => match lookup_live_member_status(state, gid, uid).await {
            Some((caps, in_guild)) => (caps.has_any_staff_access(), in_guild),
            None => (state.config.bot_owner_ids.contains(&uid), false),
        },
        None => (state.config.bot_owner_ids.contains(&uid), false),
    };

    Ok(PublicQaActor {
        user_id: uid,
        guild_id: target_guild_id,
        is_guild_member,
        is_staff,
        via_api_key: true,
    })
}

impl FromRequestParts<AppState> for PublicQaActor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(token) = extract_bearer_token(parts) {
            return resolve_bearer_qa_actor(parts, state, token).await;
        }
        let MemberAuth(member) = MemberAuth::from_request_parts(parts, state).await?;
        let user_id = member.user_id.parse::<u64>().unwrap_or(0);
        Ok(PublicQaActor {
            user_id,
            guild_id: member.guild_id_u64,
            is_guild_member: member.is_guild_member,
            is_staff: member.is_staff,
            via_api_key: false,
        })
    }
}

impl FromRequestParts<AppState> for OptionalPublicQaActor {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if let Some(token) = extract_bearer_token(parts) {
            let Some(expected_key) = state
                .config
                .public_qa_api_key
                .as_deref()
                .filter(|k| !k.is_empty())
            else {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "api_key_not_configured",
                    "Bearer API key authentication is not enabled on this server.",
                ));
            };
            if !constant_time_token_eq(token, expected_key) {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "invalid_api_key",
                    "Invalid Public Q&A API key.",
                ));
            }
            if parts.headers.contains_key("x-wlm-user-id") {
                return Ok(OptionalPublicQaActor(Some(
                    resolve_bearer_qa_actor(parts, state, token).await?,
                )));
            }
            return Ok(OptionalPublicQaActor(None));
        }

        let OptionalMemberAuth(member) = OptionalMemberAuth::from_request_parts(parts, state)
            .await
            .expect("infallible");
        Ok(OptionalPublicQaActor(member.and_then(|m| {
            m.user_id.parse::<u64>().ok().map(|user_id| PublicQaActor {
                user_id,
                guild_id: m.guild_id_u64,
                is_guild_member: m.is_guild_member,
                is_staff: m.is_staff,
                via_api_key: false,
            })
        })))
    }
}

impl FromRequestParts<AppState> for AnyStaffSessionAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let target_guild_id = resolve_requested_guild_id(parts, state).await?;
        if state.config.local_unauthenticated_bypass_enabled() {
            if has_proxy_headers(parts) || !has_loopback_or_absent_host(parts) {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "local_bypass_rejected",
                    "Local development bypass cannot be used through proxies or non-loopback hosts.",
                ));
            }
            return Ok(AnyStaffSessionAuth(StaffSession {
                user_id: "0".to_string(),
                username: "local-dev".to_string(),
                display_name: "Local Dev Staff".to_string(),
                avatar_url: None,
                capabilities: StaffCapabilities {
                    is_admin: true,
                    is_moderator: true,
                    is_welcome_wagon: true,
                },
                is_bot_owner: true,
                guild_id: target_guild_id.map(|g| g.to_string()),
                guild_id_u64: target_guild_id,
                session_id: None,
                manageable_guilds_json: None,
            }));
        }

        let loaded = load_cookie_session(parts, state).await?;
        if loaded.session_scope != "staff" {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "staff_access_required",
                "Staff session required to access this endpoint.",
            ));
        }

        let is_bot_owner = state.config.is_bot_owner(loaded.uid);
        let (target_caps, _) =
            match resolve_capabilities_for_guild(state, &loaded, target_guild_id).await {
                Ok(pair) => pair,
                Err(err) if err.code == Some("session_revoked_for_guild") => {
                    (StaffCapabilities::default(), false)
                }
                Err(err) => return Err(err),
            };

        let has_manageable = loaded
            .manageable_guilds_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<super::CachedOAuthGuild>>(raw).ok())
            .is_some_and(|list| !list.is_empty());

        let has_any_grant = is_bot_owner
            || target_caps.has_any_staff_access()
            || has_manageable
            || db::sessions::list_session_guild_access(&state.pool, &loaded.session_id)
                .await
                .map_err(grant_lookup_error)?
                .into_iter()
                .any(|g| g.is_admin || g.is_moderator || g.is_welcome_wagon);

        if !has_any_grant {
            let _ = db::sessions::revoke_user_staff_sessions(&state.pool, loaded.uid).await;
            return Err(ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "staff_access_revoked",
                "Your staff access has been revoked. Please sign in again if your roles were restored.",
            )
            .clearing_session(loaded.secure));
        }

        Ok(AnyStaffSessionAuth(StaffSession {
            user_id: loaded.uid.to_string(),
            username: loaded.username,
            display_name: loaded.display_name,
            avatar_url: loaded.avatar_url,
            capabilities: target_caps,
            is_bot_owner,
            guild_id: target_guild_id.map(|g| g.to_string()),
            guild_id_u64: target_guild_id,
            session_id: Some(loaded.session_id),
            manageable_guilds_json: loaded.manageable_guilds_json,
        }))
    }
}

impl FromRequestParts<AppState> for StaffAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let target_guild_id = resolve_requested_guild_id(parts, state).await?;
        if state.config.local_unauthenticated_bypass_enabled() {
            if has_proxy_headers(parts) || !has_loopback_or_absent_host(parts) {
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "local_bypass_rejected",
                    "Local development bypass cannot be used through proxies or non-loopback hosts.",
                ));
            }
            return Ok(StaffAuth(StaffSession {
                user_id: "0".to_string(),
                username: "local-dev".to_string(),
                display_name: "Local Dev Staff".to_string(),
                avatar_url: None,
                capabilities: StaffCapabilities {
                    is_admin: true,
                    is_moderator: true,
                    is_welcome_wagon: true,
                },
                is_bot_owner: true,
                guild_id: target_guild_id.map(|g| g.to_string()),
                guild_id_u64: target_guild_id,
                session_id: None,
                manageable_guilds_json: None,
            }));
        }

        let loaded = load_cookie_session(parts, state).await?;
        if loaded.session_scope != "staff" {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "staff_access_required",
                "Staff session required to access this endpoint.",
            ));
        }

        let is_bot_owner = state.config.is_bot_owner(loaded.uid);
        let (live_caps, _) =
            resolve_capabilities_for_guild(state, &loaded, target_guild_id).await?;

        if !live_caps.has_any_staff_access() {
            // Check whether the user still has staff access on ANY other guild or manageable servers.
            let has_manageable = loaded
                .manageable_guilds_json
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Vec<super::CachedOAuthGuild>>(raw).ok())
                .is_some_and(|list| !list.is_empty());
            let has_other_guild =
                db::sessions::list_session_guild_access(&state.pool, &loaded.session_id)
                    .await
                    .map_err(grant_lookup_error)?
                    .into_iter()
                    .any(|g| {
                        Some(g.guild_id as u64) != target_guild_id
                            && (g.is_admin || g.is_moderator || g.is_welcome_wagon)
                    });
            if has_other_guild || has_manageable {
                return Err(ApiError::with_code(
                    StatusCode::FORBIDDEN,
                    "guild_access_denied",
                    "You do not have staff permissions in this Discord server.",
                ));
            }
            let _ = db::sessions::revoke_user_staff_sessions(&state.pool, loaded.uid).await;
            return Err(ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "staff_access_revoked",
                "Your staff access has been revoked. Please sign in again if your roles were restored.",
            )
            .clearing_session(loaded.secure));
        }

        Ok(StaffAuth(StaffSession {
            user_id: loaded.uid.to_string(),
            username: loaded.username,
            display_name: loaded.display_name,
            avatar_url: loaded.avatar_url,
            capabilities: live_caps,
            is_bot_owner,
            guild_id: target_guild_id.map(|g| g.to_string()),
            guild_id_u64: target_guild_id,
            session_id: Some(loaded.session_id),
            manageable_guilds_json: loaded.manageable_guilds_json,
        }))
    }
}

impl FromRequestParts<AppState> for WelcomeWagonAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let StaffAuth(session) = StaffAuth::from_request_parts(parts, state).await?;
        if !session.capabilities.can_manage_welcome_wagon() {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "insufficient_permissions",
                "Welcome Wagon or Administrator role required.",
            ));
        }
        Ok(WelcomeWagonAuth(session))
    }
}

impl FromRequestParts<AppState> for ModeratorAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let StaffAuth(session) = StaffAuth::from_request_parts(parts, state).await?;
        if !session.capabilities.can_moderate() {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "insufficient_permissions",
                "Moderator or Administrator role required.",
            ));
        }
        Ok(ModeratorAuth(session))
    }
}

impl FromRequestParts<AppState> for AdminAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let StaffAuth(session) = StaffAuth::from_request_parts(parts, state).await?;
        if !session.capabilities.can_admin() {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "insufficient_permissions",
                "Administrator or Bot Owner permissions required.",
            ));
        }
        Ok(AdminAuth(session))
    }
}

impl FromRequestParts<AppState> for BotOwnerAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let AnyStaffSessionAuth(session) =
            AnyStaffSessionAuth::from_request_parts(parts, state).await?;
        if !session.is_bot_owner {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "bot_owner_required",
                "Bot Owner permissions are required for platform-wide operations.",
            ));
        }
        Ok(BotOwnerAuth(session))
    }
}

pub(crate) async fn ensure_known_guild(state: &AppState, gid: u64) -> Result<(), ApiError> {
    match state.is_known_guild(gid).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(ApiError::with_code(
            StatusCode::NOT_FOUND,
            "guild_not_found",
            "Discord server not found.",
        )),
        Err(err) => {
            error!(guild_id = gid, error = %err, "Failed to verify guild existence");
            Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to verify Discord server.",
            ))
        }
    }
}

impl FromRequestParts<AppState> for ResolvedGuild {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let gid = resolve_requested_guild_id(parts, state).await?;
        if let Some(id) = gid {
            ensure_known_guild(state, id).await?;
        }
        Ok(ResolvedGuild(gid))
    }
}

impl FromRequestParts<AppState> for RequiredGuild {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let gid = resolve_requested_guild_id(parts, state)
            .await?
            .ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::BAD_REQUEST,
                    "guild_required",
                    "No Discord server is configured or selected for this request.",
                )
            })?;
        ensure_known_guild(state, gid).await?;
        Ok(RequiredGuild(gid))
    }
}

fn has_proxy_headers(parts: &Parts) -> bool {
    for header_name in [
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "forwarded",
        "cf-connecting-ip",
        "x-real-ip",
        "via",
    ] {
        if parts.headers.contains_key(header_name) {
            return true;
        }
    }
    false
}

fn has_loopback_or_absent_host(parts: &Parts) -> bool {
    let Some(host_hdr) = parts.headers.get(axum::http::header::HOST) else {
        return true;
    };
    let Ok(host_str) = host_hdr.to_str() else {
        return false;
    };
    is_loopback_host_header(host_str)
}

fn is_loopback_host_header(host_str: &str) -> bool {
    let trimmed = host_str.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((ipv6, after)) = rest.split_once(']') else {
            return false;
        };
        let valid_port = after.is_empty()
            || after
                .strip_prefix(':')
                .is_some_and(|p| p.parse::<u16>().is_ok());
        return ipv6 == "::1" && valid_port;
    }

    let (host_only, valid_port) = match trimmed.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().is_ok()),
        None => (trimmed, true),
    };
    valid_port
        && matches!(
            host_only.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_host_parser_rejects_spoofed_ipv6_and_domains() {
        for ok in [
            "localhost",
            "LOCALHOST:3000",
            "localhost:8080",
            "127.0.0.1",
            "127.0.0.1:8080",
            "[::1]",
            "[::1]:8080",
        ] {
            assert!(is_loopback_host_header(ok), "expected loopback host: {ok}");
        }

        for bad in [
            "",
            "[::1]evil.com",
            "[::1]:notaport",
            "[::1]:99999",
            "[::2]:8080",
            "[::1",
            "localhost.evil.com",
            "localhost:abc",
            "127.0.0.1.evil.com",
            "127.0.0.2",
            "bot.example.com:8080",
        ] {
            assert!(
                !is_loopback_host_header(bad),
                "expected non-loopback host to be rejected: {bad}"
            );
        }
    }
}
