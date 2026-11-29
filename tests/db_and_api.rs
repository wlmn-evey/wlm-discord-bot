use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum_extra::extract::SignedCookieJar;
use axum_extra::extract::cookie::Cookie;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::api::auth::SESSION_COOKIE_NAME;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sam::UpsertSamReport;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::tomato::{
    CoinTransferResult, DailyClaimResult, LootboxPurchaseResult, TomatoStatField,
};
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::AppState;

async fn test_pool() -> sqlx::SqlitePool {
    db::init_pool("sqlite::memory:")
        .await
        .expect("in-memory sqlite pool should initialize")
}

/// Helper: create a persisted server-side session and return the signed `Cookie` header value.
async fn create_signed_session_cookie(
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

#[tokio::test]
async fn activity_counter_persists_increments() {
    let pool = test_pool().await;

    assert_eq!(db::activity::get_message_count(&pool, 42).await.unwrap(), 0);
    assert_eq!(
        db::activity::increment_message_count(&pool, 42)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        db::activity::increment_message_count(&pool, 42)
            .await
            .unwrap(),
        2
    );
    assert_eq!(db::activity::get_message_count(&pool, 42).await.unwrap(), 2);

    let all = db::activity::get_all_message_counts(&pool).await.unwrap();
    assert_eq!(all.get(&42), Some(&2));
}

#[tokio::test]
async fn graduation_queue_persists_until_explicitly_removed() {
    let pool = test_pool().await;

    assert!(
        db::graduations::enqueue_graduation(&pool, 1001, Some(9001))
            .await
            .unwrap()
    );
    assert!(
        !db::graduations::enqueue_graduation(&pool, 1001, Some(9001))
            .await
            .unwrap()
    );
    assert!(
        db::graduations::enqueue_graduation(&pool, 1002, None)
            .await
            .unwrap()
    );

    let pending = db::graduations::list_pending_graduations(&pool)
        .await
        .unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].user_id, 1001);
    assert_eq!(pending[0].requested_by, Some(9001));

    // Listing does not delete; explicit removal removes only the completed entry.
    db::graduations::remove_from_queue(&pool, 1001)
        .await
        .unwrap();
    let remaining = db::graduations::list_pending_graduations(&pool)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].user_id, 1002);
}

