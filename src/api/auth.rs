use std::path::Path;

use axum::Json;
use axum::extract::{FromRequestParts, Path as AxumPath, Query, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::cookie::{Cookie, Key, SameSite};
use axum_extra::extract::{CookieJar, SignedCookieJar};
use chrono::{Duration, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use tracing::{error, info, warn};

use crate::db;
use crate::db::sessions::{NewSession, PublicSessionDto};
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

pub const SESSION_COOKIE_NAME: &str = "wlm_session";
const OAUTH_STATE_COOKIE_NAME: &str = "wlm_oauth_state";
const SESSION_TTL_DAYS: i64 = 7;
const OAUTH_STATE_TTL_SECS: i64 = 600;

/// Lightweight JSON error type with optional machine-readable `code`
/// (avoids returning large `axum::response::Response` in `Result::Err`).
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: Option<&'static str>,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code: None,
            message: message.into(),
        }
    }

    pub fn with_code(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code),
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = match self.code {
            Some(code) => serde_json::json!({ "error": self.message, "code": code }),
            None => serde_json::json!({ "error": self.message }),
        };
        (self.status, Json(body)).into_response()
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StaffCapabilities {
    pub is_admin: bool,
    pub is_moderator: bool,
    pub is_welcome_wagon: bool,
}

impl StaffCapabilities {
    pub fn has_any_staff_access(&self) -> bool {
        self.is_admin || self.is_moderator || self.is_welcome_wagon
    }

    pub fn can_manage_welcome_wagon(&self) -> bool {
        self.is_admin || self.is_welcome_wagon
    }

    pub fn can_moderate(&self) -> bool {
        self.is_admin || self.is_moderator
    }

    pub fn can_admin(&self) -> bool {
        self.is_admin
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffSession {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub capabilities: StaffCapabilities,
    #[serde(skip)]
    pub session_id: Option<String>,
}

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
            })?;

        let uid = crate::serde_snowflake::from_db_id(row.user_id)
            .ok_or_else(|| {
                ApiError::with_code(
                    StatusCode::UNAUTHORIZED,
                    "session_expired",
                    "Invalid session user identity. Please sign in again.",
                )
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
                ));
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
            ));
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

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DiscordTokenResponse {
    access_token: String,
}

#[derive(Debug, Deserialize)]
struct DiscordUser {
    id: String,
    username: String,
    global_name: Option<String>,
    avatar: Option<String>,
}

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

enum VerifyStaffError {
    DiscordApiUnavailable,
}

/// Start Discord OAuth2 authorization flow.
pub async fn login(
    State(state): State<AppState>,
    jar: SignedCookieJar,
) -> Result<(SignedCookieJar, Redirect), ApiError> {
    if !state.config.oauth_configured() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord OAuth2 is not configured. Set DISCORD_CLIENT_ID, DISCORD_CLIENT_SECRET, and DISCORD_REDIRECT_URI.",
        ));
    }

    let client_id = state
        .config
        .discord_client_id
        .as_deref()
        .unwrap_or_default();
    let redirect_uri = state
        .config
        .discord_redirect_uri
        .as_deref()
        .unwrap_or_default();

    let csrf_nonce = random_hex_token(16);
    let exp = (Utc::now() + Duration::seconds(OAUTH_STATE_TTL_SECS)).timestamp();
    let state_cookie_val = format!("{csrf_nonce}:{exp}");
    let secure_cookie = redirect_uri.starts_with("https://");

    let mut state_cookie = Cookie::new(OAUTH_STATE_COOKIE_NAME, state_cookie_val);
    state_cookie.set_http_only(true);
    state_cookie.set_same_site(SameSite::Lax);
    state_cookie.set_path("/");
    state_cookie.set_secure(secure_cookie);
    state_cookie.set_max_age(cookie::time::Duration::seconds(OAUTH_STATE_TTL_SECS));

    let mut authorize_url = url::Url::parse("https://discord.com/api/oauth2/authorize")
        .expect("static Discord authorize URL is valid");
    authorize_url
        .query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", "identify guilds guilds.members.read")
        .append_pair("state", &csrf_nonce);

    Ok((
        jar.add(state_cookie),
        Redirect::temporary(authorize_url.as_str()),
    ))
}

