mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::{Body, to_bytes};
use axum::extract::{Form, Path as AxumPath};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    AbortOnDrop, create_signed_member_session_cookie, create_signed_session_cookie,
    resolve_test_admin_url_from, test_pool,
};
use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::AppState;

const GUILD_PRIMARY: u64 = 1_400_000_000_000_000_001;
const GUILD_SECONDARY: u64 = 1_400_000_000_000_000_002;
const GUILD_INVITABLE: u64 = 1_400_000_000_000_000_003;
const MOD_ROLE_ID: u64 = 1_400_000_000_000_000_099;

const STAFF_USER_ID: u64 = 1_400_000_000_000_001_001;
const MEMBER_USER_ID: u64 = 1_400_000_000_000_001_002;
const OWNER_USER_ID: u64 = 1_400_000_000_000_001_003;
const ADMIN_USER_ID: u64 = 1_400_000_000_000_001_004;
const WW_USER_ID: u64 = 1_400_000_000_000_001_005;

fn collect_set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_string))
        .collect()
}

fn find_cookie_pair(set_cookies: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    set_cookies
        .iter()
        .find(|raw| raw.starts_with(&prefix) && !raw.contains("Max-Age=0"))
        .and_then(|raw| raw.split(';').next())
        .map(str::to_string)
}

fn has_clearing_cookie(set_cookies: &[String], name: &str) -> bool {
    let prefix = format!("{name}=");
    set_cookies
        .iter()
        .any(|raw| raw.starts_with(&prefix) && raw.contains("Max-Age=0"))
}

fn extract_state_param(location: &str) -> String {
    let parsed = url::Url::parse(location).expect("valid Discord authorize redirect URL");
    parsed
        .query_pairs()
        .find_map(|(k, v)| (k == "state").then(|| v.into_owned()))
        .expect("authorize redirect must include state query param")
}

async fn start_oauth_login(router: &Router, uri: &str) -> (String, String) {
    let resp = router
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let location = resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let set_cookies = collect_set_cookies(resp.headers());
    let state_cookie = find_cookie_pair(&set_cookies, "wlm_oauth_state")
        .expect("login must issue signed wlm_oauth_state cookie");
    let nonce = extract_state_param(&location);
    (nonce, state_cookie)
}

