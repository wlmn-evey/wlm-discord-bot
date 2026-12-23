use std::path::Path;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Redirect;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::extract::{CookieJar, SignedCookieJar};
use chrono::{Duration, Utc};
use serde::Deserialize;
use tracing::{error, info, warn};

use super::discord::{VerifyStaffError, verify_user_across_guilds};
use super::{
    ApiError, OAUTH_STATE_COOKIE_NAME, OAUTH_STATE_TTL_SECS, SESSION_COOKIE_NAME, SESSION_TTL_DAYS,
    random_hex_token, removal_cookie,
};
use crate::api::{OptionalConnectInfo, extract_client_rate_limit_key};
use crate::db;
use crate::db::sessions::NewSession;
use crate::serde_snowflake::{parse_snowflake, truncate_chars};
use crate::state::AppState;

#[derive(Debug, Deserialize, Default)]
pub struct LoginQuery {
    /// `"staff"` (default) requires a staff role; `"member"` permits any Discord account
    /// for member-facing features (Public Q&A API, Privacy self-service, Appeals).
    pub mode: Option<String>,
    /// Optional same-origin relative path to redirect to after successful login.
    pub return_to: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CallbackQuery {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoginMode {
    Staff,
    Member,
}

impl LoginMode {
    fn from_raw(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("member") => Self::Member,
            _ => Self::Staff,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Staff => "staff",
            Self::Member => "member",
        }
    }
}

/// Strictly validate a post-login `return_to` path against open-redirect payloads (CWE-601).
pub fn is_valid_return_to(path: &str) -> bool {
    if path.is_empty() || path.len() > 256 || !path.starts_with('/') {
        return false;
    }
    if path.starts_with("//") || path.starts_with("/\\") || path.contains('\\') {
        return false;
    }
    if path.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if lower.contains("%2f") || lower.contains("%5c") || lower.contains("%2e") {
        return false;
    }
    let path_only = path.split(['?', '#']).next().unwrap_or(path);
    !path_only.split('/').any(|seg| seg == "..")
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

/// Start Discord OAuth2 authorization flow (IP rate-limited).
pub async fn login(
    State(state): State<AppState>,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    headers: HeaderMap,
    jar: SignedCookieJar,
    Query(query): Query<LoginQuery>,
) -> Result<(SignedCookieJar, Redirect), ApiError> {
    let client_key = extract_client_rate_limit_key(&headers, peer_addr, &state.config);
    if state.check_oauth_rate_limit(&client_key).is_err() {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many sign-in attempts. Please wait a few minutes and try again.",
        ));
    }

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

    let mode = LoginMode::from_raw(query.mode.as_deref());
    let return_to = query
        .return_to
        .as_deref()
        .map(str::trim)
        .filter(|p| is_valid_return_to(p))
        .unwrap_or("");