/// Complete Discord OAuth2 callback, verify guild staff capabilities, and store a revocable SQLite session.
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    signed_jar: SignedCookieJar,
    plain_jar: CookieJar,
    Query(query): Query<CallbackQuery>,
) -> (CookieJar, SignedCookieJar, Redirect) {
    let frontend_redirect = primary_frontend_url(&state);
    let secure_cookie = state
        .config
        .discord_redirect_uri
        .as_deref()
        .is_some_and(|u| u.starts_with("https://"));

    let state_cookie_raw = signed_jar
        .get(OAUTH_STATE_COOKIE_NAME)
        .map(|c| c.value().to_string());
    let plain_jar = plain_jar.add(removal_cookie(OAUTH_STATE_COOKIE_NAME, secure_cookie));

    if let Some(oauth_err) = query.error {
        warn!(error = %oauth_err, "Discord OAuth2 returned an error");
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=cancelled")),
        );
    }

    let (Some(code), Some(returned_state)) = (query.code, query.state) else {
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    };

    if !verify_state_cookie(state_cookie_raw.as_deref(), &returned_state) {
        warn!("Rejected OAuth2 callback due to missing, mismatched, or expired state token");
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    }

    let (Some(client_id), Some(client_secret), Some(redirect_uri)) = (
        state.config.discord_client_id.as_deref(),
        state.config.discord_client_secret.as_deref(),
        state.config.discord_redirect_uri.as_deref(),
    ) else {
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    };

    let token_resp = match state
        .http_client
        .post("https://discord.com/api/oauth2/token")
        .form(&[
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri),
        ])
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            warn!(status = %r.status(), "Discord OAuth2 token exchange rejected");
            return (
                plain_jar,
                signed_jar,
                Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
            );
        }
        Err(err) => {
            error!(error = %err, "Failed to contact Discord OAuth2 token endpoint");
            return (
                plain_jar,
                signed_jar,
                Redirect::temporary(&format!(
                    "{frontend_redirect}?auth_error=discord_unavailable"
                )),
            );
        }
    };

    let Ok(token_data) = token_resp.json::<DiscordTokenResponse>().await else {
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    };

    let user_resp = match state
        .http_client
        .get("https://discord.com/api/users/@me")
        .bearer_auth(&token_data.access_token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        _ => {
            return (
                plain_jar,
                signed_jar,
                Redirect::temporary(&format!(
                    "{frontend_redirect}?auth_error=discord_unavailable"
                )),
            );
        }
    };

    let Ok(user) = user_resp.json::<DiscordUser>().await else {
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    };

    let Ok(user_id_nz) = parse_snowflake(&user.id) else {
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    };
    let user_id_u64 = user_id_nz.get();

    let (caps, member_nick) =
        match verify_staff_capabilities(&state, user_id_u64, &token_data.access_token).await {
            Ok(pair) => pair,
            Err(VerifyStaffError::DiscordApiUnavailable) => {
                warn!(
                    user_id = user_id_u64,
                    "Discord API temporarily unavailable while verifying staff roles"
                );
                return (
                    plain_jar,
                    signed_jar,
                    Redirect::temporary(&format!(
                        "{frontend_redirect}?auth_error=discord_unavailable"
                    )),
                );
            }
        };

    if !caps.has_any_staff_access() {
        warn!(user_id = user_id_u64, username = %user.username, "Denied dashboard login: user lacks staff role");
        let _ = db::sessions::revoke_all_user_sessions(&state.pool, user_id_u64).await;
        let cleared = plain_jar.add(removal_cookie(SESSION_COOKIE_NAME, secure_cookie));
        return (
            cleared,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=unauthorized")),
        );
    }

    let display_name = member_nick
        .or(user.global_name)
        .unwrap_or_else(|| user.username.clone());
    let avatar_url = user.avatar.map(|hash| {
        format!(
            "https://cdn.discordapp.com/avatars/{}/{hash}.png?size=128",
            user.id
        )
    });

    let user_agent = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 200));

    let session_id = random_hex_token(32);
    let public_id = random_hex_token(16);
    let expires_at = Utc::now() + Duration::days(SESSION_TTL_DAYS);

    if let Err(err) = db::sessions::create_session(
        &state.pool,
        &NewSession {
            id: &session_id,
            public_id: &public_id,
            user_id: user_id_u64,
            username: &user.username,
            display_name: &display_name,
            avatar_url: avatar_url.as_deref(),
            is_admin: caps.is_admin,
            is_moderator: caps.is_moderator,
            is_welcome_wagon: caps.is_welcome_wagon,
            user_agent: user_agent.as_deref(),
            expires_at,
        },
    )
    .await
    {
        error!(error = %err, "Failed to persist new dashboard session");
        return (
            plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=oauth_failed")),
        );
    }

    let _ = db::sessions::prune_stale_sessions(&state.pool).await;

    let mut session_cookie = Cookie::new(SESSION_COOKIE_NAME, session_id);
    session_cookie.set_http_only(true);
    session_cookie.set_same_site(SameSite::Lax);
    session_cookie.set_path("/");
    session_cookie.set_secure(secure_cookie);
    session_cookie.set_max_age(cookie::time::Duration::days(SESSION_TTL_DAYS));

    info!(
        user_id = user_id_u64,
        username = %user.username,
        admin = caps.is_admin,
        moderator = caps.is_moderator,
        welcome_wagon = caps.is_welcome_wagon,
        "Staff user signed into dashboard"
    );
    (
        plain_jar,
        signed_jar.add(session_cookie),
        Redirect::temporary(&frontend_redirect),
    )
}

