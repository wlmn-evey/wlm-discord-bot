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
use wlm_discord_bot::db::xp_ledger::{
    PassiveXpAwardInput, XpLeaderboardWindow, XpSource, apply_multiplier,
    effective_multiplier_for_roles,
};
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_382_491_029_384_756_289;
const TEST_ARCHIVE_SECRET: &str = "archive-secret-for-xp-system-upgrades-tests-0123456789abcdef";

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), TEST_GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".into(),
        TEST_ARCHIVE_SECRET.into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn xp_ledger_immutability_trigger_gdpr_export_erasure_and_retention() {
    let pool = test_pool().await;
    let uid = 444_555_666_777u64;
    let keep_uid = 444_555_666_888u64;
    let now = Utc::now();

    let out = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Message,
            amount: 25,
            daily_cap: 1500,
            cooldown_seconds: Some(60),
            reason: "Chat message XP",
            idempotency_key: Some("message:test:trigger:1"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(out.awarded);

    // Direct UPDATE on xp_ledger must fail due to append-only trigger
    let update_err = sqlx::query("UPDATE xp_ledger SET amount = 9999 WHERE user_id = $1")
        .bind(uid as i64)
        .execute(&pool)
        .await
        .expect_err("direct UPDATE on xp_ledger must be forbidden by trigger");
    assert!(
        update_err.to_string().contains("append-only"),
        "unexpected error: {update_err}"
    );

    // Direct DELETE on xp_ledger without session flag must fail
    let delete_err = sqlx::query("DELETE FROM xp_ledger WHERE user_id = $1")
        .bind(uid as i64)
        .execute(&pool)
        .await
        .expect_err("direct DELETE on xp_ledger must be forbidden by trigger");
    assert!(
        delete_err.to_string().contains("append-only"),
        "unexpected error: {delete_err}"
    );

    // GDPR export includes xp_ledger entries
    let export = db::privacy::export_member_data(&pool, uid).await.unwrap();
    let ledger_arr = export
        .sections
        .get("xp_ledger")
        .and_then(|v| v.as_array())
        .unwrap();
    assert_eq!(ledger_arr.len(), 1);
    assert_eq!(ledger_arr[0]["amount"].as_i64(), Some(25));
    assert_eq!(ledger_arr[0]["source"].as_str(), Some("message"));

    // GDPR erasure succeeds using SET LOCAL wlm.allow_xp_ledger_purge = 'on'
    let erasure = db::privacy::execute_member_erasure(&pool, uid)
        .await
        .unwrap();
    assert!(
        erasure
            .steps
            .iter()
            .any(|s| s.category == "xp_ledger" && s.row_count == 1)
    );
    let (remaining_uid,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1")
            .bind(uid as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining_uid, 0);

    // Retention cleanup prunes aged (>90d) xp_ledger rows without reducing users.xp
    let old_ts = now - Duration::days(120);
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: keep_uid,
            source: XpSource::Message,
            amount: 30,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Old chat message",
            idempotency_key: Some("message:test:retention:old"),
            now: old_ts,
        },
    )
    .await
    .unwrap();
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: keep_uid,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Recent chat message",
            idempotency_key: Some("message:test:retention:new"),
            now,
        },
    )
    .await
    .unwrap();

    let report = db::privacy::run_retention_cleanup(&pool, TEST_GUILD_ID, TEST_ARCHIVE_SECRET)
        .await
        .unwrap();
    assert_eq!(report.xp_ledger_pruned, 1);

    let (kept_rows,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM xp_ledger WHERE user_id = $1")
        .bind(keep_uid as i64)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept_rows, 1);

    let user = db::levels::get_user(&pool, keep_uid, TEST_GUILD_ID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        user.xp, 50,
        "pruning aged ledger rows must not alter users.xp"
    );
}