    let csrf_nonce = random_hex_token(16);
    let exp = (Utc::now() + Duration::seconds(OAUTH_STATE_TTL_SECS)).timestamp();
    let state_cookie_val = format!("{csrf_nonce}|{exp}|{}|{return_to}", mode.as_str());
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

/// Complete Discord OAuth2 callback, verify guild membership / staff capabilities, and persist session.
pub async fn callback(
    State(state): State<AppState>,
    OptionalConnectInfo(peer_addr): OptionalConnectInfo,
    headers: HeaderMap,
    signed_jar: SignedCookieJar,
    plain_jar: CookieJar,
    Query(query): Query<CallbackQuery>,
) -> Result<(CookieJar, SignedCookieJar, Redirect), ApiError> {
    let client_key = extract_client_rate_limit_key(&headers, peer_addr, &state.config);
    if state.check_oauth_rate_limit(&client_key).is_err() {
        return Err(ApiError::with_code(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "Too many sign-in attempts. Please wait a few minutes and try again.",
        ));
    }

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

    // Extract server-authenticated `(mode, return_to)` from the signed state cookie early so
    // member-portal OAuth cancellations/errors redirect back to the member portal (e.g. `/privacy`,
    // `/appeals`, `/donate`) instead of stranding regular members on the Staff Dashboard login page.
    let (cookie_mode, cookie_return_to) =
        parse_state_cookie_redirect_hint(state_cookie_raw.as_deref());
    let error_redirect = |code: &str| {
        build_error_redirect_target(
            &frontend_redirect,
            cookie_mode,
            cookie_return_to.as_deref(),
            code,
        )
    };

    if let Some(oauth_err) = query.error {
        warn!(error = %oauth_err, "Discord OAuth2 returned an error");
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&error_redirect("cancelled")),
        ));
    }

    let (Some(code), Some(returned_state)) = (query.code, query.state) else {
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&error_redirect("oauth_failed")),
        ));
    };

    let Some((login_mode, return_to)) =
        parse_and_verify_state_cookie(state_cookie_raw.as_deref(), &returned_state)
    else {
        warn!("Rejected OAuth2 callback due to missing, mismatched, or expired state token");
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&error_redirect("oauth_failed")),
        ));
    };

    let verified_error_redirect = |code: &str| {
        build_error_redirect_target(
            &frontend_redirect,
            Some(login_mode),
            return_to.as_deref(),
            code,
        )
    };
    let success_redirect = build_redirect_target(&frontend_redirect, return_to.as_deref());

    let (Some(client_id), Some(client_secret), Some(redirect_uri)) = (
        state.config.discord_client_id.as_deref(),
        state.config.discord_client_secret.as_deref(),
        state.config.discord_redirect_uri.as_deref(),
    ) else {
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&verified_error_redirect("oauth_failed")),
        ));
    };

    let discord_api_base = state.config.discord_api_base_url.trim_end_matches('/');
    let token_resp = match state
        .http_client
        .post(format!("{discord_api_base}/oauth2/token"))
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
            return Ok((
                plain_jar,
                signed_jar,
                Redirect::temporary(&verified_error_redirect("oauth_failed")),
            ));
        }
        Err(err) => {
            error!(error = %err, "Failed to contact Discord OAuth2 token endpoint");
            return Ok((
                plain_jar,
                signed_jar,
                Redirect::temporary(&verified_error_redirect("discord_unavailable")),
            ));
        }
    };

    let Ok(token_data) = token_resp.json::<DiscordTokenResponse>().await else {
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&verified_error_redirect("oauth_failed")),
        ));
    };

    let user_resp = match state
        .http_client
        .get(format!("{discord_api_base}/users/@me"))
        .bearer_auth(&token_data.access_token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            warn!(status = %r.status(), "Discord OAuth2 /v10/users/@me returned non-success status");
            return Ok((
                plain_jar,
                signed_jar,
                Redirect::temporary(&verified_error_redirect("discord_unavailable")),
            ));
        }
        Err(err) => {
            error!(error = %err, "Failed to contact Discord OAuth2 /v10/users/@me endpoint");
            return Ok((
                plain_jar,
                signed_jar,
                Redirect::temporary(&verified_error_redirect("discord_unavailable")),
            ));
        }
    };

    let Ok(user) = user_resp.json::<DiscordUser>().await else {
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&verified_error_redirect("oauth_failed")),
        ));
    };

    let Ok(user_id_nz) = parse_snowflake(&user.id) else {
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&verified_error_redirect("oauth_failed")),
        ));
    };
    let user_id_u64 = user_id_nz.get();

    let verification =
        match verify_user_across_guilds(&state, user_id_u64, &token_data.access_token).await {
            Ok(v) => v,
            Err(VerifyStaffError::DiscordApiUnavailable) => {
                warn!(
                    user_id = user_id_u64,
                    "Discord API temporarily unavailable while verifying member roles"
                );
                return Ok((
                    plain_jar,
                    signed_jar,
                    Redirect::temporary(&verified_error_redirect("discord_unavailable")),
                ));
            }
        };

    let is_owner = state.config.is_bot_owner(user_id_u64);
    let has_any_staff_grant = is_owner
        || verification
            .grants
            .iter()
            .any(|g| g.capabilities.has_any_staff_access());
    let can_invite_any_guild = !verification.manageable_guilds.is_empty();

    if login_mode == LoginMode::Staff && !has_any_staff_grant && !can_invite_any_guild {
        warn!(user_id = user_id_u64, username = %user.username, "Denied staff dashboard login: user lacks staff role or server admin permissions");
        // Only revoke staff-scoped sessions so valid member portal sessions remain intact.
        let _ = db::sessions::revoke_user_staff_sessions(&state.pool, user_id_u64).await;
        let has_active_member_cookie = match signed_jar.get(SESSION_COOKIE_NAME) {
            Some(existing_cookie) => {
                db::sessions::get_active_session(&state.pool, existing_cookie.value())
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|s| s.session_scope == "member")
            }
            None => false,
        };
        let resp_plain_jar = if has_active_member_cookie {
            plain_jar
        } else {
            plain_jar.add(removal_cookie(SESSION_COOKIE_NAME, secure_cookie))
        };
        return Ok((
            resp_plain_jar,
            signed_jar,
            Redirect::temporary(&format!("{frontend_redirect}?auth_error=unauthorized")),
        ));
    }

    let primary_gid = state.primary_guild_id().await;
    let primary_grant = primary_gid
        .and_then(|pg| verification.grants.iter().find(|g| g.guild_id == pg))
        .or_else(|| {
            verification
                .grants
                .iter()
                .find(|g| g.capabilities.has_any_staff_access())
        })
        .or_else(|| verification.grants.first());

    let summary_caps = if is_owner {
        super::StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        }
    } else {
        primary_grant.map(|g| g.capabilities).unwrap_or_default()
    };
    let summary_is_guild_member = is_owner || primary_grant.is_some_and(|g| g.is_guild_member);
    let member_nick = verification
        .primary_nick
        .or_else(|| primary_grant.and_then(|g| g.nick.clone()));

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
            is_admin: summary_caps.is_admin,
            is_moderator: summary_caps.is_moderator,
            is_welcome_wagon: summary_caps.is_welcome_wagon,
            is_guild_member: summary_is_guild_member,
            session_scope: login_mode.as_str(),
            user_agent: user_agent.as_deref(),
            expires_at,
        },
    )
    .await
    {
        error!(error = %err, "Failed to persist new dashboard session");
        return Ok((
            plain_jar,
            signed_jar,
            Redirect::temporary(&verified_error_redirect("oauth_failed")),
        ));
    }

    let hashed_sid = db::sessions::hash_session_token(&session_id);
    for grant in &verification.grants {
        if let Err(err) = db::sessions::upsert_session_guild_access(
            &state.pool,
            &hashed_sid,
            grant.guild_id,
            grant.capabilities.is_admin,
            grant.capabilities.is_moderator,
            grant.capabilities.is_welcome_wagon,
            grant.is_guild_member,
        )
        .await
        {
            error!(
                user_id = user_id_u64,
                guild_id = grant.guild_id,
                error = %err,
                "Failed to persist per-guild session access; rolling back session"
            );
            if let Err(rev_err) = db::sessions::revoke_session(&state.pool, &session_id).await {
                warn!(
                    user_id = user_id_u64,
                    error = %rev_err,
                    "Failed to revoke partially-initialized dashboard session"
                );
            }
            return Ok((
                plain_jar,
                signed_jar,
                Redirect::temporary(&verified_error_redirect("oauth_failed")),
            ));
        }
    }

    if !verification.manageable_guilds.is_empty() {
        match serde_json::to_string(&verification.manageable_guilds) {
            Ok(json) => {
                if let Err(err) = db::sessions::set_session_manageable_guilds_json(
                    &state.pool,
                    &session_id,
                    Some(&json),
                )
                .await
                {
                    warn!(
                        user_id = user_id_u64,
                        error = %err,
                        "Failed to persist manageable_guilds_json for session"
                    );
                }
            }
            Err(err) => {
                warn!(
                    user_id = user_id_u64,
                    error = %err,
                    "Failed to serialize manageable_guilds_json for session"
                );
            }
        }
    }

    if let Err(err) = db::sessions::prune_stale_sessions(&state.pool).await {
        warn!(error = %err, "Failed to prune stale sessions during OAuth login");
    }

    let mut session_cookie = Cookie::new(SESSION_COOKIE_NAME, session_id);
    session_cookie.set_http_only(true);
    session_cookie.set_same_site(SameSite::Lax);
    session_cookie.set_path("/");
    session_cookie.set_secure(secure_cookie);
    session_cookie.set_max_age(cookie::time::Duration::days(SESSION_TTL_DAYS));

    info!(
        user_id = user_id_u64,
        username = %user.username,
        mode = login_mode.as_str(),
        guilds_granted = verification.grants.len(),
        manageable_guilds = verification.manageable_guilds.len(),
        is_owner,
        "Discord user signed in"
    );
    Ok((
        plain_jar,
        signed_jar.add(session_cookie),
        Redirect::temporary(&success_redirect),
    ))
}

