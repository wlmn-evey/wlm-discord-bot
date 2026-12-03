use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Key;
use tracing::error;

use super::discord::lookup_live_member_status;
use super::{
    ApiError, MemberSession, SESSION_COOKIE_NAME, StaffCapabilities, StaffSession,
    constant_time_token_eq,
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
/// Supports EITHER:
/// 1. Server-to-server `Authorization: Bearer <PUBLIC_QA_API_KEY>` + `X-WLM-User-Id: <discord_snowflake>`
/// 2. Discord Member OAuth signed session cookie (`MemberAuth`)
#[derive(Debug, Clone)]
pub struct PublicQaActor {
    pub user_id: u64,
    pub is_guild_member: bool,
    pub is_staff: bool,
    pub via_api_key: bool,
}

/// Optional Public Q&A actor (for enriching public read endpoints with `is_author` / `my_vote`).
#[derive(Debug, Clone)]
pub struct OptionalPublicQaActor(pub Option<PublicQaActor>);

/// Base extractor: any authenticated staff member (Welcome Wagon, Moderator, or Admin).
#[derive(Debug, Clone)]
pub struct StaffAuth(pub StaffSession);

/// Restricted extractor: Welcome Wagon volunteers or Admins.
#[derive(Debug, Clone)]
pub struct WelcomeWagonAuth(pub StaffSession);

/// Restricted extractor: Moderators or Admins (flags, warnings, moderation audit logs).
#[derive(Debug, Clone)]
pub struct ModeratorAuth(pub StaffSession);

/// Restricted extractor: Guild Administrators or Bot Owners (configuration edits, SAM refresh).
#[derive(Debug, Clone)]
pub struct AdminAuth(pub StaffSession);

struct LoadedSession {
    uid: u64,
    username: String,
    display_name: String,
    avatar_url: Option<String>,
    live_caps: StaffCapabilities,
    is_guild_member: bool,
    session_scope: String,
    session_id: String,
    secure: bool,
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

    let db_caps = StaffCapabilities {
        is_admin: row.is_admin,
        is_moderator: row.is_moderator,
        is_welcome_wagon: row.is_welcome_wagon,
    };
    let mut live_caps = db_caps;
    let mut is_guild_member = row.is_guild_member;

    if let Some((fresh_caps, fresh_member)) = lookup_live_member_status(state, uid).await {
        if fresh_caps != db_caps || fresh_member != row.is_guild_member {
            let _ = db::sessions::update_user_session_capabilities(
                &state.pool,
                uid,
                fresh_caps.is_admin,
                fresh_caps.is_moderator,
                fresh_caps.is_welcome_wagon,
                fresh_member,
            )
            .await;
        }
        live_caps = fresh_caps;
        is_guild_member = fresh_member;
    }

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
        live_caps,
        is_guild_member,
        session_scope: row.session_scope,
        // Store the hashed DB session ID (never carry raw bearer cookie tokens in session structs).
        session_id: row.id,
        secure,
    })
}

impl FromRequestParts<AppState> for MemberAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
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
                session_id: None,
            }));
        }

        let loaded = load_cookie_session(parts, state).await?;
        Ok(MemberAuth(MemberSession {
            user_id: loaded.uid.to_string(),
            username: loaded.username,
            display_name: loaded.display_name,
            avatar_url: loaded.avatar_url,
            is_staff: loaded.live_caps.has_any_staff_access(),
            is_guild_member: loaded.is_guild_member,
            capabilities: loaded.live_caps,
            session_id: Some(loaded.session_id),
        }))
    }
}

impl FromRequestParts<AppState> for OptionalMemberAuth {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        // Avoid auto-authenticating anonymous public visitors even in local dev mode unless a cookie exists.
        match load_cookie_session(parts, state).await {
            Ok(loaded) => Ok(OptionalMemberAuth(Some(MemberSession {
                user_id: loaded.uid.to_string(),
                username: loaded.username,
                display_name: loaded.display_name,
                avatar_url: loaded.avatar_url,
                is_staff: loaded.live_caps.has_any_staff_access(),
                is_guild_member: loaded.is_guild_member,
                capabilities: loaded.live_caps,
                session_id: Some(loaded.session_id),
            }))),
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

    // Fail closed when live guild membership cannot be verified (bot offline, GUILD_ID unset, or Discord REST error).
    let (is_staff, is_guild_member) = match lookup_live_member_status(state, uid).await {
        Some((caps, in_guild)) => (caps.has_any_staff_access(), in_guild),
        None => (state.config.bot_owner_ids.contains(&uid), false),
    };

    Ok(PublicQaActor {
        user_id: uid,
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
            // If a Bearer header is explicitly sent, validate it; only require X-WLM-User-Id if present.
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
                is_guild_member: m.is_guild_member,
                is_staff: m.is_staff,
                via_api_key: false,
            })
        })))
    }
}

impl FromRequestParts<AppState> for StaffAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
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
                session_id: None,
            }));
        }

        let loaded = load_cookie_session(parts, state).await?;

        // Strictly isolate session scopes: member-scoped sessions can never access staff endpoints
        // (even if the user also holds staff roles — they must authenticate via staff-mode OAuth).
        if loaded.session_scope != "staff" {
            return Err(ApiError::with_code(
                StatusCode::FORBIDDEN,
                "staff_access_required",
                "Staff session required to access this endpoint.",
            ));
        }

        if !loaded.live_caps.has_any_staff_access() {
            // Staff-scoped session that no longer holds any staff capability -> revoke immediately & clear cookie.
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
            capabilities: loaded.live_caps,
            session_id: Some(loaded.session_id),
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