#[tokio::test]
async fn passive_xp_idempotency_daily_caps_cooldown_and_multipliers() {
    let pool = test_pool().await;
    let uid = 555_666_777_888u64;
    let now = Utc::now();

    // 1. Idempotency deduplication
    let first = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Reaction,
            amount: 10,
            daily_cap: 25,
            cooldown_seconds: None,
            reason: "Reaction XP",
            idempotency_key: Some("reaction:test:dup:1"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(first.awarded);
    assert_eq!(first.xp_gained, 10);

    let dup = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Reaction,
            amount: 10,
            daily_cap: 25,
            cooldown_seconds: None,
            reason: "Reaction XP",
            idempotency_key: Some("reaction:test:dup:1"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(!dup.awarded);
    assert!(dup.deduplicated);
    assert_eq!(dup.total_xp, 10);

    // 2. Per-source UTC daily cap clamps partial award, then denies further awards
    let second = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Reaction,
            amount: 20,
            daily_cap: 25,
            cooldown_seconds: None,
            reason: "Reaction XP #2",
            idempotency_key: Some("reaction:test:dup:2"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(second.awarded);
    assert!(second.capped);
    assert_eq!(second.xp_gained, 15);
    assert_eq!(second.total_xp, 25);

    let third = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Reaction,
            amount: 5,
            daily_cap: 25,
            cooldown_seconds: None,
            reason: "Reaction XP #3",
            idempotency_key: Some("reaction:test:dup:3"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(!third.awarded);
    assert!(third.capped);
    assert_eq!(third.total_xp, 25);

    // 3. Separate source (Voice) has its own independent cap
    let voice = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Voice,
            amount: 40,
            daily_cap: 500,
            cooldown_seconds: None,
            reason: "Voice XP",
            idempotency_key: Some("voice:test:1"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(voice.awarded);
    assert_eq!(voice.total_xp, 65);

    // 4. Message cooldown enforcement
    let msg1 = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 1500,
            cooldown_seconds: Some(60),
            reason: "Message 1",
            idempotency_key: Some("message:test:cd:1"),
            now,
        },
    )
    .await
    .unwrap();
    assert!(msg1.awarded);

    let msg_blocked = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 1500,
            cooldown_seconds: Some(60),
            reason: "Message 2 too soon",
            idempotency_key: Some("message:test:cd:2"),
            now: now + Duration::seconds(20),
        },
    )
    .await
    .unwrap();
    assert!(!msg_blocked.awarded);

    let msg_after = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: uid,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 1500,
            cooldown_seconds: Some(60),
            reason: "Message 3 after cooldown",
            idempotency_key: Some("message:test:cd:3"),
            now: now + Duration::seconds(65),
        },
    )
    .await
    .unwrap();
    assert!(msg_after.awarded);

    // 5. Role multipliers: highest matching role wins
    db::xp_ledger::upsert_role_multiplier(&pool, TEST_GUILD_ID, 111_001, 1.5)
        .await
        .unwrap();
    db::xp_ledger::upsert_role_multiplier(&pool, TEST_GUILD_ID, 111_002, 2.75)
        .await
        .unwrap();
    let mults = db::xp_ledger::list_role_multipliers(&pool, TEST_GUILD_ID)
        .await
        .unwrap();
    let best = effective_multiplier_for_roles(&mults, &[111_001, 111_002, 999_999]);
    assert!((best - 2.75).abs() < f64::EPSILON);
    assert_eq!(apply_multiplier(20, best), 55);
}