async fn send_json_req(
    router: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(j) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(j.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

async fn spawn_mock_discord_oauth_server(fail_users_me: Arc<AtomicBool>) -> (String, AbortOnDrop) {
    let router = Router::new()
        .route(
            "/oauth2/token",
            post(|Form(form): Form<HashMap<String, String>>| async move {
                if form.get("client_id").map(String::as_str) != Some("test-client-id")
                    || form.get("client_secret").map(String::as_str) != Some("test-client-secret")
                    || form.get("grant_type").map(String::as_str) != Some("authorization_code")
                    || form.get("redirect_uri").map(String::as_str)
                        != Some("http://localhost:8080/api/auth/callback")
                {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_request" })),
                    );
                }
                match form.get("code").map(String::as_str) {
                    Some("staff-code") => (
                        StatusCode::OK,
                        Json(json!({ "access_token": "tok_staff", "token_type": "Bearer" })),
                    ),
                    Some("member-code") => (
                        StatusCode::OK,
                        Json(json!({ "access_token": "tok_member", "token_type": "Bearer" })),
                    ),
                    _ => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "error": "invalid_grant" })),
                    ),
                }
            }),
        )
        .route(
            "/users/@me",
            get({
                let fail_flag = Arc::clone(&fail_users_me);
                move |headers: HeaderMap| {
                    let flag = Arc::clone(&fail_flag);
                    async move {
                        if flag.load(Ordering::SeqCst) {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "message": "upstream unavailable" })),
                            );
                        }
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        match auth {
                            "Bearer tok_staff" => (
                                StatusCode::OK,
                                Json(json!({
                                    "id": STAFF_USER_ID.to_string(),
                                    "username": "staff_mod",
                                    "global_name": "Staff Mod",
                                    "avatar": "av_staff_hash"
                                })),
                            ),
                            "Bearer tok_member" => (
                                StatusCode::OK,
                                Json(json!({
                                    "id": MEMBER_USER_ID.to_string(),
                                    "username": "regular_member",
                                    "global_name": "Regular Member",
                                    "avatar": null
                                })),
                            ),
                            _ => (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "message": "401: Unauthorized" })),
                            ),
                        }
                    }
                }
            }),
        )
        .route(
            "/users/@me/guilds",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                match auth {
                    "Bearer tok_staff" => (
                        StatusCode::OK,
                        Json(json!([
                            {
                                "id": GUILD_PRIMARY.to_string(),
                                "name": "Primary Learning Guild",
                                "icon": "icon_primary",
                                "owner": false,
                                "permissions": "0"
                            },
                            {
                                "id": GUILD_SECONDARY.to_string(),
                                "name": "Secondary Admin Guild",
                                "icon": null,
                                "owner": false,
                                "permissions": "8"
                            },
                            {
                                "id": GUILD_INVITABLE.to_string(),
                                "name": "Invitable Partner Guild",
                                "icon": null,
                                "owner": false,
                                "permissions": "32"
                            }
                        ])),
                    ),
                    "Bearer tok_member" => (
                        StatusCode::OK,
                        Json(json!([
                            {
                                "id": GUILD_PRIMARY.to_string(),
                                "name": "Primary Learning Guild",
                                "icon": "icon_primary",
                                "owner": false,
                                "permissions": "0"
                            }
                        ])),
                    ),
                    _ => (StatusCode::UNAUTHORIZED, Json(json!([]))),
                }
            }),
        )
        .route(
            "/users/@me/guilds/{guild_id}/member",
            get(
                |AxumPath(guild_id): AxumPath<String>, headers: HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if guild_id == GUILD_PRIMARY.to_string() {
                        match auth {
                            "Bearer tok_staff" => (
                                StatusCode::OK,
                                Json(json!({
                                    "nick": "PrimaryModNick",
                                    "roles": [MOD_ROLE_ID.to_string()]
                                })),
                            ),
                            "Bearer tok_member" => (
                                StatusCode::OK,
                                Json(json!({
                                    "nick": "FriendlyMember",
                                    "roles": []
                                })),
                            ),
                            _ => (StatusCode::UNAUTHORIZED, Json(json!({}))),
                        }
                    } else {
                        (StatusCode::NOT_FOUND, Json(json!({})))
                    }
                },
            ),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let guard = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    }));
    (format!("http://{addr}"), guard)
}

async fn build_oauth_test_state(discord_api_base: &str) -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), GUILD_PRIMARY.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), MOD_ROLE_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), OWNER_USER_ID.to_string());
    env.insert("DISCORD_CLIENT_ID".into(), "test-client-id".into());
    env.insert("DISCORD_CLIENT_SECRET".into(), "test-client-secret".into());
    env.insert(
        "DISCORD_REDIRECT_URI".into(),
        "http://localhost:8080/api/auth/callback".into(),
    );
    env.insert("DISCORD_API_BASE_URL".into(), discord_api_base.to_string());
    env.insert("DASHBOARD_ORIGIN".into(), "http://localhost:5173".into());
    env.insert(
        "SESSION_SECRET".into(),
        "wave4-oauth-test-session-secret-0123456789abcdef0123456789".into(),
    );

    let config = AppConfig::from_map(&env);
    db::guilds::upsert_guild(
        &pool,
        GUILD_PRIMARY,
        "Primary Learning Guild",
        Some("icon_primary"),
        true,
    )
    .await
    .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_PRIMARY)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_SECONDARY, "Secondary Admin Guild", None, true)
        .await
        .unwrap();

    let mut state = AppState::new(pool, config, vec![], CancellationToken::new());
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    state
}

