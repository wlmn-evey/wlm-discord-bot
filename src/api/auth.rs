use axum::Json;
use axum::extract::{FromRequestParts, Query, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::{Cookie, Key, SameSite};
use chrono::{Duration, Utc};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serenity::model::id::{GuildId, UserId};
use tracing::{error, info, warn};

use crate::state::AppState;

const SESSION_COOKIE_NAME: &str = "wlm_session";
const OAUTH_STATE_COOKIE_NAME: &str = "wlm_oauth_state";
const SESSION_TTL_DAYS: i64 = 7;

/// Lightweight JSON error type (avoids returning large `axum::response::Response` in `Result::Err`).
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(serde_json::json!({ "error": self.message })),
        )
            .into_response()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaffSession {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub exp: i64,
}

/// Axum extractor enforcing authenticated staff access on dashboard endpoints.
#[derive(Debug, Clone)]
pub struct StaffAuth(pub StaffSession);

impl FromRequestParts<AppState> for StaffAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        if state.config.dashboard_allow_unauthenticated_local && state.config.is_loopback_bind() {
            return Ok(StaffAuth(StaffSession {
                user_id: "0".to_string(),
                username: "local-dev".to_string(),
                display_name: "Local Dev Staff".to_string(),
                avatar_url: None,
                exp: (Utc::now() + Duration::hours(1)).timestamp(),
            }));
        }

        let jar = SignedCookieJar::<Key>::from_request_parts(parts, state)
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "Missing or invalid session cookie.",
                )
            })?;

        let Some(cookie) = jar.get(SESSION_COOKIE_NAME) else {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
            ));
        };

        let session: StaffSession = serde_json::from_str(cookie.value())
            .map_err(|_| ApiError::new(StatusCode::UNAUTHORIZED, "Invalid session payload."))?;

        if session.exp <= Utc::now().timestamp() {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Session expired. Please sign in again.",
            ));
        }

        Ok(StaffAuth(session))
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

/// Start Discord OAuth2 authorization flow.
pub async fn login(
    State(state): State<AppState>,
    jar: SignedCookieJar,
) -> Result<(SignedCookieJar, Redirect), ApiError> {
    let (Some(client_id), Some(redirect_uri)) = (
        state.config.discord_client_id.as_deref(),
        state.config.discord_redirect_uri.as_deref(),
    ) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord OAuth2 is not configured. Set DISCORD_CLIENT_ID, DISCORD_CLIENT_SECRET, and DISCORD_REDIRECT_URI.",
        ));
    };

    let csrf_state = random_hex_token(16);
    let secure_cookie = redirect_uri.starts_with("https://");

    let mut state_cookie = Cookie::new(OAUTH_STATE_COOKIE_NAME, csrf_state.clone());
    state_cookie.set_http_only(true);
    state_cookie.set_same_site(SameSite::Lax);
    state_cookie.set_path("/");
    state_cookie.set_secure(secure_cookie);

    let mut authorize_url = url::Url::parse("https://discord.com/api/oauth2/authorize")
        .expect("static Discord authorize URL is valid");
    authorize_url
        .query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", "identify guilds.members.read")
        .append_pair("state", &csrf_state);

    Ok((
        jar.add(state_cookie),
        Redirect::temporary(authorize_url.as_str()),
    ))
}

