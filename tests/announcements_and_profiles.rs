mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::profiles::UpsertMemberProfileInput;
use wlm_discord_bot::state::AppState;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_382_491_029_384_756_289;
const TEST_ARCHIVE_SECRET: &str = "archive-secret-for-announcements-and-profiles-tests-0123456789";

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
async fn scheduled_announcements_validation_lifecycle_failure_guards_and_rbac() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-ann-admin", 5000, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-ann-mod", 5001, false, true, false).await;
    let router = api::build_router(state);

    // RBAC: non-admin moderator cannot access scheduled announcement admin routes
    let forbidden = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/announcements/scheduled")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // Validation: past timestamp, invalid ISO date, empty content, >2000 chars rejected
    let past_iso = (Utc::now() - Duration::minutes(5)).to_rfc3339();
    let too_soon_iso = (Utc::now() + Duration::seconds(20)).to_rfc3339();
    let future_iso = (Utc::now() + Duration::minutes(15)).to_rfc3339();
    let long_body = "x".repeat(2001);

    for bad_payload in [
        serde_json::json!({ "channel_id": "1444555666777888", "content": "Hello", "scheduled_at": "not-a-date" }),
        serde_json::json!({ "channel_id": "1444555666777888", "content": "Hello", "scheduled_at": past_iso }),
        serde_json::json!({ "channel_id": "1444555666777888", "content": "Hello", "scheduled_at": too_soon_iso }),
        serde_json::json!({ "channel_id": "1444555666777888", "content": "   ", "scheduled_at": future_iso }),
        serde_json::json!({ "channel_id": "1444555666777888", "content": long_body, "scheduled_at": future_iso }),
        serde_json::json!({ "channel_id": "1444555666777888", "content": "Hi", "scheduled_at": future_iso, "mention_mode": "invalid" }),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/announcements/scheduled")
                    .header(header::COOKIE, &admin_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad_payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for payload {bad_payload}"
        );
    }

    // Create scheduled announcement
    let create_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/announcements/scheduled")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "channel_id": "1444555666777888",
                        "content": "Community town hall starts soon!",
                        "scheduled_at": future_iso,
                        "mention_mode": "none"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(&create_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let msg_id = created["message"]["id"].as_i64().unwrap();
    assert_eq!(created["message"]["status"].as_str(), Some("pending"));

    // Update pending scheduled announcement
    let new_future = (Utc::now() + Duration::minutes(30)).to_rfc3339();
    let edit_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/announcements/scheduled/{msg_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "channel_id": "1444555666777889",
                        "content": "Updated town hall reminder!",
                        "scheduled_at": new_future,
                        "mention_mode": "users_roles"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(edit_resp.status(), StatusCode::OK);
    let edited: serde_json::Value =
        serde_json::from_slice(&edit_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(
        edited["message"]["content"].as_str(),
        Some("Updated town hall reminder!")
    );
    assert_eq!(
        edited["message"]["mention_mode"].as_str(),
        Some("users_roles")
    );

    // Simulate permanent delivery failure (Discord error 10003) and verify idempotency guard + visibility
    assert!(
        db::announcements::mark_failed(&pool, msg_id, "Channel not found (Discord error 10003)")
            .await
            .unwrap()
    );
    // Cannot transition failed -> posted
    assert!(
        !db::announcements::mark_posted(&pool, msg_id, Some(999_001))
            .await
            .unwrap()
    );
    // Excluded from due pending sweep
    let due_after_fail = db::announcements::find_pending_due(
        &pool,
        TEST_GUILD_ID,
        Utc::now() + Duration::hours(2),
        10,
    )
    .await
    .unwrap();
    assert!(due_after_fail.is_empty());

    // Admin list exposes failed status and failure_reason
    let list_failed = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/announcements/scheduled?status=failed")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_failed.status(), StatusCode::OK);
    let failed_json: serde_json::Value =
        serde_json::from_slice(&list_failed.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(failed_json["data"].as_array().unwrap().len(), 1);
    assert_eq!(failed_json["data"][0]["status"].as_str(), Some("failed"));
    assert_eq!(
        failed_json["data"][0]["failure_reason"].as_str(),
        Some("Channel not found (Discord error 10003)")
    );

    // Create a second message, mark it posted, and verify cancel/edit returns 409 Conflict
    let posted_row = db::announcements::create_scheduled_message(
        &pool,
        TEST_GUILD_ID,
        5000,
        &db::announcements::ScheduledMessageInput {
            channel_id: 1444555666777888,
            content: "Already delivered announcement",
            mention_mode: Some("none"),
            scheduled_at_iso: &(Utc::now() + Duration::minutes(10)).to_rfc3339(),
        },
        Utc::now(),
    )
    .await
    .unwrap();
    assert!(
        db::announcements::mark_posted(&pool, posted_row.id, Some(777_888_999))
            .await
            .unwrap()
    );
    // Cannot mark posted -> failed
    assert!(
        !db::announcements::mark_failed(&pool, posted_row.id, "Too late")
            .await
            .unwrap()
    );

    let cancel_posted = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/announcements/scheduled/{}", posted_row.id))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cancel_posted.status(), StatusCode::CONFLICT);

    // Cancel the failed row cleanly
    let cancel_failed = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/announcements/scheduled/{msg_id}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cancel_failed.status(), StatusCode::OK);
}

#[tokio::test]
async fn member_profiles_pii_protection_birthdays_leap_year_and_gdpr_lifecycle() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-prof-mod", 6001, false, true, false).await;
    let alice_uid: u64 = 777_100_001;
    let bob_uid: u64 = 777_100_002;
    let carol_uid: u64 = 777_100_003;
    let alice_cookie =
        create_signed_member_session_cookie(&state, "sess-prof-alice", alice_uid, true).await;
    let router = api::build_router(state);

    // 1. Validation checks on member self-service PUT /api/member/profile
    for bad in [
        // Invalid birthday (Feb 30)
        serde_json::json!({ "display_name": "Alice", "birthday_month": 2, "birthday_day": 30 }),
        // Partial birthday
        serde_json::json!({ "display_name": "Alice", "birthday_month": 4 }),
        // Non-HTTPS avatar URL
        serde_json::json!({ "display_name": "Alice", "avatar_url": "http://example.com/a.png" }),
        serde_json::json!({ "display_name": "Alice", "avatar_url": "javascript:alert(1)" }),
        // Invalid IANA timezone
        serde_json::json!({ "display_name": "Alice", "timezone": "Mars/Olympus" }),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/member/profile")
                    .header(header::COOKIE, &alice_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(bad.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad}"
        );
    }

    // 2. Save valid profile for Alice (including LIKE metacharacter `%` in display name to test literal search!)
    let save_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/member/profile")
                .header(header::COOKIE, &alice_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "display_name": "Alice 100%",
                        "pronouns": "she/her",
                        "bio": "Loves gardening and Rust",
                        "location": "Seattle, WA",
                        "timezone": "america/new_york",
                        "birthday_month": 2,
                        "birthday_day": 29,
                        "avatar_url": "https://cdn.discordapp.com/avatars/1/abc.png"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_resp.status(), StatusCode::OK);
    let saved_json: serde_json::Value =
        serde_json::from_slice(&save_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    // Canonicalized timezone casing from PostgreSQL pg_timezone_names
    assert_eq!(
        saved_json["profile"]["timezone"].as_str(),
        Some("America/New_York")
    );

    // Seed Bob (Feb 28 birthday, opted out of birthday_announcements) and Carol (Feb 28 birthday, opted in)
    db::profiles::upsert_profile(
        &pool,
        TEST_GUILD_ID,
        bob_uid,
        &UpsertMemberProfileInput {
            display_name: "Bob Builder".to_string(),
            location: Some("Austin, TX".to_string()),
            birthday_month: Some(2),
            birthday_day: Some(28),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let scope_key = db::networks::guild_scope_key(TEST_GUILD_ID);
    db::privacy::add_restriction(&pool, &scope_key, bob_uid, "birthday_announcements", None)
        .await
        .unwrap();

    db::profiles::upsert_profile(
        &pool,
        TEST_GUILD_ID,
        carol_uid,
        &UpsertMemberProfileInput {
            display_name: "Carol Singer".to_string(),
            birthday_month: Some(2),
            birthday_day: Some(28),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // 3. Admin PII-hidden list view strictly excludes PII and escapes LIKE wildcards
    let list_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/admin/member-profiles?search=100%25")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json: serde_json::Value =
        serde_json::from_slice(&list_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(list_json["pagination"]["total"].as_i64(), Some(1));
    let item = &list_json["data"][0];
    assert_eq!(item["display_name"].as_str(), Some("Alice 100%"));
    assert!(item.get("location").is_none());
    assert!(item.get("timezone").is_none());
    assert!(item.get("birthday_month").is_none());
    assert!(item.get("birthday_day").is_none());
    assert!(item.get("bio").is_none());
    assert!(item.get("pronouns").is_none());

    // Search over 100 chars rejected with 400
    let too_long_search = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/admin/member-profiles?search={}",
                    "a".repeat(101)
                ))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(too_long_search.status(), StatusCode::BAD_REQUEST);

    // 4. Admin detail view reveals full profile + birthday_opted_out
    let detail_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/admin/member-profiles/{bob_uid}"))
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: serde_json::Value =
        serde_json::from_slice(&detail_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(
        detail_json["profile"]["location"].as_str(),
        Some("Austin, TX")
    );
    assert_eq!(detail_json["birthday_opted_out"].as_bool(), Some(true));

    // 5. Birthday matching on non-leap Feb 28 (2026) includes Alice (Feb 29) & Carol (Feb 28), excludes Bob (opted out)
    let feb_28_2026 = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
    let due_birthdays = db::profiles::find_unannounced_birthdays_for_date(
        &pool,
        TEST_GUILD_ID,
        &scope_key,
        feb_28_2026,
    )
    .await
    .unwrap();
    let due_uids: Vec<u64> = due_birthdays.iter().map(|r| r.user_id as u64).collect();
    assert_eq!(due_uids, vec![alice_uid, carol_uid]);

    // Recording announced makes them idempotently excluded on re-run
    let recorded = db::profiles::record_birthdays_announced(
        &pool,
        TEST_GUILD_ID,
        &[alice_uid, carol_uid],
        feb_28_2026,
    )
    .await
    .unwrap();
    assert_eq!(recorded, 2);
    let after_announce = db::profiles::find_unannounced_birthdays_for_date(
        &pool,
        TEST_GUILD_ID,
        &scope_key,
        feb_28_2026,
    )
    .await
    .unwrap();
    assert!(after_announce.is_empty());

    // In leap year 2028, Feb 28 matches ONLY Carol (not Alice's Feb 29), and Feb 29 matches Alice
    let feb_28_2028 = NaiveDate::from_ymd_opt(2028, 2, 28).unwrap();
    let feb_29_2028 = NaiveDate::from_ymd_opt(2028, 2, 29).unwrap();
    let leap_28 = db::profiles::find_unannounced_birthdays_for_date(
        &pool,
        TEST_GUILD_ID,
        &scope_key,
        feb_28_2028,
    )
    .await
    .unwrap();
    assert_eq!(
        leap_28.iter().map(|r| r.user_id as u64).collect::<Vec<_>>(),
        vec![carol_uid]
    );
    let leap_29 = db::profiles::find_unannounced_birthdays_for_date(
        &pool,
        TEST_GUILD_ID,
        &scope_key,
        feb_29_2028,
    )
    .await
    .unwrap();
    assert_eq!(
        leap_29.iter().map(|r| r.user_id as u64).collect::<Vec<_>>(),
        vec![alice_uid]
    );

    // 6. GDPR Export & Atomic Erasure cover member_profiles and birthday_announcement_log
    let export = db::privacy::export_member_data(&pool, alice_uid)
        .await
        .unwrap();
    assert_eq!(
        export.sections["member_profiles"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        export.sections["birthday_announcements"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let erasure = db::privacy::execute_member_erasure(&pool, alice_uid)
        .await
        .unwrap();
    assert!(erasure.total_deleted >= 2);
    assert!(
        db::profiles::get_profile(&pool, TEST_GUILD_ID, alice_uid)
            .await
            .unwrap()
            .is_none()
    );

    // 7. Retention cleanup prunes old posted & failed scheduled messages
    let old_row = db::announcements::create_scheduled_message(
        &pool,
        TEST_GUILD_ID,
        5000,
        &db::announcements::ScheduledMessageInput {
            channel_id: 1444555666777888,
            content: "Old announcement to prune",
            mention_mode: Some("none"),
            scheduled_at_iso: &(Utc::now() + Duration::minutes(10)).to_rfc3339(),
        },
        Utc::now(),
    )
    .await
    .unwrap();
    let old_ts = (Utc::now() - Duration::days(120))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE scheduled_messages SET posted_at = $1 WHERE id = $2")
        .bind(&old_ts)
        .bind(old_row.id)
        .execute(&pool)
        .await
        .unwrap();

    let retention = db::privacy::run_retention_cleanup(&pool, TEST_GUILD_ID, TEST_ARCHIVE_SECRET)
        .await
        .unwrap();
    assert_eq!(retention.scheduled_messages_pruned, 1);
}

#[tokio::test]
async fn paused_owner_can_see_existence_and_delete_without_resuming_or_reading_profile() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let uid = 777_100_041;
    let cookie = create_signed_member_session_cookie(&state, "sess-prof-paused", uid, true).await;
    let app = api::build_router(state);
    let profile = |method: &'static str| {
        Request::builder()
            .method(method)
            .uri("/api/member/profile")
            .header(header::COOKIE, &cookie)
            .header("x-requested-with", "fetch")
            .body(Body::empty())
            .unwrap()
    };
    db::profiles::upsert_profile(
        &pool,
        TEST_GUILD_ID,
        uid,
        &UpsertMemberProfileInput {
            display_name: "For my eyes".into(),
            location: Some("Secret city".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::privacy::add_restriction_for_guild(&pool, TEST_GUILD_ID, uid, "profile_data", None)
        .await
        .unwrap();
    for expected_exists in [true, false] {
        let resp = app.clone().oneshot(profile("GET")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["paused"], true);
        assert_eq!(body["has_saved_profile"], expected_exists);
        assert!(body["profile"].is_null());
        assert!(!body.to_string().contains("Secret city"));
        if expected_exists {
            let resp = app.clone().oneshot(profile("DELETE")).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
        }
    }
}

async fn profile_request(
    app: &axum::Router,
    cookie: &str,
    method: &str,
    query: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(format!("/api/member/profile{query}"))
                .header(header::COOKIE, cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(if body.is_null() {
                    Body::empty()
                } else {
                    Body::from(body.to_string())
                })
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let json =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    (status, json)
}

#[tokio::test]
async fn competing_web_and_discord_edits_do_not_overwrite_or_restore_deleted_profiles() {
    use db::profiles::{ProfileError, UpsertProfileModalInput, set_profile_timezone};
    use serde_json::{Value::Null, json};
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let uid = 777_100_042;
    let cookie = create_signed_member_session_cookie(&state, "profile-race", uid, true).await;
    let app = api::build_router(state);

    // Clearing a missing timezone should not create a community profile.
    set_profile_timezone(&pool, TEST_GUILD_ID, uid, "Fallback", None)
        .await
        .unwrap();
    let (status, initial) = profile_request(&app, &cookie, "GET", "", Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["user_id"], uid.to_string());
    let empty_version = initial["edit_version"].as_str().unwrap();
    assert_eq!(initial["has_saved_profile"], false);
    let first = json!({"display_name":"Alice", "bio":"Saved", "edit_version":empty_version});
    let (status, created) = profile_request(&app, &cookie, "PUT", "", first.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        profile_request(&app, &cookie, "PUT", "", first).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(created["user_id"], uid.to_string());
    let revision = created["edit_version"].as_str().unwrap();
    assert_ne!(revision, empty_version);

    set_profile_timezone(&pool, TEST_GUILD_ID, uid, "Fallback", Some("UTC"))
        .await
        .unwrap();
    let stale = json!({"display_name":"Stale", "edit_version":revision});
    let (status, _) = profile_request(&app, &cookie, "PUT", "", stale).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = profile_request(
        &app,
        &cookie,
        "DELETE",
        &format!("?edit_version={revision}"),
        Null,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (_, current) = profile_request(&app, &cookie, "GET", "", Null).await;
    assert_eq!(current["profile"]["bio"], "Saved");
    assert_eq!(current["profile"]["display_name"], "Alice");
    assert_eq!(current["profile"]["timezone"], "UTC");
    let revision = current["edit_version"].as_str().unwrap();
    let (status, removed) = profile_request(
        &app,
        &cookie,
        "DELETE",
        &format!("?edit_version={revision}"),
        Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["edit_version"], empty_version);
    let result = db::profiles::upsert_profile_modal_checked(
        &pool,
        TEST_GUILD_ID,
        uid,
        &UpsertProfileModalInput {
            display_name: "Stale".into(),
            ..Default::default()
        },
        Some(revision),
    )
    .await;
    assert!(matches!(result, Err(ProfileError::Conflict(_))));
    assert!(
        db::profiles::get_profile(&pool, TEST_GUILD_ID, uid)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn profile_shared_privacy_metadata_and_editability_follow_current_membership() {
    use serde_json::{Value::Null, json};
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let uid = 777_100_043;
    db::guilds::upsert_guild(&pool, TEST_GUILD_ID, "Home", None, true)
        .await
        .unwrap();
    let network = db::networks::create_network(
        &pool,
        &db::networks::CreateNetworkInput {
            name: "Sister servers".into(),
            slug: None,
            description: String::new(),
            share_tomato_economy: false,
            share_privacy_preferences: true,
            share_givebutter_supporters: false,
        },
        None,
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(&pool, TEST_GUILD_ID, Some(network.id), false)
        .await
        .unwrap();
    let cookie = create_signed_member_session_cookie(&state, "profile-member", uid, true).await;
    let app = api::build_router(state);
    let (status, saved) =
        profile_request(&app, &cookie, "PUT", "", json!({"display_name":"Alice"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["is_guild_member"], true);
    assert_eq!(saved["network_name"], "Sister servers");
    assert_eq!(saved["privacy_scope_shared"], true);
    db::sessions::upsert_session_guild_access(
        &pool,
        &db::sessions::hash_session_token("profile-member"),
        TEST_GUILD_ID,
        false,
        false,
        false,
        false,
    )
    .await
    .unwrap();
    let (status, former) = profile_request(&app, &cookie, "GET", "", Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(former["is_guild_member"], false);
    assert!(former["network_name"].is_null());
    assert_eq!(former["privacy_scope_shared"], false);
    let payload = json!({"display_name":"Stale", "birthday_month":4, "birthday_day":3});
    assert_eq!(
        profile_request(&app, &cookie, "PUT", "", payload).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        profile_request(&app, &cookie, "DELETE", "", Null).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn broken_birthday_settings_cannot_silently_allow_profile_updates() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let uid = 777_100_044;
    let cookie =
        create_signed_member_session_cookie(&state, "profile-failed-settings", uid, true).await;
    let app = api::build_router(state);
    sqlx::query("ALTER TABLE profile_birthday_settings RENAME TO temporarily_missing_settings")
        .execute(&pool)
        .await
        .unwrap();
    let (status, _) = profile_request(
        &app,
        &cookie,
        "PUT",
        "",
        serde_json::json!({"display_name":"No change"}),
    )
    .await;
    assert!(status.is_server_error());
    assert!(
        db::profiles::get_profile(&pool, TEST_GUILD_ID, uid)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn birthday_claim_rechecks_live_profile_opt_out_and_announcement_settings() {
    use wlm_discord_bot::bot::announcements::claim_birthdays_batch_atomic;
    let pool = test_pool().await;
    let gid = TEST_GUILD_ID;
    let settings = db::announcements::upsert_settings(
        &pool,
        gid,
        &db::announcements::UpdateProfileBirthdaySettings {
            scheduled_announcements_enabled: true,
            birthday_announcements_enabled: true,
            birthday_channel_id: Some(123_401),
            guild_timezone: "UTC".into(),
            birthday_announce_hour: 0,
            birthday_message_template: "Happy birthday {mentions}!".into(),
        },
    )
    .await
    .unwrap();
    let today = NaiveDate::from_ymd_opt(2026, 2, 28).unwrap();
    let batch = [
        777_100_050,
        777_100_051,
        777_100_052,
        777_100_053,
        777_100_054,
    ];
    for uid in batch {
        db::profiles::upsert_profile(
            &pool,
            gid,
            uid,
            &UpsertMemberProfileInput {
                display_name: format!("Member {uid}"),
                birthday_month: Some(2),
                birthday_day: Some(29),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    db::privacy::add_restriction_for_guild(&pool, gid, batch[0], "birthday_announcements", None)
        .await
        .unwrap();
    db::privacy::add_restriction_for_guild(&pool, gid, batch[1], "profile_data", None)
        .await
        .unwrap();
    db::profiles::delete_profile(&pool, gid, batch[2])
        .await
        .unwrap();
    db::profiles::upsert_profile(
        &pool,
        gid,
        batch[3],
        &UpsertMemberProfileInput {
            display_name: "Changed date".into(),
            birthday_month: Some(3),
            birthday_day: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut old = settings.clone();
    old.birthday_channel_id = Some(123_402);
    assert!(
        claim_birthdays_batch_atomic(&pool, gid, &batch, today, &old, true)
            .await
            .unwrap()
            .is_empty()
    );
    let claimed = claim_birthdays_batch_atomic(&pool, gid, &batch, today, &settings, true)
        .await
        .unwrap();
    assert_eq!(claimed, vec![batch[4]]);
    assert!(
        claim_birthdays_batch_atomic(&pool, gid, &batch, today, &settings, true)
            .await
            .unwrap()
            .is_empty()
    );
}
