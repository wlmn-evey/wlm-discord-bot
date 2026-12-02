mod discord;
mod extractors;
mod oauth;
mod sessions;

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::{Cookie, SameSite};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use discord::capabilities_from_member;
pub use extractors::{
    AdminAuth, MemberAuth, ModeratorAuth, OptionalMemberAuth, OptionalPublicQaActor, PublicQaActor,
    StaffAuth, WelcomeWagonAuth,
};
pub use oauth::{CallbackQuery, LoginQuery, callback, is_valid_return_to, login};
pub use sessions::{
    RevokeSessionResponse, RevokeUserSessionsResponse, SessionsListResponse, list_admin_sessions,
    list_my_sessions, logout, logout_all, me, member_me, revoke_admin_user_sessions,
    revoke_my_session,
};

pub const SESSION_COOKIE_NAME: &str = "wlm_session";
pub(super) const OAUTH_STATE_COOKIE_NAME: &str = "wlm_oauth_state";
pub(super) const SESSION_TTL_DAYS: i64 = 7;
pub(super) const OAUTH_STATE_TTL_SECS: i64 = 600;

/// Lightweight JSON error type with optional machine-readable `code`
/// (avoids returning large `axum::response::Response` in `Result::Err`).
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: Option<&'static str>,
    pub message: String,
    pub clear_session_cookie: Option<bool>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code: None,
            message: message.into(),
            clear_session_cookie: None,
        }
    }

    pub fn with_code(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code),
            message: message.into(),
            clear_session_cookie: None,
        }
    }

    pub fn clearing_session(mut self, secure: bool) -> Self {
        self.clear_session_cookie = Some(secure);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = match self.code {
            Some(code) => serde_json::json!({ "error": self.message, "code": code }),
            None => serde_json::json!({ "error": self.message }),
        };
        let mut resp = (self.status, Json(body)).into_response();
        if let Some(secure) = self.clear_session_cookie {
            let cookie = removal_cookie(SESSION_COOKIE_NAME, secure);
            if let Ok(val) = HeaderValue::from_str(&cookie.to_string()) {
                resp.headers_mut().append(header::SET_COOKIE, val);
            }
        }
        resp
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberSession {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub avatar_url: Option<String>,
    pub is_staff: bool,
    pub is_guild_member: bool,
    pub capabilities: StaffCapabilities,
    #[serde(skip)]
    pub session_id: Option<String>,
}

/// Constant-time comparison of two secret tokens via SHA-256 digests so comparison timing
/// never reveals token length or prefix matches.
pub fn constant_time_token_eq(provided: &str, expected: &str) -> bool {
    let a = Sha256::digest(provided.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn removal_cookie(name: &'static str, secure: bool) -> Cookie<'static> {
    let mut c = Cookie::new(name, "");
    c.set_path("/");
    c.set_http_only(true);
    c.set_same_site(SameSite::Lax);
    c.set_secure(secure);
    c.make_removal();
    c
}

pub(super) fn random_hex_token(bytes_len: usize) -> String {
    let mut rng = rand::rng();
    let mut out = String::with_capacity(bytes_len * 2);
    for _ in 0..bytes_len {
        let b: u8 = rng.random();
        out.push_str(&format!("{b:02x}"));
    }
    out
}