fn parse_state_cookie_redirect_hint(
    cookie_val: Option<&str>,
) -> (Option<LoginMode>, Option<String>) {
    let Some(raw) = cookie_val else {
        return (None, None);
    };
    if raw.contains('|') {
        let mut parts = raw.splitn(4, '|');
        let _nonce = parts.next();
        let _exp = parts.next();
        let mode = parts.next().map(|m| LoginMode::from_raw(Some(m)));
        let return_to = parts
            .next()
            .filter(|p| is_valid_return_to(p))
            .map(str::to_string);
        return (mode, return_to);
    }
    (Some(LoginMode::Staff), None)
}

fn append_auth_error(target: &str, error_code: &str) -> String {
    let (without_frag, frag) = match target.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (target, None),
    };
    let sep = if without_frag.contains('?') { '&' } else { '?' };
    match frag {
        Some(f) => format!("{without_frag}{sep}auth_error={error_code}#{f}"),
        None => format!("{without_frag}{sep}auth_error={error_code}"),
    }
}

fn build_error_redirect_target(
    base: &str,
    mode: Option<LoginMode>,
    return_to: Option<&str>,
    error_code: &str,
) -> String {
    if mode == Some(LoginMode::Member)
        && let Some(path) = return_to.filter(|p| is_valid_return_to(p))
    {
        let target = build_redirect_target(base, Some(path));
        return append_auth_error(&target, error_code);
    }
    append_auth_error(base, error_code)
}

