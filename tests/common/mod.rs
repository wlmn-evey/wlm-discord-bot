use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::http::{StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Cookie;
use chrono::{Duration, Utc};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection, PgConnection, PgPool};

use wlm_discord_bot::api::auth::SESSION_COOKIE_NAME;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::AppState;

static TEST_DB_COUNTER: AtomicU64 = AtomicU64::new(0);

#[allow(dead_code)]
pub async fn test_pool() -> PgPool {
    let admin_url = std::env::var("TEST_DATABASE_URL")
        .or_else(|_| std::env::var("DATABASE_URL"))
        .unwrap_or_else(|_| "postgres://wlm:wlm@127.0.0.1:5432/postgres".to_string());
    let base_opts = PgConnectOptions::from_str(&admin_url)
        .expect("TEST_DATABASE_URL / DATABASE_URL must be a valid PostgreSQL URL");
    let seq = TEST_DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let db_name = format!(
        "wlm_test_{}_{}_{:08x}",
        std::process::id(),
        seq,
        rand::random::<u32>()
    );

    let mut admin_conn = PgConnection::connect_with(&base_opts)
        .await
        .expect("connect to PostgreSQL admin database (set TEST_DATABASE_URL)");
    let create_sql = format!("CREATE DATABASE \"{db_name}\"");
    sqlx::query(sqlx::AssertSqlSafe(create_sql))
        .execute(&mut admin_conn)
        .await
        .expect("create isolated test database");
    let _ = admin_conn.close().await;

    let test_opts = base_opts.database(&db_name);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(test_opts)
        .await
        .expect("connect to isolated test database");
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("run PostgreSQL migrations on test database");
    pool
}

/// Helper: create a persisted server-side staff session and return the signed `Cookie` header value.
#[allow(dead_code)]
pub async fn create_signed_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
) -> String {
    create_signed_scoped_session_cookie(
        state,
        session_id,
        user_id,
        is_admin,
        is_moderator,
        is_welcome_wagon,
        true,
        "staff",
    )
    .await
}

/// Helper: create a persisted server-side member-scoped session and return the signed `Cookie` header value.
#[allow(dead_code)]
pub async fn create_signed_member_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_guild_member: bool,
) -> String {
    create_signed_scoped_session_cookie(
        state,
        session_id,
        user_id,
        false,
        false,
        false,
        is_guild_member,
        "member",
    )
    .await
}

#[allow(dead_code, clippy::too_many_arguments)]
pub async fn create_signed_scoped_session_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    is_admin: bool,
    is_moderator: bool,
    is_welcome_wagon: bool,
    is_guild_member: bool,
    session_scope: &str,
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
            is_guild_member,
            session_scope,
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
