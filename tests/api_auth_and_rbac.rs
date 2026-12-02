mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

#[tokio::test]
async fn api_health_status_and_security_headers() {
    let pool = test_pool().await;
    let config = AppConfig::from_map(&HashMap::new());
    let missing = config.validate();
    let state = AppState::new(pool, config, missing.clone(), CancellationToken::new());
    let router = api::build_router(state);

    let health = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(
        health
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        health.headers().get(header::X_FRAME_OPTIONS).unwrap(),
        "DENY"
    );
    assert_eq!(
        health.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );
    assert!(
        health
            .headers()
            .contains_key(header::CONTENT_SECURITY_POLICY)
    );

    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["logged_in"], false);
    assert!(json.get("last_error").is_none());
    assert_eq!(
        json["missing_config"].as_array().unwrap().len(),
        missing.len()
    );
}

#[tokio::test]
async fn tiered_rbac_and_server_side_session_revocation_are_enforced() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "444444444444".into());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    let config = AppConfig::from_map(&env);
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());

    let flag_id = db::warnings::add_channel_warning(
        &pool,
        guild_id,
        1_382_491_029_384_756_999,
        1_382_491_029_384_756_111,
        "confidential mod flag",
        FlagType::Red,
    )
    .await
    .unwrap();

    let ww_cookie = create_signed_session_cookie(&state, "sess-ww", 1001, false, false, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-mod", 1002, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-admin", 1003, true, true, true).await;

    let router = api::build_router(state);

    // 1. Welcome Wagon volunteer: blocked (403) from flags, mod logs, config, and SAM refresh
    for (method, path) in [
        ("GET", "/api/flags"),
        ("GET", "/api/moderation/logs"),
        ("GET", "/api/config"),
        ("POST", "/api/sam/refresh"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &ww_cookie)
                    .header("x-requested-with", "fetch")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "Welcome Wagon should be 403 on {method} {path}"
        );
    }

    // Overview for Welcome Wagon succeeds but redacts recent_flags
    let ww_overview = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_overview.status(), StatusCode::OK);
    let ww_body = ww_overview.into_body().collect().await.unwrap().to_bytes();
    let ww_json: serde_json::Value = serde_json::from_slice(&ww_body).unwrap();
    assert!(ww_json["recent_flags"].as_array().unwrap().is_empty());

    // 2. Moderator: allowed on /api/flags + resolve, blocked (403) on /api/config
    let mod_flags = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/flags?active_only=true")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_flags.status(), StatusCode::OK);
    let mod_flags_json: serde_json::Value =
        serde_json::from_slice(&mod_flags.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        mod_flags_json["warnings"][0]["guild_id"],
        guild_id.to_string()
    );

    let mod_resolve = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{flag_id}/resolve"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_resolve.status(), StatusCode::OK);

    let mod_cfg = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_cfg.status(), StatusCode::FORBIDDEN);

    // 3. Admin: allowed on /api/config, and logout immediately revokes session server-side
    let admin_cfg = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_cfg.status(), StatusCode::OK);

    let logout_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_resp.status(), StatusCode::NO_CONTENT);

    // Replaying the captured admin cookie after logout MUST fail with 401
    let replayed = router
        .oneshot(
            Request::builder()
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replayed.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn csrf_proxy_bypass_zero_snowflakes_and_oauth_callback_hardening() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "444444444444".into());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
        "true".into(),
    );
    env.insert("DASHBOARD_ORIGIN".into(), "http://localhost:5173".into());
    let config = AppConfig::from_map(&env);
    let state = AppState::new(pool, config, vec![], CancellationToken::new());
    let router = api::build_router(state);

    // 1. CSRF: POST without X-Requested-With is rejected with 403 even under local bypass
    let no_xrw = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/welcome-wagon/graduate/987654321")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_xrw.status(), StatusCode::FORBIDDEN);

    // 2. CSRF: untrusted Origin is rejected with 403
    let bad_origin = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/welcome-wagon/graduate/987654321")
                .header("x-requested-with", "fetch")
                .header(header::ORIGIN, "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // 3. Local bypass rejects reverse-proxy headers and non-loopback Host headers
    let proxied = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header("x-forwarded-for", "203.0.113.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proxied.status(), StatusCode::UNAUTHORIZED);

    let bad_host = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::HOST, "bot.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::UNAUTHORIZED);

    // 4. Zero snowflake in graduate path returns 400 (never panics NonZeroU64!)
    let zero_grad = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/welcome-wagon/graduate/0")
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(zero_grad.status(), StatusCode::BAD_REQUEST);

    // 5. Invalid zero / overflow config snowflakes return 400
    for bad_body in [
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "welcome_wagon_report_channel_id": "0",
            "pronoun_regex": r"\(.+/.+\)"
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "mod_log_channel_id": u64::MAX.to_string(),
            "pronoun_regex": r"\(.+/.+\)"
        }),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/config")
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // 6. Full OAuth2 login -> invalid callback tests state cookie issuance (Max-Age, Path=/) and Path=/ deletion
    env.insert("DISCORD_CLIENT_ID".into(), "client-123".into());
    env.insert("DISCORD_CLIENT_SECRET".into(), "secret-456".into());
    env.insert(
        "DISCORD_REDIRECT_URI".into(),
        "http://localhost:8080/api/auth/callback".into(),
    );
    let oauth_config = AppConfig::from_map(&env);
    let oauth_pool = test_pool().await;
    let oauth_state = AppState::new(oauth_pool, oauth_config, vec![], CancellationToken::new());
    let oauth_router = api::build_router(oauth_state);

    let login_resp = oauth_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/login")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::TEMPORARY_REDIRECT);
    let issued_set_cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(issued_set_cookie.contains("wlm_oauth_state="));
    assert!(issued_set_cookie.contains("Path=/"));
    assert!(issued_set_cookie.contains("HttpOnly"));
    assert!(issued_set_cookie.contains("Max-Age=600"));
    let cookie_pair = issued_set_cookie.split(';').next().unwrap().to_string();

    let bad_oauth = oauth_router
        .oneshot(
            Request::builder()
                .uri("/api/auth/callback?code=fake&state=wrong")
                .header(header::COOKIE, cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_oauth.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        bad_oauth.headers().get(header::LOCATION).unwrap(),
        "http://localhost:5173?auth_error=oauth_failed"
    );
    let clear_cookie = bad_oauth
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(clear_cookie.contains("wlm_oauth_state="));
    assert!(clear_cookie.contains("Path=/"));
    assert!(clear_cookie.contains("Max-Age=0"));
}

#[tokio::test]
async fn session_updates_pruning_and_unconditional_logout_cookie_clear() {
    let pool = test_pool().await;
    let now = Utc::now();

    db::sessions::create_session(
        &pool,
        &NewSession {
            id: "sess-active",
            public_id: "pub-active",
            user_id: 2001,
            username: "staffer",
            display_name: "Staffer",
            avatar_url: None,
            is_admin: false,
            is_moderator: true,
            is_welcome_wagon: false,
            is_guild_member: true,
            session_scope: "staff",
            user_agent: Some("test-browser"),
            expires_at: now + Duration::hours(2),
        },
    )
    .await
    .unwrap();

    db::sessions::create_session(
        &pool,
        &NewSession {
            id: "sess-expired",
            public_id: "pub-expired",
            user_id: 2002,
            username: "old",
            display_name: "Old",
            avatar_url: None,
            is_admin: false,
            is_moderator: true,
            is_welcome_wagon: false,
            is_guild_member: true,
            session_scope: "staff",
            user_agent: None,
            expires_at: now - Duration::minutes(5),
        },
    )
    .await
    .unwrap();

    db::sessions::create_session(
        &pool,
        &NewSession {
            id: "sess-revoked",
            public_id: "pub-revoked",
            user_id: 2003,
            username: "revoked",
            display_name: "Revoked",
            avatar_url: None,
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
            is_guild_member: true,
            session_scope: "staff",
            user_agent: None,
            expires_at: now + Duration::hours(2),
        },
    )
    .await
    .unwrap();
    db::sessions::revoke_session(&pool, "sess-revoked")
        .await
        .unwrap();

    db::sessions::update_user_session_capabilities(&pool, 2001, true, true, true, true)
        .await
        .unwrap();
    let updated = db::sessions::get_active_session(&pool, "sess-active")
        .await
        .unwrap()
        .expect("active session should exist");
    assert!(updated.is_admin && updated.is_moderator && updated.is_welcome_wagon);

    let pruned = db::sessions::prune_stale_sessions(&pool).await.unwrap();
    assert_eq!(pruned, 2);
    assert!(
        db::sessions::get_active_session(&pool, "sess-active")
            .await
            .unwrap()
            .is_some()
    );

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "another-secret-with-more-than-32-characters-for-testing".into(),
    );
    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    let logout_garbage = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header("x-requested-with", "fetch")
                .header(header::COOKIE, "wlm_session=tampered-or-old-key-cookie")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_garbage.status(), StatusCode::NO_CONTENT);
    let set_cookie = logout_garbage
        .headers()
        .get(header::SET_COOKIE)
        .expect("logout must unconditionally emit Set-Cookie removal")
        .to_str()
        .unwrap();
    assert!(set_cookie.contains("wlm_session="));
    assert!(set_cookie.contains("Path=/"));
    assert!(set_cookie.contains("Max-Age=0"));
}

#[tokio::test]
async fn spa_fallback_receives_security_headers_and_csp() {
    let tmp = std::env::temp_dir().join(format!("wlm-spa-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
        tmp.join("index.html"),
        "<!doctype html><html><body><div id=\"root\"></div></body></html>",
    )
    .unwrap();

    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert(
        "STATIC_FRONTEND_DIR".into(),
        tmp.to_string_lossy().into_owned(),
    );
    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    let resp = router
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&tmp);

    assert_eq!(resp.status(), StatusCode::OK);
    let csp = resp
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .expect("SPA fallback must receive Content-Security-Policy header")
        .to_str()
        .unwrap();
    assert!(csp.contains("script-src 'self'"));
    assert_eq!(resp.headers().get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    assert_eq!(
        resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
}
