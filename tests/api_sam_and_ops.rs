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
use wlm_discord_bot::db::sam::{DEFAULT_HISTORY_RETENTION_DAYS, UpsertSamReport};
use wlm_discord_bot::state::AppState;

use common::{TempPathGuard, create_signed_session_cookie, test_pool};

#[tokio::test]
async fn sessions_sam_history_csv_welcome_wagon_and_online_backup_api() {
    let pool = test_pool().await;
    let tmp_log_dir = TempPathGuard(std::env::temp_dir().join(format!(
        "wlm-api-backup-logs-{}-{:x}",
        std::process::id(),
        rand::random::<u32>()
    )));
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let channel_id: u64 = 987_654_321_012_345_678;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("BOT_OWNER_IDS".into(), "5001".into());
    env.insert("WELCOME_WAGON_ROLE_ID".into(), "444444444443".into());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "444444444444".into());
    env.insert(
        "LOG_DIR".into(),
        tmp_log_dir.path().to_string_lossy().into_owned(),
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

    let admin_cookie_1 =
        create_signed_session_cookie(&state, "secret-token-admin-1", 5001, true, true, true).await;
    let admin_cookie_2 =
        create_signed_session_cookie(&state, "secret-token-admin-second", 5001, true, true, true)
            .await;
    let mod_cookie =
        create_signed_session_cookie(&state, "secret-token-mod-1", 5002, false, true, false).await;

    // Seed two historical SAM appraisal runs (score 45 -> 55, so delta = +10) plus current report
    let report_v1 = UpsertSamReport {
        channel_id,
        guild_id,
        channel_name: "  =cmd|' /C calc'!A0".into(),
        category_name: "+Malicious".into(),
        has_topic: true,
        has_pinned_messages: false,
        naming_convention_ok: true,
        permissions_ok: true,
        last_message_at: None,
        message_count_14d: 8,
        is_underutilized: true,
        health_score: 45,
        updated_at: Utc::now().to_rfc3339(),
    };
    let report_v2 = UpsertSamReport {
        message_count_14d: 12,
        health_score: 55,
        ..report_v1.clone()
    };
    db::sam::record_appraisal_run(
        &pool,
        guild_id,
        "scheduled",
        &[report_v1],
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();
    db::sam::upsert_report(&pool, &report_v2).await.unwrap();
    db::sam::record_appraisal_run(
        &pool,
        guild_id,
        "dashboard:tester",
        &[report_v2],
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();

    db::graduations::enqueue_graduation(&pool, guild_id, 666_777_888, Some(5001))
        .await
        .unwrap();

    let router = api::build_router(state);

    // Pre-migration session rows with NULL public_id get opaque backfilled IDs (never raw token prefix!)
    sqlx::query(
        r#"
        INSERT INTO sessions (id, public_id, user_id, username, display_name, is_admin, is_moderator, is_welcome_wagon, expires_at)
        VALUES ('super-secret-legacy-cookie-value', NULL, 5001, 'legacy', 'Legacy', TRUE, TRUE, TRUE, $1)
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
    let admin_sessions = sess_json["sessions"].as_array().unwrap();
    assert_eq!(admin_sessions.len(), 2);
    let admin_second_public_id = admin_sessions
        .iter()
        .find(|s| s["is_current"] == false)
        .expect("admin should have a non-current second session")["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    let mod_sessions_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/sessions")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_sessions_resp.status(), StatusCode::OK);
    let mod_sess_json: serde_json::Value = serde_json::from_slice(
        &mod_sessions_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    let mod_public_id = mod_sess_json["sessions"][0]["session_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Revoke other -> 404; revoke own second -> 200; admin force-revoke mod -> 200
    let revoke_other = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/auth/sessions/{mod_public_id}"))
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke_other.status(), StatusCode::NOT_FOUND);

    let revoke_own = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/auth/sessions/{admin_second_public_id}"))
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

    let revoke_tok = common::request_test_step_up_token(
        &router,
        None,
        &admin_cookie_1,
        "session_revoke",
        "5002",
    )
    .await;
    let force_revoke = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/admin/sessions/user/5002")
                .header(header::COOKIE, &admin_cookie_1)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &revoke_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(force_revoke.status(), StatusCode::OK);

    // 2. SAM reports (with score_delta & history_run_count), history endpoints, and CSV export
    let sam_reports_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/sam/reports")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sam_reports_resp.status(), StatusCode::OK);
    let sam_json: serde_json::Value = serde_json::from_slice(
        &sam_reports_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(sam_json["history_run_count"], 2);
    assert!(sam_json.get("sheets_configured").is_none());
    assert_eq!(sam_json["reports"][0]["health_score"], 55);
    assert_eq!(sam_json["reports"][0]["score_delta"], 10);
    assert!(
        sam_json["reports"][0]
            .get("moderation_actions_14d")
            .is_none()
    );

    let sam_hist = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/sam/history?limit=10")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sam_hist.status(), StatusCode::OK);
    let sh_json: serde_json::Value =
        serde_json::from_slice(&sam_hist.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(sh_json["runs"].as_array().unwrap().len(), 2);
    assert_eq!(sh_json["runs"][0]["triggered_by"], "dashboard:tester");

    let ch_hist = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/sam/channels/{channel_id}/history?limit=10"))
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ch_hist.status(), StatusCode::OK);
    let ch_json: serde_json::Value =
        serde_json::from_slice(&ch_hist.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(ch_json["channel_id"], channel_id.to_string());
    assert_eq!(ch_json["history"].as_array().unwrap().len(), 2);
    assert_eq!(ch_json["history"][0]["health_score"], 55);
    assert_eq!(ch_json["history"][1]["health_score"], 45);
    assert!(
        ch_json["history"][0]
            .get("moderation_actions_14d")
            .is_none()
    );

    let bad_ch_hist = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/sam/channels/0/history")
                .header(header::COOKIE, &admin_cookie_1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_ch_hist.status(), StatusCode::BAD_REQUEST);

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
    assert!(!csv_str.contains("Moderation Actions"));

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
        "application/json"
    );
    assert_eq!(
        backup_resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store"
    );
    let backup_bytes = backup_resp.into_body().collect().await.unwrap().to_bytes();
    let backup_json: serde_json::Value =
        serde_json::from_slice(&backup_bytes).expect("backup should be valid JSON");
    assert_eq!(backup_json["format"], "wlm-discord-bot-postgres-backup-v1");
    assert_eq!(backup_json["sessions_excluded"], true);
    assert!(backup_json["tables"].get("sessions").is_none());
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
    drop(tmp_log_dir);
}