fn parse_and_verify_state_cookie(
    cookie_val: Option<&str>,
    returned_nonce: &str,
) -> Option<(LoginMode, Option<String>)> {
    let raw = cookie_val?;
    if raw.contains('|') {
        let mut parts = raw.splitn(4, '|');
        let stored_nonce = parts.next()?;
        let exp: i64 = parts.next()?.parse().ok()?;
        let mode = LoginMode::from_raw(parts.next());
        let return_to = parts
            .next()
            .filter(|p| is_valid_return_to(p))
            .map(str::to_string);
        if stored_nonce == returned_nonce && exp > Utc::now().timestamp() {
            return Some((mode, return_to));
        }
        return None;
    }

    // Legacy `nonce:exp` format fallback
    let (stored_nonce, exp_str) = raw.split_once(':')?;
    let exp: i64 = exp_str.parse().ok()?;
    if stored_nonce == returned_nonce && exp > Utc::now().timestamp() {
        Some((LoginMode::Staff, None))
    } else {
        None
    }
}

fn build_redirect_target(base: &str, return_to: Option<&str>) -> String {
    match return_to {
        Some(path) if is_valid_return_to(path) => {
            if base == "/" {
                path.to_string()
            } else {
                format!("{}{}", base.trim_end_matches('/'), path)
            }
        }
        _ => base.to_string(),
    }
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
        assert_eq!(
            parse_and_verify_state_cookie(Some(&format!("abc123:{future}")), "abc123"),
            Some((LoginMode::Staff, None))
        );
        assert_eq!(
            parse_and_verify_state_cookie(
                Some(&format!("abc123|{future}|member|/privacy")),
                "abc123"
            ),
            Some((LoginMode::Member, Some("/privacy".to_string())))
        );
        assert_eq!(
            parse_and_verify_state_cookie(
                Some(&format!("abc123|{future}|member|//evil.com")),
                "abc123"
            ),
            Some((LoginMode::Member, None))
        );
        assert!(
            parse_and_verify_state_cookie(Some(&format!("abc123:{future}")), "wrong").is_none()
        );
        assert!(parse_and_verify_state_cookie(Some(&format!("abc123:{past}")), "abc123").is_none());
        assert!(parse_and_verify_state_cookie(None, "abc123").is_none());
    }

    #[test]
    fn return_to_validator_blocks_open_redirect_payloads() {
        for ok in [
            "/",
            "/privacy",
            "/appeals",
            "/appeals?guild_id=1382491029384756289&case=42",
            "/privacy?tab=export",
            "/appeals#new",
        ] {
            assert!(is_valid_return_to(ok), "expected valid path: {ok}");
        }
        for bad in [
            "",
            "https://evil.com",
            "http://evil.com/privacy",
            "//evil.com",
            "/\\evil.com",
            "/%2f/evil.com",
            "/%5cevil.com",
            "/../admin",
            "/privacy/../admin",
            "/%2e%2e/admin",
            "/privacy\r\nLocation: https://evil.com",
            "javascript:alert(1)",
        ] {
            assert!(!is_valid_return_to(bad), "expected rejected path: {bad}");
        }
    }
}