#[tokio::test]
async fn windowed_leaderboards_rank_by_all_time_30d_and_7d() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let staff_cookie =
        create_signed_session_cookie(&state, "sess-xp-win", 6001, false, true, false).await;
    let router = api::build_router(state);
    let now = Utc::now();

    let veteran = 700_000_001u64;
    let monthly = 700_000_002u64;
    let sprinter = 700_000_003u64;

    // Veteran: 1000 XP 45 days ago
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: veteran,
            source: XpSource::Message,
            amount: 1000,
            daily_cap: 0,
            cooldown_seconds: None,
            reason: "Veteran legacy XP",
            idempotency_key: Some("win:vet:1"),
            now: now - Duration::days(45),
        },
    )
    .await
    .unwrap();

    // Monthly: 600 XP 15 days ago + 50 XP 2 days ago
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: monthly,
            source: XpSource::Message,
            amount: 600,
            daily_cap: 0,
            cooldown_seconds: None,
            reason: "Monthly chunk",
            idempotency_key: Some("win:mon:1"),
            now: now - Duration::days(15),
        },
    )
    .await
    .unwrap();
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: monthly,
            source: XpSource::Message,
            amount: 50,
            daily_cap: 0,
            cooldown_seconds: None,
            reason: "Monthly recent",
            idempotency_key: Some("win:mon:2"),
            now: now - Duration::days(2),
        },
    )
    .await
    .unwrap();

    // Sprinter: 300 XP 1 day ago
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: sprinter,
            source: XpSource::Voice,
            amount: 300,
            daily_cap: 0,
            cooldown_seconds: None,
            reason: "Sprinter burst",
            idempotency_key: Some("win:spr:1"),
            now: now - Duration::days(1),
        },
    )
    .await
    .unwrap();

    let all = db::xp_ledger::get_leaderboard_window(
        &pool,
        TEST_GUILD_ID,
        XpLeaderboardWindow::AllTime,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(all[0].user_id as u64, veteran);
    assert_eq!(all[1].user_id as u64, monthly);
    assert_eq!(all[2].user_id as u64, sprinter);

    let d30 = db::xp_ledger::get_leaderboard_window(
        &pool,
        TEST_GUILD_ID,
        XpLeaderboardWindow::Days30,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(d30.len(), 2);
    assert_eq!(d30[0].user_id as u64, monthly);
    assert_eq!(d30[0].period_xp, 650);
    assert_eq!(d30[1].user_id as u64, sprinter);
    assert_eq!(d30[1].period_xp, 300);

    let d7 = db::xp_ledger::get_leaderboard_window(
        &pool,
        TEST_GUILD_ID,
        XpLeaderboardWindow::Days7,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(d7.len(), 2);
    assert_eq!(d7[0].user_id as u64, sprinter);
    assert_eq!(d7[0].period_xp, 300);
    assert_eq!(d7[1].user_id as u64, monthly);
    assert_eq!(d7[1].period_xp, 50);

    // Verify zero-XP / outside-window user has None rank in 7d window
    assert_eq!(
        db::xp_ledger::get_user_rank_window(
            &pool,
            veteran,
            TEST_GUILD_ID,
            XpLeaderboardWindow::Days7,
            now
        )
        .await
        .unwrap(),
        None
    );

    // Verify HTTP /api/community/stats?xp_window=7d
    let resp = router
        .oneshot(
            Request::builder()
                .uri("/api/community/stats?xp_window=7d")
                .header(header::COOKIE, &staff_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["selected_xp_window"].as_str(), Some("7d"));
    assert_eq!(body["total_ranked_users"].as_i64(), Some(2));
    assert_eq!(
        body["xp_leaderboard"][0]["user_id"].as_str(),
        Some(&sprinter.to_string() as &str)
    );
    assert_eq!(body["xp_leaderboard"][0]["period_xp"].as_i64(), Some(300));
}

#[tokio::test]
async fn xp_admin_endpoints_cap_429_guild_reset_csv_and_rbac() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-xp-admin", 8001, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-xp-mod", 8002, false, true, false).await;
    let router = api::build_router(state);

    let target_uid = "888777666555";
    let role_id = "222333444555";

    // 1. RBAC: moderator gets 403 on admin-only XP settings, multipliers, and guild reset
    for (method, uri, body) in [
        ("GET", "/api/xp/settings", ""),
        (
            "PUT",
            "/api/xp/multipliers/222333444555",
            r#"{"multiplier":1.5}"#,
        ),
        ("DELETE", "/api/xp/multipliers/222333444555", ""),
        ("POST", "/api/xp/reset/guild/preview", "{}"),
        (
            "POST",
            "/api/xp/reset/guild",
            r#"{"confirmation_token":"abc"}"#,
        ),
    ] {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, &mod_cookie);
        if method != "GET" {
            req = req
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json");
        }
        let resp = router
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
    }

    // 2. PUT /api/xp/settings updates settings (set admin_daily_award_cap to 500 to test 429)
    let put_settings = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/xp/settings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "message_xp_enabled": true,
                        "message_xp_min": 10,
                        "message_xp_max": 30,
                        "message_cooldown_seconds": 45,
                        "message_min_length": 3,
                        "message_daily_cap": 1000,
                        "voice_xp_enabled": true,
                        "voice_xp_per_interval": 15,
                        "voice_interval_minutes": 5,
                        "voice_daily_cap": 600,
                        "voice_min_channel_members": 2,
                        "reaction_xp_enabled": true,
                        "reaction_xp_min": 2,
                        "reaction_xp_max": 6,
                        "reaction_cooldown_seconds": 30,
                        "reaction_daily_cap": 200,
                        "admin_daily_award_cap": 500,
                        "excluded_role_ids": ["999111222333"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_settings.status(), StatusCode::OK);
    let settings_json: serde_json::Value =
        serde_json::from_slice(&put_settings.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(
        settings_json["settings"]["voice_xp_enabled"].as_bool(),
        Some(true)
    );
    assert_eq!(
        settings_json["settings"]["admin_daily_award_cap"].as_i64(),
        Some(500)
    );
    assert_eq!(
        settings_json["excluded_role_ids"][0].as_str(),
        Some("999111222333")
    );

    // 3. Multipliers validation (@everyone & out-of-range rejected) + upsert + delete
    let everyone_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/xp/multipliers/{TEST_GUILD_ID}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"multiplier":2.0}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(everyone_resp.status(), StatusCode::BAD_REQUEST);

    let out_of_range = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/xp/multipliers/{role_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"multiplier":25.0}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(out_of_range.status(), StatusCode::BAD_REQUEST);

    let mult_put = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/xp/multipliers/{role_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"multiplier":2.5}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mult_put.status(), StatusCode::OK);
    let mult_json: serde_json::Value =
        serde_json::from_slice(&mult_put.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(mult_json["multiplier"].as_f64(), Some(2.5));

    let mult_del = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/xp/multipliers/{role_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mult_del.status(), StatusCode::OK);
    let del_json: serde_json::Value =
        serde_json::from_slice(&mult_del.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(del_json["deleted"].as_bool(), Some(true));

    // 4. Admin award cap returns 429 rate_limited when exceeded, while negative adjustment succeeds
    let award_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"action":"add","amount":400,"reason":"Contest win"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(award_ok.status(), StatusCode::OK);

    let award_cap = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"action":"add","amount":200,"reason":"Over cap"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(award_cap.status(), StatusCode::TOO_MANY_REQUESTS);
    let cap_json: serde_json::Value =
        serde_json::from_slice(&award_cap.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(cap_json["code"].as_str(), Some("rate_limited"));

    let subtract_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"action":"add","amount":-50,"reason":"Correction"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(subtract_ok.status(), StatusCode::OK);

    // 5. Staff can read ledger, member XP detail, and CSV export
    let ledger_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/xp/ledger?source=admin_award")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ledger_resp.status(), StatusCode::OK);
    let ledger_json: serde_json::Value =
        serde_json::from_slice(&ledger_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(ledger_json["total"].as_i64(), Some(2));

    let member_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/xp/members/{target_uid}"))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(member_resp.status(), StatusCode::OK);
    let member_json: serde_json::Value =
        serde_json::from_slice(&member_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(member_json["xp"].as_i64(), Some(350));
    assert_eq!(member_json["daily_usage"]["admin_used"].as_i64(), Some(400));
    assert_eq!(member_json["daily_usage"]["admin_cap"].as_i64(), Some(500));

    let csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/xp/export.csv?window=all_time")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(
        csv_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/csv; charset=utf-8")
    );
    assert_eq!(
        csv_resp
            .headers()
            .get("x-wlm-truncated")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let csv_body = String::from_utf8(
        csv_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(
        csv_body.starts_with("\u{FEFF}rank,user_id,display_name,level,total_xp,period_xp,window")
    );
    assert!(csv_body.contains(&format!("\"'{target_uid}\"")));

    // 6. Two-step guild-wide XP reset
    let preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/xp/reset/guild/preview")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_resp.status(), StatusCode::OK);
    let preview_json: serde_json::Value =
        serde_json::from_slice(&preview_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(preview_json["affected_users"].as_i64(), Some(1));
    assert_eq!(preview_json["total_xp"].as_i64(), Some(350));
    let token = preview_json["confirmation_token"]
        .as_str()
        .unwrap()
        .to_string();

    // Wrong token fails 400
    let bad_exec = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/xp/reset/guild")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"confirmation_token":"wrong-token"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_exec.status(), StatusCode::BAD_REQUEST);

    // Valid token executes reset and appends compensating negative ledger row
    let good_exec = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/xp/reset/guild")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "confirmation_token": token,
                        "reason": "Season 2 launch"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(good_exec.status(), StatusCode::OK);
    let exec_json: serde_json::Value =
        serde_json::from_slice(&good_exec.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(exec_json["users_reset"].as_i64(), Some(1));
    assert_eq!(exec_json["total_xp_cleared"].as_i64(), Some(350));

    // Reusing the same token must fail 400
    let replay_exec = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/xp/reset/guild")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "confirmation_token": token }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay_exec.status(), StatusCode::BAD_REQUEST);

    // Member is now 0 XP / Lv 1 with a -350 compensating row in xp_ledger
    let after_reset = db::levels::get_user(&pool, target_uid.parse().unwrap(), TEST_GUILD_ID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_reset.xp, 0);
    assert_eq!(after_reset.level, 1);

    let (entries, _) = db::xp_ledger::list_xp_ledger(
        &pool,
        TEST_GUILD_ID,
        Some(target_uid.parse().unwrap()),
        None,
        10,
        0,
    )
    .await
    .unwrap();
    assert_eq!(entries[0].amount, -350);
    assert!(entries[0].reason.contains("Season 2 launch"));
}
