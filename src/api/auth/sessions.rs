use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum_extra::extract::{CookieJar, SignedCookieJar};
use serde::Serialize;
use tracing::error;

use super::{
    AdminAuth, ApiError, MemberAuth, MemberSession, SESSION_COOKIE_NAME, StaffAuth, StaffSession,
    removal_cookie,
};
use crate::db;
use crate::db::sessions::PublicSessionDto;
use crate::serde_snowflake::parse_snowflake;
use crate::state::AppState;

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

/// Return the currently signed-in staff session and capability flags.
pub async fn me(StaffAuth(session): StaffAuth) -> Json<StaffSession> {
    Json(session)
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
    if let Some(cookie) = signed_jar.get(SESSION_COOKIE_NAME) {
        let _ = db::sessions::revoke_session(&state.pool, cookie.value()).await;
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

/// Revoke one specific session belonging to the current user by its non-secret `public_id` (or hashed ID).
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

/// List all active staff sessions across the server (Admin only).
pub async fn list_admin_sessions(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
) -> Result<Json<SessionsListResponse>, ApiError> {
    let sessions = db::sessions::list_all_active_sessions(&state.pool, admin.session_id.as_deref())
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to list admin sessions");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load sessions.",
            )
        })?;
    Ok(Json(SessionsListResponse { sessions }))
}

/// Force-revoke all dashboard sessions for a specific staff user (Admin only).
pub async fn revoke_admin_user_sessions(
    AdminAuth(admin): AdminAuth,
    State(state): State<AppState>,
    AxumPath(user_id_str): AxumPath<String>,
) -> Result<Json<RevokeUserSessionsResponse>, ApiError> {
    let uid_nz = parse_snowflake(&user_id_str)
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, format!("Invalid user ID: {msg}")))?;
    let revoked_count = db::sessions::revoke_all_user_sessions(&state.pool, uid_nz.get())
        .await
        .map_err(|err| {
            error!(error = %err, "Failed to force-revoke user sessions");
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to revoke user sessions.",
            )
        })?;

    if let Some(gid) = state.config.guild_id {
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
    }

    Ok(Json(RevokeUserSessionsResponse { revoked_count }))
}