/// Complete Discord OAuth2 callback, verify guild staff membership, and issue a signed session cookie.
pub async fn callback(
    State(state): State<AppState>,
    jar: SignedCookieJar,
    Query(query): Query<CallbackQuery>,
) -> Result<(SignedCookieJar, Redirect), ApiError> {
    let frontend_redirect = primary_frontend_url(&state);

    if let Some(oauth_err) = query.error {
        warn!(error = %oauth_err, "Discord OAuth2 returned an error");
        let cleaned = jar.remove(Cookie::from(OAUTH_STATE_COOKIE_NAME));
        return Ok((
            cleaned,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=cancelled")),
        ));
    }

    let (Some(code), Some(returned_state)) = (query.code, query.state) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Missing OAuth2 code or state parameter.",
        ));
    };

    let expected_state = jar
        .get(OAUTH_STATE_COOKIE_NAME)
        .map(|c| c.value().to_string());
    let jar = jar.remove(Cookie::from(OAUTH_STATE_COOKIE_NAME));

    if expected_state.as_deref() != Some(returned_state.as_str()) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Invalid or expired OAuth2 state token.",
        ));
    }

    let (Some(client_id), Some(client_secret), Some(redirect_uri)) = (
        state.config.discord_client_id.as_deref(),
        state.config.discord_client_secret.as_deref(),
        state.config.discord_redirect_uri.as_deref(),
    ) else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord OAuth2 is not configured.",
        ));
    };

    let token_resp = state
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
        .map_err(|err| {
            error!(error = %err, "Failed to contact Discord OAuth2 token endpoint");
            ApiError::new(StatusCode::BAD_GATEWAY, "Failed to contact Discord OAuth2.")
        })?;

    if !token_resp.status().is_success() {
        let body = token_resp.text().await.unwrap_or_default();
        warn!(body = %body, "Discord OAuth2 token exchange rejected");
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Discord OAuth2 token exchange failed.",
        ));
    }

    let token_data: DiscordTokenResponse = token_resp.json().await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Invalid token response from Discord.",
        )
    })?;

    let user_resp = state
        .http_client
        .get("https://discord.com/api/users/@me")
        .bearer_auth(&token_data.access_token)
        .send()
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_GATEWAY,
                "Failed to fetch Discord user profile.",
            )
        })?;

    if !user_resp.status().is_success() {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Could not verify Discord identity.",
        ));
    }

    let user: DiscordUser = user_resp.json().await.map_err(|_| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "Invalid user profile response from Discord.",
        )
    })?;

    let user_id_u64 = user
        .id
        .parse::<u64>()
        .map_err(|_| ApiError::new(StatusCode::BAD_GATEWAY, "Invalid Discord user ID."))?;

    let (is_authorized, member_nick) =
        verify_staff_authorization(&state, user_id_u64, &token_data.access_token).await;

    if !is_authorized {
        warn!(user_id = user_id_u64, username = %user.username, "Denied dashboard login: user lacks staff role");
        return Ok((
            jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=unauthorized")),
        ));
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

    let session = StaffSession {
        user_id: user.id.clone(),
        username: user.username.clone(),
        display_name,
        avatar_url,
        exp: (Utc::now() + Duration::days(SESSION_TTL_DAYS)).timestamp(),
    };

    let serialized = serde_json::to_string(&session).map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to encode session.",
        )
    })?;

    let secure_cookie = redirect_uri.starts_with("https://");
    let mut session_cookie = Cookie::new(SESSION_COOKIE_NAME, serialized);
    session_cookie.set_http_only(true);
    session_cookie.set_same_site(SameSite::Lax);
    session_cookie.set_path("/");
    session_cookie.set_secure(secure_cookie);

    info!(user_id = user_id_u64, username = %user.username, "Staff user signed into dashboard");
    Ok((
        jar.add(session_cookie),
        Redirect::temporary(&frontend_redirect),
    ))
}

/// Return the currently signed-in staff session.
pub async fn me(StaffAuth(session): StaffAuth) -> Json<StaffSession> {
    Json(session)
}

/// Clear the session cookie and log the staff member out.
pub async fn logout(jar: SignedCookieJar) -> (SignedCookieJar, StatusCode) {
    let mut removal = Cookie::from(SESSION_COOKIE_NAME);
    removal.set_path("/");
    (jar.remove(removal), StatusCode::NO_CONTENT)
}

async fn verify_staff_authorization(
    state: &AppState,
    user_id: u64,
    oauth_access_token: &str,
) -> (bool, Option<String>) {
    if state.config.bot_owner_ids.contains(&user_id) {
        return (true, None);
    }

    let Some(guild_id_raw) = state.config.guild_id else {
        return (false, None);
    };

    if let Some(handle) = state.discord.read().await.clone() {
        let guild_id = GuildId::new(guild_id_raw);
        let cached_check = handle.cache.guild(guild_id).and_then(|guild| {
            let member = guild.members.get(&UserId::new(user_id))?;
            let is_owner_or_admin =
                guild.owner_id.get() == user_id || guild.member_permissions(member).administrator();
            let has_staff_role = member
                .roles
                .iter()
                .any(|r| state.config.dashboard_staff_role_ids.contains(&r.get()));
            Some((is_owner_or_admin || has_staff_role, member.nick.clone()))
        });
        if let Some(result) = cached_check {
            return result;
        }
    }

    let member_url = format!("https://discord.com/api/users/@me/guilds/{guild_id_raw}/member");
    if let Ok(resp) = state
        .http_client
        .get(&member_url)
        .bearer_auth(oauth_access_token)
        .send()
        .await
        && resp.status().is_success()
        && let Ok(member) = resp.json::<DiscordGuildMember>().await
    {
        let has_staff_role = member.roles.iter().any(|r| {
            r.parse::<u64>()
                .is_ok_and(|id| state.config.dashboard_staff_role_ids.contains(&id))
        });
        return (has_staff_role, member.nick);
    }

    (false, None)
}

fn primary_frontend_url(state: &AppState) -> String {
    if state.config.static_frontend_dir.is_some() {
        "/".to_string()
    } else {
        state
            .config
            .dashboard_origin
            .split(',')
            .next()
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "http://localhost:5173".to_string())
    }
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
