use std::path::Path;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Redirect;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::extract::{CookieJar, SignedCookieJar};
use chrono::{Duration, Utc};
use serde::Deserialize;
use tracing::{error, info, warn};

use super::discord::{VerifyStaffError, verify_staff_capabilities};
use super::{
    ApiError, OAUTH_STATE_COOKIE_NAME, OAUTH_STATE_TTL_SECS, SESSION_COOKIE_NAME, SESSION_TTL_DAYS,
    random_hex_token, removal_cookie,
};
use crate::db;
use crate::db::sessions::NewSession;
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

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
}