#[tokio::test]
async fn oauth2_end_to_end_staff_login_persists_guild_access_and_issues_signed_cookie() {
    let fail_flag = Arc::new(AtomicBool::new(false));
    let (mock_base, _mock_guard) = spawn_mock_discord_oauth_server(fail_flag).await;
    let state = build_oauth_test_state(&mock_base).await;
    let router = api::build_router(state.clone());

    let (nonce, state_cookie) =
        start_oauth_login(&router, "/api/auth/login?mode=staff&return_to=/flags").await;

    let cb_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/auth/callback?code=staff-code&state={nonce}"))
                .header(header::COOKIE, &state_cookie)
                .header(header::USER_AGENT, "WLM-Wave4-OAuthTest/1.0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cb_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        cb_resp.headers().get(header::LOCATION).unwrap(),
        "http://localhost:5173/flags"
    );

    let set_cookies = collect_set_cookies(cb_resp.headers());
    assert!(
        has_clearing_cookie(&set_cookies, "wlm_oauth_state"),
        "callback must clear one-time wlm_oauth_state cookie"
    );
    let session_cookie = find_cookie_pair(&set_cookies, "wlm_session")
        .expect("successful staff OAuth callback must issue signed wlm_session cookie");

    // Verify `/api/auth/me` reflects primary-guild moderator role, guild nickname, and multi-guild grants.
    let (me_status, me_json) = send_json_req(
        &router,
        Method::GET,
        "/api/auth/me",
        Some(&session_cookie),
        None,
    )
    .await;
    assert_eq!(me_status, StatusCode::OK, "me={me_json}");
    assert_eq!(me_json["user_id"], STAFF_USER_ID.to_string());
    assert_eq!(me_json["username"], "staff_mod");
    assert_eq!(me_json["display_name"], "PrimaryModNick");
    assert_eq!(me_json["capabilities"]["is_moderator"], true);
    assert_eq!(me_json["capabilities"]["is_admin"], false);

    let managed = me_json["managed_guilds"].as_array().unwrap();
    assert_eq!(managed.len(), 2);
    let primary_gid_str = GUILD_PRIMARY.to_string();
    let secondary_gid_str = GUILD_SECONDARY.to_string();
    let g1 = managed
        .iter()
        .find(|g| g["guild_id"].as_str() == Some(primary_gid_str.as_str()))
        .expect("primary guild grant must be returned");
    assert_eq!(g1["capabilities"]["is_moderator"], true);
    assert_eq!(g1["capabilities"]["is_admin"], false);
    let g2 = managed
        .iter()
        .find(|g| g["guild_id"].as_str() == Some(secondary_gid_str.as_str()))
        .expect("secondary guild grant must be returned");
    assert_eq!(g2["capabilities"]["is_admin"], true);
    assert_eq!(g2["capabilities"]["is_moderator"], true);

    // Verify `session_guild_access` rows were persisted in PostgreSQL for both active guilds.
    let access_rows: Vec<(i64, bool, bool, bool)> = sqlx::query_as(
        "SELECT guild_id, is_admin, is_moderator, is_guild_member \
         FROM session_guild_access ORDER BY guild_id ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap();
    assert_eq!(
        access_rows,
        vec![
            (GUILD_PRIMARY as i64, false, true, true),
            (GUILD_SECONDARY as i64, true, true, true),
        ]
    );

    // Verify `/api/auth/guilds` surfaces the non-connected manageable guild for bot invite.
    let (guilds_status, guilds_json) = send_json_req(
        &router,
        Method::GET,
        "/api/auth/guilds",
        Some(&session_cookie),
        None,
    )
    .await;
    assert_eq!(guilds_status, StatusCode::OK);
    let invitable = guilds_json["invitable_guilds"].as_array().unwrap();
    assert_eq!(invitable.len(), 1);
    assert_eq!(invitable[0]["guild_id"], GUILD_INVITABLE.to_string());
}

#[tokio::test]
async fn oauth2_end_to_end_member_login_and_denied_staff_preserves_active_member_cookie() {
    let fail_flag = Arc::new(AtomicBool::new(false));
    let (mock_base, _mock_guard) = spawn_mock_discord_oauth_server(Arc::clone(&fail_flag)).await;
    let state = build_oauth_test_state(&mock_base).await;
    let router = api::build_router(state.clone());

    // 1. Member-mode OAuth2 login succeeds and issues a member-scoped session cookie.
    let (member_nonce, member_state_cookie) =
        start_oauth_login(&router, "/api/auth/login?mode=member&return_to=/privacy").await;
    let member_cb = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/auth/callback?code=member-code&state={member_nonce}"
                ))
                .header(header::COOKIE, &member_state_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_cb.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        member_cb.headers().get(header::LOCATION).unwrap(),
        "http://localhost:5173/privacy"
    );
    let member_set_cookies = collect_set_cookies(member_cb.headers());
    let member_session_cookie = find_cookie_pair(&member_set_cookies, "wlm_session")
        .expect("member OAuth login must issue wlm_session cookie");

    let (m_status, m_json) = send_json_req(
        &router,
        Method::GET,
        "/api/member/me",
        Some(&member_session_cookie),
        None,
    )
    .await;
    assert_eq!(m_status, StatusCode::OK, "member_me={m_json}");
    assert_eq!(m_json["user_id"], MEMBER_USER_ID.to_string());
    assert_eq!(m_json["username"], "regular_member");
    assert_eq!(m_json["is_staff"], false);
    assert_eq!(m_json["is_guild_member"], true);

    // Member-scoped cookie cannot access staff-only endpoints.
    let (ov_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/overview",
        Some(&member_session_cookie),
        None,
    )
    .await;
    assert_eq!(ov_status, StatusCode::FORBIDDEN);

    // 2. Seed a previously issued staff session for the same user, then attempt staff-mode OAuth2
    //    login WHILE carrying the active member cookie:
    //    - Staff login must be denied (`?auth_error=unauthorized`)
    //    - Stale staff sessions for this user must be revoked server-side
    //    - Active member cookie must NOT be cleared and must continue authenticating `/api/member/me`!
    let stale_staff_cookie = create_signed_session_cookie(
        &state,
        "stale-staff-sess-for-demoted-user",
        MEMBER_USER_ID,
        false,
        true,
        false,
    )
    .await;

    let (staff_nonce, staff_state_cookie) =
        start_oauth_login(&router, "/api/auth/login?mode=staff").await;
    let combined_cookies = format!("{staff_state_cookie}; {member_session_cookie}");
    let denied_cb = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/auth/callback?code=member-code&state={staff_nonce}"
                ))
                .header(header::COOKIE, combined_cookies)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied_cb.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        denied_cb.headers().get(header::LOCATION).unwrap(),
        "http://localhost:5173?auth_error=unauthorized"
    );

    let denied_set_cookies = collect_set_cookies(denied_cb.headers());
    assert!(
        has_clearing_cookie(&denied_set_cookies, "wlm_oauth_state"),
        "denied callback must still clear wlm_oauth_state"
    );
    assert!(
        !has_clearing_cookie(&denied_set_cookies, "wlm_session"),
        "denied staff login must preserve active member wlm_session cookie: {denied_set_cookies:?}"
    );

    // Original member cookie still works cleanly!
    let (still_member_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/member/me",
        Some(&member_session_cookie),
        None,
    )
    .await;
    assert_eq!(still_member_status, StatusCode::OK);

    // Stale staff session for the same user was revoked!
    let (revoked_staff_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/overview",
        Some(&stale_staff_cookie),
        None,
    )
    .await;
    assert_eq!(revoked_staff_status, StatusCode::UNAUTHORIZED);

    // 3. Denied staff login WITHOUT an active member cookie DOES clear `wlm_session`.
    let (staff_nonce_2, staff_state_cookie_2) =
        start_oauth_login(&router, "/api/auth/login?mode=staff").await;
    let denied_no_member = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/auth/callback?code=member-code&state={staff_nonce_2}"
                ))
                .header(header::COOKIE, &staff_state_cookie_2)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied_no_member.status(), StatusCode::TEMPORARY_REDIRECT);
    assert!(
        has_clearing_cookie(
            &collect_set_cookies(denied_no_member.headers()),
            "wlm_session"
        ),
        "denied staff login without member session must clear wlm_session"
    );

    // 4. Upstream Discord 5xx during `/users/@me` redirects cleanly to `discord_unavailable`.
    fail_flag.store(true, Ordering::SeqCst);
    let (err_nonce, err_state_cookie) =
        start_oauth_login(&router, "/api/auth/login?mode=member&return_to=/appeals").await;
    let err_cb = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/auth/callback?code=member-code&state={err_nonce}"
                ))
                .header(header::COOKIE, &err_state_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(err_cb.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        err_cb.headers().get(header::LOCATION).unwrap(),
        "http://localhost:5173/appeals?auth_error=discord_unavailable"
    );
}

