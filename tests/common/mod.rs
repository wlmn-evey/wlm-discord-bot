use axum::http::{StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Cookie;
use chrono::{Duration, Utc};

use wlm_discord_bot::api::auth::SESSION_COOKIE_NAME;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::AppState;

#[allow(dead_code)]
pub async fn test_pool() -> sqlx::SqlitePool {
    db::init_pool("sqlite::memory:")
        .await
        .expect("in-memory sqlite pool should initialize")
}

/// Helper: create a persisted server-side session and return the signed `Cookie` header value.
#[allow(dead_code)]
pub async fn create_signed_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
) -> String {
    let public_id = format!("pub-slot-{user_id}-{}", session_id.len());
    db::sessions::create_session(
        &state.pool,
        &NewSession {
            id: session_id,
            public_id: &public_id,
            user_id,
            username: "tester",
            display_name: "Tester",
            avatar_url: None,
            is_admin,
            is_moderator,
            is_welcome_wagon,
            user_agent: Some("test-agent"),
            expires_at: Utc::now() + Duration::days(1),
        },
    )
    .await
    .unwrap();

    let jar = SignedCookieJar::new(state.cookie_key.clone())
        .add(Cookie::new(SESSION_COOKIE_NAME, session_id.to_string()));
    let resp = axum::response::IntoResponse::into_response((jar, StatusCode::OK));
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}
