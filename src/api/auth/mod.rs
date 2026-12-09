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

pub use discord::{
    CachedOAuthGuild, capabilities_from_member, capabilities_from_member_with_guild_config,
    lookup_live_member_status,
};
pub use extractors::{
    AdminAuth, AnyStaffSessionAuth, BotOwnerAuth, MemberAuth, ModeratorAuth, OptionalMemberAuth,
    OptionalPublicQaActor, PublicQaActor, RequiredGuild, ResolvedGuild, StaffAuth,
    WelcomeWagonAuth,
};
pub use oauth::{CallbackQuery, LoginQuery, callback, is_valid_return_to, login};
pub(crate) use sessions::build_bot_invite_url;
pub use sessions::{
    AccessibleGuildSummary, InvitableGuildSummary, MemberGuildSummary, MemberGuildsResponse,
    MyGuildsResponse, RECOMMENDED_BOT_PERMISSIONS, RECOMMENDED_BOT_PERMISSIONS_FLAGS,
    RevokeSessionResponse, RevokeUserSessionsResponse, SessionsListResponse, StaffMeResponse,
    list_admin_sessions, list_member_guilds, list_my_guilds, list_my_sessions, list_owner_sessions,
    logout, logout_all, me, member_me, revoke_admin_user_sessions, revoke_my_session,
    revoke_owner_user_sessions,
};

pub const SESSION_COOKIE_NAME: &str = "wlm_session";
pub(super) const OAUTH_STATE_COOKIE_NAME: &str = "wlm_oauth_state";
pub(super) const SESSION_TTL_DAYS: i64 = 7;
pub(super) const OAUTH_STATE_TTL_SECS: i64 = 600;

/// Request extension populated by the `/api/guilds/{guild_id}/...` rewrite middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestedGuildId(pub u64);

/// Lightweight JSON error type with optional machine-readable `code`
/// (avoids returning large `axum::response::Response` in `Result::Err`).
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: Option<&'static str>,
    pub message: String,
    pub clear_session_cookie: Option<bool>,
    pub extra: Option<serde_json::Map<String, serde_json::Value>>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code: None,
            message: message.into(),
            clear_session_cookie: None,
            extra: None,
        }
    }

    pub fn with_code(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code),
            message: message.into(),
            clear_session_cookie: None,
            extra: None,
        }
    }

    pub fn with_extra_field(
        mut self,
        key: impl Into<String>,
        value: impl Into<serde_json::Value>,
    ) -> Self {
        self.extra
            .get_or_insert_with(serde_json::Map::new)
            .insert(key.into(), value.into());
        self
    }

    pub fn clearing_session(mut self, secure: bool) -> Self {
        self.clear_session_cookie = Some(secure);
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut obj = serde_json::Map::new();
        obj.insert("error".to_string(), serde_json::Value::String(self.message));
        if let Some(code) = self.code {
            obj.insert(
                "code".to_string(),
                serde_json::Value::String(code.to_string()),
            );
        }
        if let Some(extra) = self.extra {
            for (k, v) in extra {
                obj.insert(k, v);
            }
        }
        let body = serde_json::Value::Object(obj);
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
    #[serde(default)]
    pub is_bot_owner: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
    #[serde(skip)]
    pub guild_id_u64: Option<u64>,
    #[serde(skip)]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub manageable_guilds_json: Option<String>,
}

impl StaffSession {
    /// Extract the validated, RBAC-checked target Discord guild ID for this request.
    pub fn require_guild_id(&self) -> Result<u64, ApiError> {
        self.guild_id_u64.ok_or_else(|| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "guild_required",
                "No Discord server is selected or configured for this request.",
            )
        })
    }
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
    #[serde(default)]
    pub is_bot_owner: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
    #[serde(skip)]
    pub guild_id_u64: Option<u64>,
    #[serde(skip)]
    pub session_id: Option<String>,
    #[serde(skip)]
    pub manageable_guilds_json: Option<String>,
}

impl MemberSession {
    pub fn require_guild_id(&self) -> Result<u64, ApiError> {
        self.guild_id_u64.ok_or_else(|| {
            ApiError::with_code(
                StatusCode::BAD_REQUEST,
                "guild_required",
                "No Discord server is selected or configured for this request.",
            )
        })
    }
}

/// Constant-time comparison of two secret tokens via SHA-256 digests so comparison timing
/// never reveals token length or prefix matches.
pub fn constant_time_token_eq(provided: &str, expected: &str) -> bool {
    let a = Sha256::digest(provided.as_bytes());
    let b = Sha256::digest(expected.as_bytes());
    crate::db::donations::crypto::constant_time_eq_bytes(&a, &b)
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