#[tokio::test]
async fn uncovered_member_privacy_deletes_owner_sessions_census_and_settings_routes() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), GUILD_PRIMARY.to_string());
    env.insert("BOT_OWNER_IDS".into(), OWNER_USER_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave4-routes-test-session-secret-0123456789abcdef0123456789".into(),
    );
    let config = AppConfig::from_map(&env);
    db::guilds::upsert_guild(&pool, GUILD_PRIMARY, "Primary Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_PRIMARY)
        .await
        .unwrap();

    let state = AppState::new(pool, config, vec![], CancellationToken::new());

    // Also verifies Wave 4 `public_id` AtomicU64 fix: two equal-length session IDs for the same
    // user_id must never collide on `idx_sessions_public_id`!
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-owner-aa", OWNER_USER_ID, true, true, true)
            .await;
    let _owner_second_same_len =
        create_signed_session_cookie(&state, "sess-owner-bb", OWNER_USER_ID, true, true, true)
            .await;
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-admin-aa", ADMIN_USER_ID, true, true, true)
            .await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-mod-user", STAFF_USER_ID, false, true, false)
            .await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-ww-guard", WW_USER_ID, false, false, true).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-member-1", MEMBER_USER_ID, true).await;

    let router = api::build_router(state);

    // ── 1. DELETE /api/member/privacy/restrictions/{type} & consents/{type} ──
    let (add_r_status, add_r_json) = send_json_req(
        &router,
        Method::POST,
        "/api/member/privacy/restrictions",
        Some(&member_cookie),
        Some(json!({ "restriction_type": "xp_tracking", "reason": "taking a break" })),
    )
    .await;
    assert_eq!(add_r_status, StatusCode::CREATED, "body={add_r_json}");

    let (lift_r_status, lift_r_json) = send_json_req(
        &router,
        Method::DELETE,
        "/api/member/privacy/restrictions/xp_tracking",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(lift_r_status, StatusCode::OK, "body={lift_r_json}");
    assert_eq!(lift_r_json["lifted"], true);
    assert_eq!(lift_r_json["restriction_type"], "xp_tracking");

    let (lift_again_status, lift_again_json) = send_json_req(
        &router,
        Method::DELETE,
        "/api/member/privacy/restrictions/xp_tracking",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(lift_again_status, StatusCode::OK);
    assert_eq!(lift_again_json["lifted"], false);

    let (grant_c_status, grant_c_json) = send_json_req(
        &router,
        Method::POST,
        "/api/member/privacy/consents",
        Some(&member_cookie),
        Some(json!({ "consent_type": "census_data" })),
    )
    .await;
    assert_eq!(grant_c_status, StatusCode::CREATED, "body={grant_c_json}");

    let (revoke_c_status, revoke_c_json) = send_json_req(
        &router,
        Method::DELETE,
        "/api/member/privacy/consents/census_data",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(revoke_c_status, StatusCode::OK, "body={revoke_c_json}");
    assert_eq!(revoke_c_json["revoked"], true);
    assert_eq!(revoke_c_json["consent_type"], "census_data");

    let (state_status, state_json) = send_json_req(
        &router,
        Method::GET,
        "/api/member/privacy/state",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(state_status, StatusCode::OK);
    // Revoking `census_data` consent also anchors a matching processing restriction so 730-day
    // consent retention never silently lifts a live pause.
    let restrictions = state_json["restrictions"].as_array().unwrap();
    assert_eq!(restrictions.len(), 1);
    assert_eq!(restrictions[0]["restriction_type"], "census_data");
    assert!(state_json["consents"].as_array().unwrap().is_empty());

    // ── 2. /api/owner/sessions RBAC (non-owner 403, owner 200 + global revoke) ──
    let (non_owner_list, _) = send_json_req(
        &router,
        Method::GET,
        "/api/owner/sessions",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(non_owner_list, StatusCode::FORBIDDEN);

    let (non_owner_del, _) = send_json_req(
        &router,
        Method::DELETE,
        &format!("/api/owner/sessions/user/{MEMBER_USER_ID}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(non_owner_del, StatusCode::FORBIDDEN);

    let (owner_list_status, owner_list_json) = send_json_req(
        &router,
        Method::GET,
        "/api/owner/sessions",
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(owner_list_status, StatusCode::OK);
    let listed = owner_list_json["sessions"].as_array().unwrap();
    assert!(
        listed.len() >= 5,
        "owner should see all active sessions globally, got {}",
        listed.len()
    );
    assert!(
        !owner_list_json.to_string().contains("sess-member-1"),
        "owner sessions listing must never expose raw session tokens"
    );

    let (owner_del_status, owner_del_json) = send_json_req(
        &router,
        Method::DELETE,
        &format!("/api/owner/sessions/user/{MEMBER_USER_ID}"),
        Some(&owner_cookie),
        None,
    )
    .await;
    assert_eq!(owner_del_status, StatusCode::OK);
    assert_eq!(owner_del_json["revoked_count"], 1);

    let (revoked_member_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/member/privacy/state",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(revoked_member_status, StatusCode::UNAUTHORIZED);

    // ── 3. /api/onboarding/census settings + category & option CRUD ──
    let (ww_get_census, ww_census_json) = send_json_req(
        &router,
        Method::GET,
        "/api/onboarding/census",
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(ww_get_census, StatusCode::OK, "body={ww_census_json}");

    let (ww_put_settings, _) = send_json_req(
        &router,
        Method::PUT,
        "/api/onboarding/census/settings",
        Some(&ww_cookie),
        Some(json!({
            "enabled": true,
            "prompt_in_welcome_dm": true,
            "intro_text": "Tell us what brings you here!"
        })),
    )
    .await;
    assert_eq!(ww_put_settings, StatusCode::FORBIDDEN);

    let (admin_put_settings, settings_json) = send_json_req(
        &router,
        Method::PUT,
        "/api/onboarding/census/settings",
        Some(&admin_cookie),
        Some(json!({
            "enabled": true,
            "prompt_in_welcome_dm": true,
            "intro_text": "Tell us what brings you here!"
        })),
    )
    .await;
    assert_eq!(admin_put_settings, StatusCode::OK, "body={settings_json}");
    assert_eq!(settings_json["enabled"], true);
    assert_eq!(settings_json["prompt_in_welcome_dm"], true);

    let (create_cat_status, cat_json) = send_json_req(
        &router,
        Method::POST,
        "/api/onboarding/census/categories",
        Some(&admin_cookie),
        Some(json!({
            "name": "Learning Interests",
            "prompt": "What topics do you want to explore?",
            "selection_mode": "multi",
            "max_selections": 3,
            "sort_order": 1,
            "is_enabled": true
        })),
    )
    .await;
    assert_eq!(create_cat_status, StatusCode::CREATED, "body={cat_json}");
    let cat_id = cat_json["id"].as_i64().unwrap();
    assert_eq!(cat_json["name"], "Learning Interests");

    let (upd_cat_status, upd_cat_json) = send_json_req(
        &router,
        Method::PUT,
        &format!("/api/onboarding/census/categories/{cat_id}"),
        Some(&admin_cookie),
        Some(json!({
            "name": "Learning Tracks",
            "prompt": "Pick up to two tracks",
            "selection_mode": "multi",
            "max_selections": 2,
            "sort_order": 2,
            "is_enabled": true
        })),
    )
    .await;
    assert_eq!(upd_cat_status, StatusCode::OK, "body={upd_cat_json}");
    assert_eq!(upd_cat_json["name"], "Learning Tracks");

    let (add_opt_status, opt_json) = send_json_req(
        &router,
        Method::POST,
        &format!("/api/onboarding/census/categories/{cat_id}/options"),
        Some(&admin_cookie),
        Some(json!({
            "label": "Rust & Systems",
            "description": "Low-level and async programming",
            "emoji": null,
            "role_id": null,
            "sort_order": 1
        })),
    )
    .await;
    assert_eq!(add_opt_status, StatusCode::CREATED, "body={opt_json}");
    let opt_id = opt_json["id"].as_i64().unwrap();

    let (upd_opt_status, upd_opt_json) = send_json_req(
        &router,
        Method::PUT,
        &format!("/api/onboarding/census/options/{opt_id}"),
        Some(&admin_cookie),
        Some(json!({
            "label": "Rust & Web Backend",
            "description": "Axum, SQLx, and Discord bots",
            "emoji": null,
            "role_id": null,
            "sort_order": 1
        })),
    )
    .await;
    assert_eq!(upd_opt_status, StatusCode::OK, "body={upd_opt_json}");
    assert_eq!(upd_opt_json["label"], "Rust & Web Backend");

    let (del_opt_status, _) = send_json_req(
        &router,
        Method::DELETE,
        &format!("/api/onboarding/census/options/{opt_id}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(del_opt_status, StatusCode::OK);

    let (del_cat_status, _) = send_json_req(
        &router,
        Method::DELETE,
        &format!("/api/onboarding/census/categories/{cat_id}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(del_cat_status, StatusCode::OK);

    let (del_cat_missing, _) = send_json_req(
        &router,
        Method::DELETE,
        &format!("/api/onboarding/census/categories/{cat_id}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(del_cat_missing, StatusCode::NOT_FOUND);

    // ── 4. /api/admin/privacy/settings (RBAC + GET/PUT + validation) ──
    let (mod_priv_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/admin/privacy/settings",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(mod_priv_status, StatusCode::FORBIDDEN);

    let (get_priv_status, get_priv_json) = send_json_req(
        &router,
        Method::GET,
        "/api/admin/privacy/settings",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(get_priv_status, StatusCode::OK, "body={get_priv_json}");

    let (put_priv_status, put_priv_json) = send_json_req(
        &router,
        Method::PUT,
        "/api/admin/privacy/settings",
        Some(&admin_cookie),
        Some(json!({
            "public_dsr_url": "https://bot.wlmn.org/privacy-request",
            "retention_days": 180,
            "dsr_archive_days": 730
        })),
    )
    .await;
    assert_eq!(put_priv_status, StatusCode::OK, "body={put_priv_json}");
    assert_eq!(
        put_priv_json["public_dsr_url"],
        "https://bot.wlmn.org/privacy-request"
    );
    assert_eq!(put_priv_json["retention_days"], 180);
    assert_eq!(put_priv_json["dsr_archive_days"], 730);

    let (bad_priv_status, _) = send_json_req(
        &router,
        Method::PUT,
        "/api/admin/privacy/settings",
        Some(&admin_cookie),
        Some(json!({
            "public_dsr_url": "javascript:alert(1)",
            "retention_days": 180,
            "dsr_archive_days": 730
        })),
    )
    .await;
    assert_eq!(bad_priv_status, StatusCode::BAD_REQUEST);

    // ── 5. /api/announcements/settings (RBAC + GET/PUT + validation) ──
    let (mod_ann_status, _) = send_json_req(
        &router,
        Method::GET,
        "/api/announcements/settings",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(mod_ann_status, StatusCode::FORBIDDEN);

    let (get_ann_status, get_ann_json) = send_json_req(
        &router,
        Method::GET,
        "/api/announcements/settings",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(get_ann_status, StatusCode::OK, "body={get_ann_json}");

    let (put_ann_status, put_ann_json) = send_json_req(
        &router,
        Method::PUT,
        "/api/announcements/settings",
        Some(&admin_cookie),
        Some(json!({
            "scheduled_announcements_enabled": true,
            "birthday_announcements_enabled": false,
            "birthday_channel_id": null,
            "guild_timezone": "UTC",
            "birthday_announce_hour": 10,
            "birthday_message_template": "Happy birthday, {user}!"
        })),
    )
    .await;
    assert_eq!(put_ann_status, StatusCode::OK, "body={put_ann_json}");
    assert_eq!(
        put_ann_json["settings"]["scheduled_announcements_enabled"],
        true
    );
    assert_eq!(
        put_ann_json["settings"]["birthday_announcements_enabled"],
        false
    );
    assert_eq!(put_ann_json["settings"]["birthday_announce_hour"], 10);

    let (missing_ch_ann_status, _) = send_json_req(
        &router,
        Method::PUT,
        "/api/announcements/settings",
        Some(&admin_cookie),
        Some(json!({
            "scheduled_announcements_enabled": true,
            "birthday_announcements_enabled": true,
            "birthday_channel_id": null,
            "guild_timezone": "UTC",
            "birthday_announce_hour": 10,
            "birthday_message_template": "Happy birthday, {user}!"
        })),
    )
    .await;
    assert_eq!(missing_ch_ann_status, StatusCode::BAD_REQUEST);

    let (bad_ann_status, _) = send_json_req(
        &router,
        Method::PUT,
        "/api/announcements/settings",
        Some(&admin_cookie),
        Some(json!({
            "scheduled_announcements_enabled": true,
            "birthday_announcements_enabled": false,
            "birthday_channel_id": null,
            "guild_timezone": "UTC",
            "birthday_announce_hour": 25,
            "birthday_message_template": "Happy birthday!"
        })),
    )
    .await;
    assert_eq!(bad_ann_status, StatusCode::BAD_REQUEST);
}

#[test]
fn test_harness_refuses_non_local_database_url_when_test_database_url_unset() {
    assert_eq!(
        resolve_test_admin_url_from(
            Some("postgres://wlm:wlm@ci-postgres:5432/wlm_test"),
            Some("postgres://prod:secret@prod.neon.tech/neondb"),
        ),
        "postgres://wlm:wlm@ci-postgres:5432/wlm_test"
    );
    assert_eq!(
        resolve_test_admin_url_from(None, Some("postgres://wlm:wlm@127.0.0.1:5432/wlm_bot")),
        "postgres://wlm:wlm@127.0.0.1:5432/wlm_bot"
    );
    assert_eq!(
        resolve_test_admin_url_from(None, Some("postgres://wlm:wlm@localhost:5432/wlm_bot")),
        "postgres://wlm:wlm@localhost:5432/wlm_bot"
    );
    assert_eq!(
        resolve_test_admin_url_from(None, Some("postgres://wlm:wlm@[::1]:5432/wlm_bot")),
        "postgres://wlm:wlm@[::1]:5432/wlm_bot"
    );

    let remote_res = std::panic::catch_unwind(|| {
        resolve_test_admin_url_from(
            None,
            Some("postgres://user:pass@ep-prod.us-east-2.aws.neon.tech/neondb?sslmode=require"),
        )
    });
    assert!(
        remote_res.is_err(),
        "fallback to non-local DATABASE_URL must panic to protect production/remote DBs"
    );
}
