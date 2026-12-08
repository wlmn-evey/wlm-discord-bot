mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::channel_locks::NewChannelLockEntry;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

#[tokio::test]
async fn parity_endpoints_enforce_rbac_validation_and_persist_state() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let target_uid: u64 = 999_888_777_666;
    let channel_id: u64 = 1_444_555_666_777_888;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("WELCOME_WAGON_ROLE_ID".into(), "1382491029384756300".into());
    env.insert(
        "WELCOME_NEW_IN_TOWN_ROLE_ID".into(),
        "1382491029384756301".into(),
    );
    env.insert(
        "APPROVAL_WAITING_ROOM_CHANNEL_ID".into(),
        "1382491029384756304".into(),
    );
    env.insert(
        "APPROVAL_UNAPPROVED_ROLE_ID".into(),
        "1382491029384756302".into(),
    );
    env.insert(
        "APPROVAL_MEMBER_ROLE_ID".into(),
        "1382491029384756303".into(),
    );
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );

    // Seed channel lock, scheduled job run, and Tomato Migration 0006 stats
    db::channel_locks::save_lock_snapshots(
        &pool,
        guild_id,
        channel_id,
        4001,
        &[NewChannelLockEntry {
            role_id: guild_id,
            had_overwrite: false,
            prev_allow: 0,
            prev_deny: 0,
        }],
    )
    .await
    .unwrap();
    db::jobs::record_run(&pool, guild_id, "daily_sam_appraisal")
        .await
        .unwrap();
    let scope_key = db::networks::guild_scope_key(guild_id);
    db::tomato::toggle_opt_out(&pool, &scope_key, guild_id, 888_001)
        .await
        .unwrap();
    db::tomato::record_perfect_catch(&pool, &scope_key, target_uid, 420, "Regular Tomato", 15)
        .await
        .unwrap();
    db::tomato::record_duel_result(&pool, &scope_key, target_uid, 888_002, 10)
        .await
        .unwrap();
    db::onboarding::welcome_queue::enqueue_welcome_item(&pool, guild_id, target_uid, None)
        .await
        .unwrap();

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-par-admin", 4000, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-par-mod", 4001, false, true, false).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-par-ww", 4002, false, false, true).await;
    let router = api::build_router(state);

    // 1. RBAC matrix on new endpoints
    for (cookie, method, uri, body) in [
        (&ww_cookie, "GET", "/api/moderation/locks", ""),
        (
            &ww_cookie,
            "POST",
            "/api/moderation/locks/1444555666777888/unlock",
            "{}",
        ),
        (
            &ww_cookie,
            "POST",
            "/api/members/999888777666/timeout",
            r#"{"duration_minutes":10,"reason":"spam"}"#,
        ),
        (
            &ww_cookie,
            "DELETE",
            "/api/members/999888777666/timeout",
            "",
        ),
        (
            &ww_cookie,
            "POST",
            "/api/members/999888777666/approve",
            "{}",
        ),
        (
            &mod_cookie,
            "POST",
            "/api/welcome-wagon/ungraduate/999888777666",
            "{}",
        ),
        (
            &mod_cookie,
            "POST",
            "/api/community/xp/999888777666",
            r#"{"action":"add","amount":50}"#,
        ),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::COOKIE, cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {uri}"
        );
    }

    // 2. GET /api/moderation/locks returns seeded lock
    let locks_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/moderation/locks")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locks_resp.status(), StatusCode::OK);
    let locks_json: serde_json::Value =
        serde_json::from_slice(&locks_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(locks_json["locks"].as_array().unwrap().len(), 1);
    assert_eq!(
        locks_json["locks"][0]["channel_id"].as_str(),
        Some("1444555666777888")
    );

    // 3. Timeout input validation (before Discord connection check)
    let bad_timeout = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/members/999888777666/timeout")
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"duration_minutes":99999,"reason":"way too long"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_timeout.status(), StatusCode::BAD_REQUEST);

    // 4. Disconnected-bot guards return 503 on Discord-backed mutations
    for (cookie, method, uri, body) in [
        (
            &mod_cookie,
            "POST",
            "/api/moderation/locks/1444555666777888/unlock",
            "{}",
        ),
        (
            &mod_cookie,
            "POST",
            "/api/members/999888777666/timeout",
            r#"{"duration_minutes":10,"reason":"cool down"}"#,
        ),
        (
            &mod_cookie,
            "DELETE",
            "/api/members/999888777666/timeout",
            "",
        ),
        (
            &mod_cookie,
            "POST",
            "/api/members/999888777666/approve",
            "{}",
        ),
        (
            &ww_cookie,
            "POST",
            "/api/welcome-wagon/ungraduate/999888777666",
            "{}",
        ),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::COOKIE, cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "expected 503 when disconnected for {method} {uri}"
        );
    }

    // 5. Graduate endpoint accepts both empty body and optional JSON body cleanly
    let grad_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/welcome-wagon/graduate/999888777666")
                .header(header::COOKIE, &ww_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"announce":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(grad_resp.status(), StatusCode::OK);
    let grad_json: serde_json::Value =
        serde_json::from_slice(&grad_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(grad_json["status"].as_str(), Some("queued"));
    assert_eq!(grad_json["announced"].as_bool(), Some(false));

    // 6. Admin XP adjustments (add -> set -> reset) + validation
    let add_xp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/community/xp/999888777666")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"action":"add","amount":250,"reason":"Event prize"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_xp.status(), StatusCode::OK);
    let add_json: serde_json::Value =
        serde_json::from_slice(&add_xp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(add_json["old_xp"].as_i64(), Some(0));
    assert_eq!(add_json["new_xp"].as_i64(), Some(250));

    let set_xp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/community/xp/999888777666")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"set","amount":1200}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(set_xp.status(), StatusCode::OK);
    let set_json: serde_json::Value =
        serde_json::from_slice(&set_xp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(set_json["new_xp"].as_i64(), Some(1200));

    let reset_xp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/community/xp/999888777666")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"reset"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_xp.status(), StatusCode::OK);
    let reset_json: serde_json::Value =
        serde_json::from_slice(&reset_xp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(reset_json["new_xp"].as_i64(), Some(0));

    // 7. Community stats Migration 0006 fields & tomato_category
    let comm_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/community/stats?tomato_category=duels_won")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comm_resp.status(), StatusCode::OK);
    let comm_json: serde_json::Value =
        serde_json::from_slice(&comm_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        comm_json["tomato_economy"]["opted_out_count"].as_i64(),
        Some(1)
    );
    assert_eq!(
        comm_json["tomato_economy"]["total_perfect_catches"].as_i64(),
        Some(1)
    );
    assert_eq!(comm_json["tomato_economy"]["total_duels"].as_i64(), Some(1));
    assert_eq!(
        comm_json["selected_tomato_category"].as_str(),
        Some("duels_won")
    );
    assert_eq!(
        comm_json["selected_tomato_board"][0]["user_id"].as_str(),
        Some("999888777666")
    );

    // 8. Overview includes active_locks_count, waiting_room_count, and scheduled_jobs
    let ov_resp = router
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ov_resp.status(), StatusCode::OK);
    let ov_json: serde_json::Value =
        serde_json::from_slice(&ov_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ov_json["active_locks_count"].as_i64(), Some(1));
    assert_eq!(ov_json["waiting_room_count"].as_u64(), Some(0));
    let jobs = ov_json["scheduled_jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 12);
    assert!(
        jobs.iter()
            .any(|j| j["name"] == "daily_sam_appraisal" && j["last_run_at"].is_string())
    );
    assert!(
        jobs.iter()
            .any(|j| j["name"] == "privacy_retention_cleanup")
    );
    assert!(jobs.iter().any(|j| j["name"] == "goose_rampage"));
    assert!(jobs.iter().any(|j| j["name"] == "goose_arsenal_cleanup"));
    assert!(jobs.iter().any(|j| j["name"] == "donation_reconciliation"));
    assert!(jobs.iter().any(|j| j["name"] == "scheduled_messages"));
    assert!(jobs.iter().any(|j| j["name"] == "birthday_announcements"));
    assert!(jobs.iter().any(|j| j["name"] == "onboarding_checkin_dms"));
    assert!(jobs.iter().any(|j| j["name"] == "falling_off_detection"));
    assert!(jobs.iter().any(|j| j["name"] == "flag_restriction_expiry"));
}