#[tokio::test]
async fn tomato_starter_daily_lootbox_and_inventory_are_atomic_and_persistent() {
    let pool = test_pool().await;
    let uid = 777;

    assert!(
        db::tomato::claim_starter_tomatoes(&pool, uid)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::claim_starter_tomatoes(&pool, uid)
            .await
            .unwrap()
    );

    let stats = db::tomato::get_or_create_stats(&pool, uid).await.unwrap();
    assert!(stats.claimed_starter);

    let inv = db::tomato::get_inventory(&pool, uid).await.unwrap();
    assert_eq!(inv.len(), 1);
    assert_eq!(inv[0].item_name, "Regular Tomato");
    assert_eq!(inv[0].quantity, 5);

    let now = Utc::now();
    assert_eq!(
        db::tomato::process_daily_claim(&pool, uid, 120, now)
            .await
            .unwrap(),
        DailyClaimResult::Claimed {
            reward: 120,
            new_balance: 120
        }
    );

    let cooldown = db::tomato::process_daily_claim(&pool, uid, 120, now + Duration::hours(2))
        .await
        .unwrap();
    assert!(matches!(
        cooldown,
        DailyClaimResult::OnCooldown { hours: 20, .. }
    ));

    assert_eq!(
        db::tomato::purchase_lootbox(&pool, uid, 100, "Golden Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::Purchased { new_balance: 20 }
    );
    assert_eq!(
        db::tomato::purchase_lootbox(&pool, uid, 100, "Rotten Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::InsufficientFunds {
            current_balance: 20
        }
    );
    // Rejects non-positive cost
    assert!(
        db::tomato::purchase_lootbox(&pool, uid, -10, "Golden Tomato")
            .await
            .is_err()
    );

    assert!(
        db::tomato::remove_from_inventory(&pool, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::remove_from_inventory(&pool, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );

    db::tomato::increment_stat(&pool, uid, TomatoStatField::TomatoesThrown, 3)
        .await
        .unwrap();
    let board = db::tomato::get_leaderboard(&pool, TomatoStatField::TomatoesThrown, 10)
        .await
        .unwrap();
    assert_eq!(board.len(), 1);
    assert_eq!(board[0].tomatoes_thrown, 3);
}

#[tokio::test]
async fn tomato_coin_transfer_rejects_negative_self_and_overdraft() {
    let pool = test_pool().await;
    db::tomato::increment_stat(&pool, 10, TomatoStatField::Coins, 100)
        .await
        .unwrap();

    // Negative or self transfers are rejected without altering balances
    assert!(matches!(
        db::tomato::transfer_coins(&pool, 10, 20, -50)
            .await
            .unwrap(),
        CoinTransferResult::InsufficientFunds {
            sender_balance: 100
        }
    ));
    assert!(matches!(
        db::tomato::transfer_coins(&pool, 10, 10, 10).await.unwrap(),
        CoinTransferResult::InsufficientFunds {
            sender_balance: 100
        }
    ));

    assert_eq!(
        db::tomato::transfer_coins(&pool, 10, 20, 40).await.unwrap(),
        CoinTransferResult::Transferred {
            sender_balance: 60,
            recipient_balance: 40,
        }
    );
    assert_eq!(
        db::tomato::transfer_coins(&pool, 10, 20, 99).await.unwrap(),
        CoinTransferResult::InsufficientFunds { sender_balance: 60 }
    );

    let summary = db::tomato::get_economy_summary(&pool).await.unwrap();
    assert_eq!(summary.total_players, 2);
    assert_eq!(summary.total_coins, 100);
}

#[tokio::test]
async fn tomato_activity_milestones_persist_in_database() {
    let pool = test_pool().await;
    let uid = 888;

    let first = db::tomato::record_activity_message(&pool, uid, 2)
        .await
        .unwrap();
    assert_eq!(first.message_count, 1);
    assert!(!first.reached_milestone);

    let second = db::tomato::record_activity_message(&pool, uid, 2)
        .await
        .unwrap();
    assert_eq!(second.message_count, 2);
    assert!(!second.reached_milestone);

    let third = db::tomato::record_activity_message(&pool, uid, 5)
        .await
        .unwrap();
    assert_eq!(third.message_count, 3);
    assert!(third.reached_milestone);

    let stats = db::tomato::get_or_create_stats(&pool, uid).await.unwrap();
    assert_eq!(stats.next_milestone, Some(8));
}

#[tokio::test]
async fn levels_xp_cooldown_leveling_notes_and_readonly_rank() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289;
    let now = Utc::now();

    // Unranked user returns None and does NOT insert a row
    assert_eq!(
        db::levels::get_user_rank(&pool, 999, guild_id)
            .await
            .unwrap(),
        None
    );
    assert!(
        db::levels::get_user(&pool, 999, guild_id)
            .await
            .unwrap()
            .is_none()
    );

    let first = db::levels::award_message_xp(&pool, 101, guild_id, 100, now)
        .await
        .unwrap();
    assert!(first.awarded);
    assert!(!first.leveled_up());
    assert_eq!(first.new_level, 1);

    let throttled =
        db::levels::award_message_xp(&pool, 101, guild_id, 100, now + Duration::seconds(20))
            .await
            .unwrap();
    assert!(!throttled.awarded);
    assert_eq!(throttled.total_xp, 100);

    let leveled =
        db::levels::award_message_xp(&pool, 101, guild_id, 60, now + Duration::seconds(65))
            .await
            .unwrap();
    assert!(leveled.awarded);
    assert!(leveled.leveled_up());
    assert_eq!(leveled.new_level, 2);

    db::levels::award_message_xp(&pool, 102, guild_id, 50, now)
        .await
        .unwrap();
    assert_eq!(
        db::levels::get_user_rank(&pool, 101, guild_id)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        db::levels::get_user_rank(&pool, 102, guild_id)
            .await
            .unwrap(),
        Some(2)
    );

    db::levels::set_user_approved(&pool, 101, guild_id, true)
        .await
        .unwrap();
    db::levels::append_user_note(&pool, 101, guild_id, "mod_evey", "Super helpful in #help")
        .await
        .unwrap();
    let profile = db::levels::get_user(&pool, 101, guild_id)
        .await
        .unwrap()
        .unwrap();
    assert!(profile.is_approved);
    assert!(profile.notes.contains("Super helpful in #help"));
}

#[tokio::test]
async fn warnings_sam_reports_and_guild_settings_persist() {
    let pool = test_pool().await;
    let guild_id = 100;
    let channel_id = 200;

    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "heated debate",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "tos violation",
        FlagType::Red,
    )
    .await
    .unwrap();

    let count = db::warnings::count_channel_warnings_since(
        &pool,
        guild_id,
        channel_id,
        Utc::now() - Duration::days(14),
    )
    .await
    .unwrap();
    assert_eq!(count, 2);

    db::sam::upsert_report(
        &pool,
        &UpsertSamReport {
            channel_id,
            guild_id,
            channel_name: "general-chat".into(),
            category_name: "Community".into(),
            has_topic: true,
            has_pinned_messages: true,
            naming_convention_ok: true,
            permissions_ok: true,
            last_message_at: Some(Utc::now().to_rfc3339()),
            message_count_14d: 85,
            is_underutilized: false,
            moderation_actions_14d: 2,
            health_score: 80,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();

    let reports = db::sam::list_reports(&pool, guild_id).await.unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].health_score, 80);

    let updated = db::settings::upsert_guild_settings(
        &pool,
        guild_id,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(75),
            welcome_wagon_report_channel_id: Some(999),
            pronoun_regex: Some(r"\(.+/.+\)".into()),
            gsheet_spreadsheet_id: None,
            gsheet_worksheet_name: Some("Channel Scores".into()),
            mod_log_channel_id: Some(888),
            level_up_channel_id: Some(777),
            level_up_announcements: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.welcome_graduation_threshold, Some(75));
    assert_eq!(updated.mod_log_channel_id, Some(888));
    assert!(!updated.level_up_announcements);
}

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

    // 5. Invalid zero / overflow / path-injection config values return 400
    for bad_body in [
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "welcome_wagon_report_channel_id": "0",
            "pronoun_regex": r"\(.+/.+\)",
            "gsheet_spreadsheet_id": null,
            "gsheet_worksheet_name": "Scores"
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "welcome_wagon_report_channel_id": null,
            "pronoun_regex": r"\(.+/.+\)",
            "gsheet_spreadsheet_id": "../etc/passwd",
            "gsheet_worksheet_name": "Scores"
        }),
        serde_json::json!({
            "welcome_graduation_threshold": 50,
            "mod_log_channel_id": u64::MAX.to_string(),
            "pronoun_regex": r"\(.+/.+\)",
            "gsheet_spreadsheet_id": null,
            "gsheet_worksheet_name": "Scores"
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

    // Active session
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
            user_agent: Some("test-browser"),
            expires_at: now + Duration::hours(2),
        },
    )
    .await
    .unwrap();

    // Expired session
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
            user_agent: None,
            expires_at: now - Duration::minutes(5),
        },
    )
    .await
    .unwrap();

    // Revoked session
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
            user_agent: None,
            expires_at: now + Duration::hours(2),
        },
    )
    .await
    .unwrap();
    db::sessions::revoke_session(&pool, "sess-revoked")
        .await
        .unwrap();

    // Update capabilities across all active sessions for this user
    db::sessions::update_user_session_capabilities(&pool, 2001, true, true, true)
        .await
        .unwrap();
    let updated = db::sessions::get_active_session(&pool, "sess-active")
        .await
        .unwrap()
        .expect("active session should exist");
    assert!(updated.is_admin && updated.is_moderator && updated.is_welcome_wagon);

    // Prune stale removes expired + revoked but keeps active
    let pruned = db::sessions::prune_stale_sessions(&pool).await.unwrap();
    assert_eq!(pruned, 2);
    assert!(
        db::sessions::get_active_session(&pool, "sess-active")
            .await
            .unwrap()
            .is_some()
    );

    // Logout clears cookie even when client sends a garbage/rotated session cookie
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
async fn round2_hardening_worksheet_cap_https_origin_normalize_reason_and_bad_queue_row() {
    use wlm_discord_bot::serde_snowflake::normalize_reason;

    // 1. normalize_reason trims, falls back on whitespace-only, and safely truncates multibyte UTF-8
    assert_eq!(normalize_reason("   \t\n  ", 450), "No reason provided");
    assert_eq!(
        normalize_reason("  spamming links  ", 450),
        "spamming links"
    );
    let long_emoji = "🍅".repeat(500);
    let truncated = normalize_reason(&long_emoji, 450);
    assert_eq!(truncated.chars().count(), 450);
    assert!(truncated.ends_with("..."));

    // 2. Graduation queue removes corrupted negative user_id rows directly
    let pool = test_pool().await;
    sqlx::query("INSERT INTO graduation_queue (user_id) VALUES (-42)")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        db::graduations::list_pending_graduations(&pool)
            .await
            .unwrap()
            .len(),
        1
    );
    db::graduations::remove_from_queue(&pool, -42)
        .await
        .unwrap();
    assert!(
        db::graduations::list_pending_graduations(&pool)
            .await
            .unwrap()
            .is_empty()
    );

    // 3. Config rejects >100-char worksheet names & HTTPS redirect rejects plain-HTTP same-host Origin
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), "1382491029384756289".into());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
        "true".into(),
    );
    env.insert("DASHBOARD_ORIGIN".into(), "https://dash.example.com".into());
    env.insert(
        "DISCORD_REDIRECT_URI".into(),
        "https://bot.example.com/api/auth/callback".into(),
    );
    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    let overlong_ws = serde_json::json!({
        "welcome_graduation_threshold": 50,
        "pronoun_regex": r"\(.+/.+\)",
        "gsheet_worksheet_name": "W".repeat(101)
    });
    let ws_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(overlong_ws.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ws_resp.status(), StatusCode::BAD_REQUEST);

    let http_downgrade = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header("x-requested-with", "fetch")
                .header(header::HOST, "bot.example.com")
                .header(header::ORIGIN, "http://bot.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(http_downgrade.status(), StatusCode::FORBIDDEN);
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
async fn migration_0004_notes_jobs_bulk_lootbox_and_online_backup() {
    let pool = test_pool().await;
    let guild_id = 555_000_111_222u64;
    let user_id = 777_000_111_222u64;

    // 1. Member notes CRUD
    let n1 = db::notes::add_note(&pool, guild_id, user_id, 9001, "ModA", "Friendly newcomer")
        .await
        .unwrap();
    let n2 = db::notes::add_note(&pool, guild_id, user_id, 9002, "ModB", "Helped in #support")
        .await
        .unwrap();
    assert_eq!(
        db::notes::count_notes(&pool, guild_id, user_id)
            .await
            .unwrap(),
        2
    );
    let listed = db::notes::list_notes(&pool, guild_id, user_id, 10, 0)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, n2.id);
    assert_eq!(
        db::notes::get_note_by_id(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .unwrap()
            .content,
        "Friendly newcomer"
    );
    assert!(
        db::notes::delete_note(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::notes::delete_note(&pool, guild_id, n1.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db::notes::count_notes(&pool, guild_id, user_id)
            .await
            .unwrap(),
        1
    );

    // 2. Persistent scheduled job runs
    assert!(
        db::jobs::is_due(&pool, "daily_sam", Duration::hours(24))
            .await
            .unwrap()
    );
    db::jobs::record_run(&pool, "daily_sam").await.unwrap();
    assert!(
        db::jobs::get_last_run(&pool, "daily_sam")
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        !db::jobs::is_due(&pool, "daily_sam", Duration::hours(24))
            .await
            .unwrap()
    );

    // 3. Prior onboarding history check
    assert!(
        !db::moderation::has_prior_onboarding_history(&pool, guild_id, user_id)
            .await
            .unwrap()
    );
    db::moderation::record_action(
        &pool,
        guild_id,
        "approve",
        Some(user_id),
        None,
        9001,
        "Approved via waiting room",
    )
    .await
    .unwrap();
    assert!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, user_id)
            .await
            .unwrap()
    );

    // 4. Bulk lootbox purchase atomicity + pagination
    db::tomato::increment_stat(&pool, user_id, TomatoStatField::Coins, 250)
        .await
        .unwrap();
    let failed_bulk = db::tomato::purchase_lootboxes_bulk(
        &pool,
        user_id,
        300,
        &[("Regular Tomato", 2), ("Golden Tomato", 1)],
    )
    .await
    .unwrap();
    assert_eq!(
        failed_bulk,
        LootboxPurchaseResult::InsufficientFunds {
            current_balance: 250
        }
    );
    assert!(
        db::tomato::get_inventory(&pool, user_id)
            .await
            .unwrap()
            .is_empty()
    );

    let ok_bulk = db::tomato::purchase_lootboxes_bulk(
        &pool,
        user_id,
        200,
        &[("Regular Tomato", 1), ("Golden Tomato", 1)],
    )
    .await
    .unwrap();
    assert_eq!(
        ok_bulk,
        LootboxPurchaseResult::Purchased { new_balance: 50 }
    );
    assert_eq!(
        db::tomato::count_leaderboard_players(&pool, TomatoStatField::Coins)
            .await
            .unwrap(),
        1
    );

    // 5. Online SQLite VACUUM INTO backup (uses a real WAL file-backed DB, since
    // sqlx opens sqlite::memory: with SQLITE_OPEN_MEMORY which makes VACUUM INTO in-memory)
    let file_db_path = std::env::temp_dir().join(format!(
        "wlm-test-src-{}-{:x}.db",
        std::process::id(),
        rand::random::<u32>()
    ));
    let file_pool = db::init_pool(&format!("sqlite://{}", file_db_path.display()))
        .await
        .unwrap();
    db::notes::add_note(
        &file_pool,
        guild_id,
        user_id,
        9001,
        "ModA",
        "Persisted note",
    )
    .await
    .unwrap();
    let backup_path = std::env::temp_dir().join(format!(
        "wlm-test-backup-{}-{:x}.db",
        std::process::id(),
        rand::random::<u32>()
    ));
    db::create_online_backup(&file_pool, &backup_path)
        .await
        .unwrap();
    let raw = std::fs::read(&backup_path).unwrap();
    file_pool.close().await;
    let _ = std::fs::remove_file(&backup_path);
    let _ = std::fs::remove_file(&file_db_path);
    let _ = std::fs::remove_file(format!("{}-wal", file_db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", file_db_path.display()));
    assert!(raw.starts_with(b"SQLite format 3\0"));
}

#[tokio::test]
async fn config_cleared_fields_prevent_env_snapback_and_regex_tester_works() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "WELCOME_WAGON_REPORT_CHANNEL_ID".into(),
        "111222333444".into(),
    );
    env.insert("MOD_LOG_CHANNEL_ID".into(), "222333444555".into());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), "333444555666".into());
    env.insert(
        "GSHEET_SPREADSHEET_ID".into(),
        "1AbCdEfGhIjKlMnOpQrStUvWxYz".into(),
    );
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-cfg-admin", 3001, true, true, true).await;
    let router = api::build_router(state);

    // Initial GET reflects .env defaults
    let initial = router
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
    assert_eq!(initial.status(), StatusCode::OK);
    let initial_json: serde_json::Value =
        serde_json::from_slice(&initial.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(initial_json["mod_log_channel_id"], "222333444555");
    assert_eq!(
        initial_json["gsheet_spreadsheet_id"],
        "1AbCdEfGhIjKlMnOpQrStUvWxYz"
    );

    // Partial PUT omitting `flag_alert_channel_id` & `gsheet_spreadsheet_id` MUST preserve
    // their `.env` fallbacks instead of wiping them into `cleared_fields`!
    let partial_body = serde_json::json!({
        "welcome_graduation_threshold": 55,
        "pronoun_regex": r"\([^()]*\/[^()]*\)",
        "gsheet_worksheet_name": "Health Scores",
        "level_up_announcements": true
    });
    let partial_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(partial_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(partial_resp.status(), StatusCode::OK);
    let partial_json: serde_json::Value =
        serde_json::from_slice(&partial_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(partial_json["welcome_graduation_threshold"], 55);
    assert_eq!(partial_json["flag_alert_channel_id"], "333444555666");
    assert_eq!(partial_json["mod_log_channel_id"], "222333444555");
    assert_eq!(
        partial_json["gsheet_spreadsheet_id"],
        "1AbCdEfGhIjKlMnOpQrStUvWxYz"
    );

    // Explicit PUT clearing optional .env-backed fields -> MUST stay null on subsequent GET (no snap-back!)
    let update_body = serde_json::json!({
        "welcome_graduation_threshold": 60,
        "welcome_wagon_report_channel_id": "",
        "pronoun_regex": r"\([^()]*\/[^()]*\)",
        "pronoun_format_hint": "Name (they/them)",
        "gsheet_spreadsheet_id": null,
        "gsheet_worksheet_name": "Health Scores",
        "mod_log_channel_id": null,
        "flag_alert_channel_id": "",
        "level_up_channel_id": null,
        "level_up_announcements": false,
        "sam_excluded_channel_ids": ["999888777666"],
        "sam_excluded_category_ids": ["888777666555"]
    });
    let put_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(update_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_json: serde_json::Value =
        serde_json::from_slice(&put_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(put_json["mod_log_channel_id"].is_null());
    assert!(put_json["gsheet_spreadsheet_id"].is_null());
    assert!(put_json["welcome_wagon_report_channel_id"].is_null());
    assert!(put_json["flag_alert_channel_id"].is_null());
    assert_eq!(put_json["pronoun_format_hint"], "Name (they/them)");
    assert_eq!(put_json["sam_excluded_channel_ids"][0], "999888777666");

    // Audit log recorded config_updated
    let (logs, total) = db::moderation::list_actions_filtered(
        &pool,
        guild_id,
        &db::moderation::ModerationLogFilter {
            action: Some("config_updated"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 2);
    assert_eq!(logs[0].moderator_id, 3001);

    // Pre-save pronoun regex tester: valid + invalid patterns
    let valid_test = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "pattern": r"\([^()]*\/[^()]*\)",
                        "sample_nicknames": ["Alex (they/them)", "NoPronouns"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid_test.status(), StatusCode::OK);
    let vt_json: serde_json::Value =
        serde_json::from_slice(&valid_test.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(vt_json["valid"], true);
    assert_eq!(vt_json["sample_results"][0]["matches"], true);
    assert_eq!(vt_json["sample_results"][1]["matches"], false);

    let invalid_test = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "pattern": "[unclosed(" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_test.status(), StatusCode::OK);
    let it_json: serde_json::Value =
        serde_json::from_slice(&invalid_test.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(it_json["valid"], false);
    assert!(it_json["error"].as_str().unwrap().contains("Invalid regex"));
}

#[tokio::test]
async fn flags_warnings_crud_filtering_dossier_and_notes_api() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let target_uid: u64 = 999_888_777_666;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-crud-mod", 4001, false, true, false).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-crud-ww", 4002, false, false, true).await;
    let router = api::build_router(state);

    // Welcome Wagon is forbidden on moderation CRUD & dossier
    for (method, uri) in [
        ("POST", "/api/warnings"),
        ("GET", "/api/members/999888777666"),
        ("POST", "/api/members/999888777666/notes"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::COOKIE, &ww_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    // Self-warning via API is rejected with 403
    let self_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/warnings")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "user_id": "4001",
                        "severity": "yellow",
                        "reason": "Testing self warn",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_warn.status(), StatusCode::FORBIDDEN);

    // Create warning via POST /api/warnings
    let create_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/warnings")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "user_id": target_uid.to_string(),
                        "severity": "red",
                        "reason": "Repeated spam links",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_warn.status(), StatusCode::OK);
    let cw_json: serde_json::Value =
        serde_json::from_slice(&create_warn.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let warn_id = cw_json["id"].as_i64().unwrap();
    assert_eq!(cw_json["active_user_warnings"], 1);

    // Resolve with resolution_note -> 200; resolving again -> 409 Conflict
    let resolve_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{warn_id}/resolve"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "resolution_note": "Member acknowledged rules" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolve_ok.status(), StatusCode::OK);

    let resolve_dup = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/flags/{warn_id}/resolve"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resolve_dup.status(), StatusCode::CONFLICT);

    // Filter resolved flags with search query
    let filtered = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/flags?status=resolved&severity=red&scope=user&q=spam")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(filtered.status(), StatusCode::OK);
    let fl_json: serde_json::Value =
        serde_json::from_slice(&filtered.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fl_json["total_count"], 1);
    assert_eq!(
        fl_json["warnings"][0]["resolution_note"],
        "Member acknowledged rules"
    );

    // Add + list via dossier + delete staff note
    let add_note = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/members/{target_uid}/notes"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "content": "Checked in via DM, all good now" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_note.status(), StatusCode::CREATED);
    let note_json: serde_json::Value =
        serde_json::from_slice(&add_note.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let note_id = note_json["id"].as_i64().unwrap();

    let dossier = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/members/{target_uid}"))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dossier.status(), StatusCode::OK);
    let dos_json: serde_json::Value =
        serde_json::from_slice(&dossier.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(dos_json["warnings"].as_array().unwrap().len(), 1);
    assert_eq!(dos_json["notes"].as_array().unwrap().len(), 1);
    assert!(!dos_json["recent_mod_logs"].as_array().unwrap().is_empty());

    // Wrong user_id on note delete -> 404; right user_id -> 200
    let wrong_del = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/members/123456789/notes/{note_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_del.status(), StatusCode::NOT_FOUND);

    let ok_del_note = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/members/{target_uid}/notes/{note_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_del_note.status(), StatusCode::OK);

    // Soft-delete warning -> 200, second delete -> 404
    let del_warn = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/flags/{warn_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_warn.status(), StatusCode::OK);

    let del_warn_again = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/flags/{warn_id}"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_warn_again.status(), StatusCode::NOT_FOUND);

    // Filtered moderation logs expose available_actions & total_count
    let mod_logs = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/moderation/logs?target_user_id={target_uid}&action=warn_red"
                ))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_logs.status(), StatusCode::OK);
    let ml_json: serde_json::Value =
        serde_json::from_slice(&mod_logs.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ml_json["total_count"], 1);
    assert!(
        ml_json["available_actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "warn_red")
    );
}

#[tokio::test]
async fn sessions_sam_csv_welcome_wagon_and_online_backup_api() {
    let file_db_path = std::env::temp_dir().join(format!(
        "wlm-api-backup-src-{}-{:x}.db",
        std::process::id(),
        rand::random::<u32>()
    ));
    let pool = db::init_pool(&format!("sqlite://{}", file_db_path.display()))
        .await
        .unwrap();
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "444444444444".into());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let admin_cookie_1 =
        create_signed_session_cookie(&state, "secret-token-admin-1", 5001, true, true, true).await;
    let admin_cookie_2 =
        create_signed_session_cookie(&state, "secret-token-admin-second", 5001, true, true, true)
            .await;
    let mod_cookie =
        create_signed_session_cookie(&state, "secret-token-mod-1", 5002, false, true, false).await;

    // Seed SAM report with leading-whitespace formula-injection channel name to test CSV escaping
    db::sam::upsert_report(
        &pool,
        &UpsertSamReport {
            channel_id: 987_654_321_012_345_678,
            guild_id,
            channel_name: "  =cmd|' /C calc'!A0".into(),
            category_name: "+Malicious".into(),
            has_topic: true,
            has_pinned_messages: false,
            naming_convention_ok: true,
            permissions_ok: true,
            last_message_at: None,
            message_count_14d: 12,
            is_underutilized: true,
            moderation_actions_14d: 0,
            health_score: 55,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();

    // Seed graduation queue entry for offline Welcome Wagon testing
    db::graduations::enqueue_graduation(&pool, 666_777_888, Some(5001))
        .await
        .unwrap();

    let router = api::build_router(state);

    // Verify pre-migration session rows with NULL public_id get opaque backfilled IDs (never raw token prefix!)
    sqlx::query(
        r#"
        INSERT INTO sessions (id, public_id, user_id, username, display_name, is_admin, is_moderator, is_welcome_wagon, expires_at)
        VALUES ('super-secret-legacy-cookie-value', NULL, 5001, 'legacy', 'Legacy', 1, 1, 1, ?)
        "#,
    )
    .bind((Utc::now() + Duration::days(1)).to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    let listed_with_legacy = db::sessions::list_user_sessions(&pool, 5001, None)
        .await
        .unwrap();
    let legacy_dto = listed_with_legacy
        .iter()
        .find(|s| s.username == "legacy")
        .expect("legacy session should be listed");
    assert!(!legacy_dto.session_id.is_empty());
    assert!(!legacy_dto.session_id.contains("super-se"));
    assert!(
        db::sessions::revoke_session_by_public_id(&pool, 5001, &legacy_dto.session_id)
            .await
            .unwrap()
    );

    // 1. Sessions endpoint never leaks raw secret session token
    let my_sessions = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/sessions")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(my_sessions.status(), StatusCode::OK);
    let sess_bytes = my_sessions.into_body().collect().await.unwrap().to_bytes();
    let sess_text = std::str::from_utf8(&sess_bytes).unwrap();
    assert!(!sess_text.contains("secret-token-admin-1"));
    assert!(!sess_text.contains("secret-token-admin-second"));
    let sess_json: serde_json::Value = serde_json::from_str(sess_text).unwrap();
    assert_eq!(sess_json["sessions"].as_array().unwrap().len(), 2);

    // Revoking another user's session via self endpoint -> 404
    let revoke_other = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/auth/sessions/pub-slot-5002-18")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke_other.status(), StatusCode::NOT_FOUND);

    // Revoking own second session -> 200, and second cookie is immediately rejected
    let revoke_own = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/auth/sessions/pub-slot-5001-25")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke_own.status(), StatusCode::OK);

    let revoked_check = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/sessions")
                .header(header::COOKIE, &admin_cookie_2)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoked_check.status(), StatusCode::UNAUTHORIZED);

    // Admin force-revokes mod's sessions (mod itself gets 403 on admin endpoint)
    let mod_on_admin = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/admin/sessions")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_on_admin.status(), StatusCode::FORBIDDEN);

    let force_revoke = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/admin/sessions/user/5002")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(force_revoke.status(), StatusCode::OK);

    // 2. SAM CSV export includes UTF-8 BOM, Cache-Control: no-store, + leading-whitespace formula escaping
    let csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/sam/reports.csv")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(
        csv_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let csv_body = csv_resp.into_body().collect().await.unwrap().to_bytes();
    let csv_str = std::str::from_utf8(&csv_body).unwrap();
    assert!(csv_str.starts_with('\u{feff}'));
    assert!(csv_str.contains("\"'  =cmd|' /C calc'!A0\""));
    assert!(csv_str.contains("\"'+Malicious\""));

    // 3. Offline Welcome Wagon queue visibility + cancellation + Guild Metadata
    let ww_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/welcome-wagon/new-members")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_resp.status(), StatusCode::OK);
    let ww_json: serde_json::Value =
        serde_json::from_slice(&ww_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ww_json["bot_connected"], false);
    assert_eq!(ww_json["queued_count"], 1);
    assert_eq!(ww_json["pending_queue"][0]["user_id"], "666777888");

    let cancel_q = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/welcome-wagon/queue/666777888")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cancel_q.status(), StatusCode::OK);

    let meta_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/guild/metadata")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_resp.status(), StatusCode::OK);

    // 4. Online SQLite backup endpoint (admin only, POST + CSRF, live sessions scrubbed!)
    let backup_no_csrf = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/backup")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup_no_csrf.status(), StatusCode::FORBIDDEN);

    let backup_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/admin/backup")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(backup_resp.status(), StatusCode::OK);
    assert_eq!(
        backup_resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/vnd.sqlite3"
    );
    assert_eq!(
        backup_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let backup_bytes = backup_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(backup_bytes.starts_with(b"SQLite format 3\0"));
    // Verify live auth session tokens were scrubbed from the downloaded backup!
    assert!(
        !backup_bytes
            .windows("secret-token-admin-1".len())
            .any(|w| w == b"secret-token-admin-1")
    );

    // 5. Logout-all revokes current session too
    let logout_all = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout-all")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_all.status(), StatusCode::OK);

    let after_logout = router
        .oneshot(
            Request::builder()
                .uri("/api/auth/sessions")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_logout.status(), StatusCode::UNAUTHORIZED);

    pool.close().await;
    let _ = std::fs::remove_file(&file_db_path);
    let _ = std::fs::remove_file(format!("{}-wal", file_db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", file_db_path.display()));
}
