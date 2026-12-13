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

use common::{
    create_signed_member_session_cookie, create_signed_scoped_session_cookie,
    create_signed_session_cookie, test_pool,
};

#[tokio::test]
async fn api_health_status_and_security_headers() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "status-test-secret-with-more-than-32-characters-for-tests".into(),
    );
    let config = AppConfig::from_map(&env);
    let missing = config.validate();
    let state = AppState::new(pool, config, missing.clone(), CancellationToken::new());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-status-admin", 9001, true, true, true).await;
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
    let csp = health
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .expect("CSP header must be present")
        .to_str()
        .unwrap();
    assert!(csp.contains("base-uri 'self'"));
    assert!(csp.contains("form-action 'self'"));
    assert!(csp.contains("object-src 'none'"));

    // Unauthenticated /api/status must omit missing_config details (no config disclosure).
    let response = router
        .clone()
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
    assert!(
        json["missing_config"].as_array().unwrap().is_empty(),
        "unauthenticated /api/status must omit missing_config details"
    );

    // Authenticated staff /api/status still receives full missing_config details.
    let staff_response = router
        .oneshot(
            Request::builder()
                .uri("/api/status")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(staff_response.status(), StatusCode::OK);
    let staff_body = staff_response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes();
    let staff_json: serde_json::Value = serde_json::from_slice(&staff_body).unwrap();
    assert_eq!(
        staff_json["missing_config"].as_array().unwrap().len(),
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

    let hash = db::sessions::hash_session_token("sess-active");
    db::sessions::upsert_session_guild_access(&pool, &hash, 321, false, true, false, true)
        .await
        .unwrap();
    let tuple_id =
        || {
            sqlx::query_scalar::<_, String>(
        "SELECT ctid::text FROM session_guild_access WHERE session_id = $1 AND guild_id = 321"
    ).bind(&hash).fetch_one(&pool)
        };
    let original = tuple_id().await.unwrap();
    db::sessions::upsert_session_guild_access(&pool, &hash, 321, false, true, false, true)
        .await
        .unwrap();
    assert_eq!(tuple_id().await.unwrap(), original);
    db::sessions::upsert_session_guild_access(&pool, &hash, 321, false, false, false, true)
        .await
        .unwrap();
    assert_ne!(tuple_id().await.unwrap(), original);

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

#[tokio::test]
async fn cors_csrf_tier_isolation_hashed_sessions_member_scope_hsts_and_oauth_return_to() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "tier-isolation-secret-with-more-than-32-characters-for-tests".into(),
    );
    env.insert("DASHBOARD_ORIGIN".into(), "https://dash.example.com".into());
    env.insert(
        "PUBLIC_API_ORIGINS".into(),
        "https://public.example.com".into(),
    );
    env.insert("DISCORD_CLIENT_ID".into(), "client-123".into());
    env.insert("DISCORD_CLIENT_SECRET".into(), "secret-456".into());
    env.insert(
        "DISCORD_REDIRECT_URI".into(),
        "https://bot.example.com/api/auth/callback".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let raw_admin_token = "raw-admin-bearer-token-never-stored-plaintext";
    let admin_cookie =
        create_signed_session_cookie(&state, raw_admin_token, 4001, true, true, true).await;
    // Member-scoped session even with elevated flags MUST be rejected by StaffAuth.
    let member_with_flags_cookie = create_signed_scoped_session_cookie(
        &state,
        "member-scoped-even-with-flags",
        4002,
        true,
        true,
        true,
        true,
        "member",
    )
    .await;
    let regular_member_cookie =
        create_signed_member_session_cookie(&state, "regular-member-session", 4003, true).await;
    let _second_member_cookie =
        create_signed_member_session_cookie(&state, "regular-member-session-2", 4003, true).await;

    // 1. Session tokens are hashed with SHA-256 before persistence (raw bearer never stored).
    let (stored_id,): (String,) =
        sqlx::query_as("SELECT id FROM sessions WHERE user_id = $1 LIMIT 1")
            .bind(4001i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(stored_id, raw_admin_token);
    assert_eq!(stored_id, db::sessions::hash_session_token(raw_admin_token));

    let router = api::build_router(state);

    // 2. HTTPS redirect URI emits HSTS header.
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
    assert_eq!(
        health
            .headers()
            .get(header::STRICT_TRANSPORT_SECURITY)
            .expect("HSTS header must be emitted when DISCORD_REDIRECT_URI is https://"),
        "max-age=31536000; includeSubDomains"
    );

    // 3. CORS/CSRF Tier Isolation: PUBLIC_API_ORIGINS allowed on /api/public/*, blocked on staff routes.
    let pub_cors = router
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/public/privacy/policy")
                .header(header::ORIGIN, "https://public.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        pub_cors
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://public.example.com")
    );

    let staff_cors_blocked = router
        .clone()
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/config")
                .header(header::ORIGIN, "https://public.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "PUT")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(
        staff_cors_blocked
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://public.example.com"),
        "PUBLIC_API_ORIGINS must NOT receive CORS allowance on staff/admin routes"
    );

    let staff_csrf_blocked = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::ORIGIN, "https://public.example.com")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"pattern":"\\(.+/.+\\)"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        staff_csrf_blocked.status(),
        StatusCode::FORBIDDEN,
        "PUBLIC_API_ORIGINS must be blocked by CSRF check on staff routes"
    );

    let staff_dash_origin_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::ORIGIN, "https://dash.example.com")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"pattern":"\\(.+/.+\\)"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(staff_dash_origin_ok.status(), StatusCode::OK);

    // 4. StaffAuth enforces session_scope == "staff".
    let member_scope_on_staff = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &member_with_flags_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_scope_on_staff.status(), StatusCode::FORBIDDEN);

    // 5. Regular members can list, revoke individual sessions, and logout-all via MemberAuth.
    let list_sess = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/sessions")
                .header(header::COOKIE, &regular_member_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_sess.status(), StatusCode::OK);
    let sess_json: serde_json::Value =
        serde_json::from_slice(&list_sess.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let sessions = sess_json["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let current_count = sessions
        .iter()
        .filter(|s| s["is_current"] == serde_json::json!(true))
        .count();
    assert_eq!(current_count, 1);

    let logout_all = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout-all")
                .header(header::COOKIE, &regular_member_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_all.status(), StatusCode::OK);
    let logout_all_json: serde_json::Value =
        serde_json::from_slice(&logout_all.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(logout_all_json["revoked_count"], 2);

    // 6. Member-mode OAuth cancellation redirects back to validated return_to instead of staff login.
    let member_login = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/login?mode=member&return_to=/privacy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_login.status(), StatusCode::TEMPORARY_REDIRECT);
    let state_cookie = member_login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let cancelled = router
        .oneshot(
            Request::builder()
                .uri("/api/auth/callback?error=access_denied")
                .header(header::COOKIE, state_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cancelled.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        cancelled.headers().get(header::LOCATION).unwrap(),
        "https://dash.example.com/privacy?auth_error=cancelled"
    );
}