/// Return the currently signed-in staff session and capability flags.
pub async fn me(StaffAuth(session): StaffAuth) -> Json<StaffSession> {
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

/// Revoke ALL active sessions for the currently authenticated staff member ("Sign out everywhere").
pub async fn logout_all(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    plain_jar: CookieJar,
) -> Result<(CookieJar, Json<RevokeUserSessionsResponse>), ApiError> {
    let uid = staff.user_id.parse::<u64>().unwrap_or(0);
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

/// List active sessions belonging to the currently signed-in staff member.
pub async fn list_my_sessions(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
) -> Result<Json<SessionsListResponse>, ApiError> {
    let uid = staff.user_id.parse::<u64>().unwrap_or(0);
    let sessions = if uid > 0 {
        db::sessions::list_user_sessions(&state.pool, uid, staff.session_id.as_deref())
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

/// Revoke one specific session belonging to the current staff member by its non-secret `public_id`.
pub async fn revoke_my_session(
    StaffAuth(staff): StaffAuth,
    State(state): State<AppState>,
    AxumPath(public_id): AxumPath<String>,
) -> Result<Json<RevokeSessionResponse>, ApiError> {
    let uid = staff.user_id.parse::<u64>().unwrap_or(0);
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

/// Derive live RBAC capabilities from Serenity cache (or Discord REST on cache miss) when the bot is connected.
async fn lookup_live_capabilities(state: &AppState, user_id: u64) -> Option<StaffCapabilities> {
    if state.config.bot_owner_ids.contains(&user_id) {
        return Some(StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        });
    }

    let gid = state.config.guild_id?;
    let handle = state.discord_handle().await?;
    let uid = std::num::NonZeroU64::new(user_id).map(UserId::from)?;
    let guild_id = GuildId::new(gid);

    let cached = handle.cache.guild(guild_id).and_then(|guild| {
        let member = guild.members.get(&uid)?;
        Some(capabilities_from_member(&guild, member, &state.config))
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
                return Some(caps);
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
                    Some(StaffCapabilities {
                        is_admin,
                        is_moderator,
                        is_welcome_wagon,
                    })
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
            Some(StaffCapabilities::default())
        }
        Err(err) => {
            warn!(user_id, error = %err, "Transient error checking live guild membership");
            None
        }
    }
}

async fn verify_staff_capabilities(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
) -> Result<(StaffCapabilities, Option<String>), VerifyStaffError> {
    if state.config.bot_owner_ids.contains(&user_id) {
        return Ok((
            StaffCapabilities {
                is_admin: true,
                is_moderator: true,
                is_welcome_wagon: true,
            },
            None,
        ));
    }

    let Some(guild_id_raw) = state.config.guild_id else {
        return Ok((StaffCapabilities::default(), None));
    };

    if let Some(handle) = state.discord_handle().await
        && let Some(uid_nz) = std::num::NonZeroU64::new(user_id)
    {
        let uid = UserId::from(uid_nz);
        let cached = handle
            .cache
            .guild(GuildId::new(guild_id_raw))
            .and_then(|guild| {
                let member = guild.members.get(&uid)?;
                Some((
                    capabilities_from_member(&guild, member, &state.config),
                    member.nick.clone(),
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
        return Ok((StaffCapabilities::default(), None));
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
        nick,
    ))
}

fn verify_state_cookie(cookie_val: Option<&str>, returned_nonce: &str) -> bool {
    let Some(raw) = cookie_val else {
        return false;
    };
    let Some((stored_nonce, exp_str)) = raw.split_once(':') else {
        return false;
    };
    let Ok(exp) = exp_str.parse::<i64>() else {
        return false;
    };
    stored_nonce == returned_nonce && exp > Utc::now().timestamp()
}

fn removal_cookie(name: &'static str, secure: bool) -> Cookie<'static> {
    let mut c = Cookie::new(name, "");
    c.set_path("/");
    c.set_http_only(true);
    c.set_same_site(SameSite::Lax);
    c.set_secure(secure);
    c.make_removal();
    c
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

fn primary_frontend_url(state: &AppState) -> String {
    if let Some(dir) = &state.config.static_frontend_dir {
        let dir_path = Path::new(dir);
        if dir_path.is_dir() && dir_path.join("index.html").is_file() {
            return "/".to_string();
        }
    }
    state
        .config
        .dashboard_origin
        .split(',')
        .next()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "http://localhost:5173".to_string())
}

fn random_hex_token(bytes_len: usize) -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(bytes_len * 2);
    for _ in 0..bytes_len {
        let b: u8 = rng.random();
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_cookie_verification_checks_nonce_and_expiry() {
        let future = (Utc::now() + Duration::seconds(60)).timestamp();
        let past = (Utc::now() - Duration::seconds(10)).timestamp();
        assert!(verify_state_cookie(
            Some(&format!("abc123:{future}")),
            "abc123"
        ));
        assert!(!verify_state_cookie(
            Some(&format!("abc123:{future}")),
            "wrong"
        ));
        assert!(!verify_state_cookie(
            Some(&format!("abc123:{past}")),
            "abc123"
        ));
        assert!(!verify_state_cookie(None, "abc123"));
    }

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
