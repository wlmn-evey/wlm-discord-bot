use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Key;
use tracing::error;

use super::discord::lookup_live_capabilities;
use super::{ApiError, SESSION_COOKIE_NAME, StaffCapabilities, StaffSession};
use crate::db;
use crate::state::AppState;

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
        let mut caps = db_caps;

        // Re-verify live Discord membership & roles whenever the bot is connected so
        // kicked, banned, departed, or demoted staff members lose access immediately.
        if let Some(live_caps) = lookup_live_capabilities(state, uid).await {
            if !live_caps.has_any_staff_access() {
                let _ = db::sessions::revoke_all_user_sessions(&state.pool, uid).await;
                return Err(ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "staff_access_revoked",
                    "Your staff access has been revoked. Please sign in again if your roles were restored.",
                )
                .clearing_session(secure));
            }
            if live_caps != db_caps {
                let _ = db::sessions::update_user_session_capabilities(
                    &state.pool,
                    uid,
                    live_caps.is_admin,
                    live_caps.is_moderator,
                    live_caps.is_welcome_wagon,
                )
                .await;
            }
            caps = live_caps;
        }

        if !caps.has_any_staff_access() {
            let _ = db::sessions::revoke_all_user_sessions(&state.pool, uid).await;
            return Err(ApiError::with_code(
                StatusCode::UNAUTHORIZED,
                "staff_access_revoked",
                "Your staff access has been revoked. Please sign in again if your roles were restored.",
            )
            .clearing_session(secure));
        }

        let _ = db::sessions::touch_session_last_seen(
            &state.pool,
            &session_id,
            row.last_seen_at.as_deref(),
        )
        .await;

        Ok(StaffAuth(StaffSession {
            user_id: uid.to_string(),
            username: row.username,
            display_name: row.display_name,
            avatar_url: row.avatar_url,
            capabilities: caps,
            session_id: Some(session_id),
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
