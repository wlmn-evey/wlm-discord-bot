mod common;

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::qa::QaSettingsUpdate;
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 555_000_000_000_000_001;
const MEMBER_ID: u64 = 555_000_000_000_000_111;
const MOD_ID: u64 = 555_000_000_000_000_222;
const ADMIN_ID: u64 = 555_000_000_000_000_333;

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "privacy-test-session-secret-0123456789abcdef".into(),
    );
    env.insert(
        "PUBLIC_DSR_FORM_URL".into(),
        "https://wlm.example.com/privacy/request".into(),
    );
    env.insert(
        "PUBLIC_QA_API_KEY".into(),
        "qa-key-for-privacy-tests".into(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(json) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn public_policy_and_dsr_form_are_idempotent_sanitized_and_rate_limited() {
    let state = test_state().await;
    let app = build_router(state.clone());

    // Public policy works without auth
    let (status, _, body) =
        send_req(&app, Method::GET, "/api/public/privacy/policy", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let policy: Value = serde_json::from_str(&body).unwrap();
    assert!(!policy["sections"].as_array().unwrap().is_empty());
    assert!(
        policy["opt_out_persistence_notice"]
            .as_str()
            .unwrap()
            .contains("does not delete")
    );

    // Public DSR schema uses plain-English labels + descriptions
    let (status, _, body) =
        send_req(&app, Method::GET, "/api/public/privacy/request", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let schema: Value = serde_json::from_str(&body).unwrap();
    let types = schema["request_types"].as_array().unwrap();
    assert_eq!(types.len(), 6);
    assert!(types.iter().all(|t| {
        !t["label"].as_str().unwrap().is_empty() && !t["description"].as_str().unwrap().is_empty()
    }));

    // First submission creates DSR with control characters stripped
    let payload = serde_json::json!({
        "discord_user_id": MEMBER_ID.to_string(),
        "discord_username": "member\u{0000}name",
        "request_type": "access",
        "notes": "Please send my data\u{0007}\u{001b} thanks"
    });
    let (s1, _, b1) = send_req(
        &app,
        Method::POST,
        "/api/public/privacy/request",
        None,
        Some(payload.clone()),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);

    // Duplicate open submission returns identical 201 confirmation (anti-enumeration)
    let (s2, _, b2) = send_req(
        &app,
        Method::POST,
        "/api/public/privacy/request",
        None,
        Some(payload),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);
    assert_eq!(b1, b2);

    // Verify only 1 DSR row exists in DB and control chars were stripped
    let (rows, total) = db::privacy::list_dsrs(&state.pool, GUILD_ID, None, 25, 0)
        .await
        .unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows[0].discord_username.as_deref(), Some("membername"));
    assert_eq!(rows[0].requester_notes, "Please send my data thanks");

    // 3rd request allowed, 4th rate limited (3/hr per client)
    let p3 = serde_json::json!({
        "discord_user_id": MEMBER_ID.to_string(),
        "request_type": "erasure"
    });
    let (s3, _, _) = send_req(
        &app,
        Method::POST,
        "/api/public/privacy/request",
        None,
        Some(p3),
    )
    .await;
    assert_eq!(s3, StatusCode::CREATED);

    let p4 = serde_json::json!({
        "discord_user_id": MEMBER_ID.to_string(),
        "request_type": "rectification"
    });
    let (s4, _, b4) = send_req(
        &app,
        Method::POST,
        "/api/public/privacy/request",
        None,
        Some(p4),
    )
    .await;
    assert_eq!(s4, StatusCode::TOO_MANY_REQUESTS);
    assert!(b4.contains("rate_limited"));
}

#[tokio::test]
async fn member_opt_out_blocks_public_qa_and_self_service_export_and_erasure_work() {
    let state = test_state().await;
    let app = build_router(state.clone());

    // Enable public Q&A API & seed category
    db::qa::upsert_settings(
        &state.pool,
        GUILD_ID,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: false,
            forum_auto_archive_on_close: false,
            escalation_enabled: false,
            xp_awards_enabled: false,
            xp_accepted_answer: 50,
            xp_highly_voted_question: 25,
            xp_highly_voted_answer: 30,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 5,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();
    let cat = db::qa::create_category(&state.pool, GUILD_ID, "General", None, 1, None, ADMIN_ID)
        .await
        .unwrap();

    // Seed personal + community + safety records for MEMBER_ID
    db::levels::set_user_xp(&state.pool, MEMBER_ID, GUILD_ID, 250)
        .await
        .unwrap();
    db::notes::add_note(
        &state.pool,
        GUILD_ID,
        MEMBER_ID,
        MOD_ID,
        "ModUser",
        "CONFIDENTIAL_STAFF_NOTE_ONLY",
    )
    .await
    .unwrap();
    db::warnings::add_user_warning(
        &state.pool,
        GUILD_ID,
        MEMBER_ID,
        Some(123_456_789_012_345_678),
        MOD_ID,
        "=CMD|' /C calc'!A0 safety warning",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let q = db::qa::ask_question(
        &state.pool,
        GUILD_ID,
        MEMBER_ID,
        cat.id,
        "How does privacy work?",
        "Detailed question body about privacy controls.",
        &[],
        true,
    )
    .await
    .unwrap();
    db::suggestions::submit_suggestion(
        &state.pool,
        GUILD_ID,
        MEMBER_ID,
        "bot",
        "Add dark mode everywhere",
        "Detailed suggestion body for dark mode across every panel.",
        true,
    )
    .await
    .unwrap();

    let member_cookie =
        create_signed_member_session_cookie(&state, "member-sess-privacy-1", MEMBER_ID, true).await;

    // Opt out of Q&A participation via member API
    let (status, _, body) = send_req(
        &app,
        Method::POST,
        "/api/member/privacy/restrictions",
        Some(&member_cookie),
        Some(serde_json::json!({ "restriction_type": "qa_participation" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Opted-out member cannot submit a Public Q&A question (fail-closed)
    let (status, _, body) = send_req(
        &app,
        Method::POST,
        "/api/public/qa/questions",
        Some(&member_cookie),
        Some(serde_json::json!({
            "category_id": cat.id,
            "title": "Blocked question",
            "body": "Should fail while opted out of qa_participation"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("privacy_restricted"));

    // Grant consent & verify state
    let (status, _, _) = send_req(
        &app,
        Method::POST,
        "/api/member/privacy/consents",
        Some(&member_cookie),
        Some(serde_json::json!({ "consent_type": "data_processing" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _, state_body) = send_req(
        &app,
        Method::GET,
        "/api/member/privacy/state",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let state_json: Value = serde_json::from_str(&state_body).unwrap();
    assert_eq!(state_json["restrictions"].as_array().unwrap().len(), 1);
    assert_eq!(state_json["consents"].as_array().unwrap().len(), 1);

    // JSON export includes member data and NEVER leaks internal staff notes
    let (status, ct, json_export) = send_req(
        &app,
        Method::GET,
        "/api/member/privacy/export?format=json",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(ct.contains("application/json"));
    assert!(json_export.contains("How does privacy work?"));
    assert!(!json_export.contains("CONFIDENTIAL_STAFF_NOTE_ONLY"));

    // CSV export escapes leading formula characters (`=CMD...` -> `'=CMD...`)
    let (status, ct, csv_export) = send_req(
        &app,
        Method::GET,
        "/api/member/privacy/export?format=csv",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(ct.contains("text/csv"));
    assert!(csv_export.contains("'=CMD"));
    assert!(!csv_export.contains("CONFIDENTIAL_STAFF_NOTE_ONLY"));

    // Preview self-delete does NOT delete anything yet
    let (status, _, prev_body) = send_req(
        &app,
        Method::POST,
        "/api/member/privacy/delete",
        Some(&member_cookie),
        Some(serde_json::json!({ "confirm": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prev: Value = serde_json::from_str(&prev_body).unwrap();
    assert_eq!(prev["deleted"], false);
    assert!(prev["summary"]["total_deleted"].as_i64().unwrap() >= 3);
    assert!(prev["summary"]["total_anonymized"].as_i64().unwrap() >= 2);
    assert!(prev["summary"]["total_exempt"].as_i64().unwrap() >= 1);

    // Execute self-delete atomically erases personal data, redacts Q&A, preserves safety warning
    let (status, _, del_body) = send_req(
        &app,
        Method::POST,
        "/api/member/privacy/delete",
        Some(&member_cookie),
        Some(serde_json::json!({ "confirm": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{del_body}");
    let del: Value = serde_json::from_str(&del_body).unwrap();
    assert_eq!(del["deleted"], true);

    // Session was wiped by erasure -> subsequent member call returns 401
    let (status, _, _) = send_req(
        &app,
        Method::GET,
        "/api/member/privacy/state",
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Q&A question is redacted & anonymized
    let updated_q = db::qa::get_question(&state.pool, GUILD_ID, q.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated_q.author_id, 0);
    assert_eq!(updated_q.title, "[redacted]");

    // Safety warning is preserved (legal exemption)
    let warnings = db::warnings::list_user_warnings(&state.pool, GUILD_ID, MEMBER_ID, 20)
        .await
        .unwrap();
    assert_eq!(warnings.len(), 1);
}

#[tokio::test]
async fn admin_dsr_workflow_enforces_rbac_verification_erasure_guard_and_fail_closed_retention() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "mod-sess-privacy-1", MOD_ID, false, true, false)
            .await;
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-sess-privacy-1", ADMIN_ID, true, true, false)
            .await;

    // Non-admin moderator is rejected with 403
    let (status, _, _) = send_req(
        &app,
        Method::GET,
        "/api/admin/privacy/dsrs",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Seed an erasure DSR + member XP
    db::levels::set_user_xp(&state.pool, MEMBER_ID, GUILD_ID, 120)
        .await
        .unwrap();
    let (dsr, _) = db::privacy::submit_dsr(
        &state.pool,
        GUILD_ID,
        MEMBER_ID,
        Some("subject_user"),
        "erasure",
        Some("Please remove my data"),
    )
    .await
    .unwrap();

    // Admin list masks Discord ID
    let (status, _, list_body) = send_req(
        &app,
        Method::GET,
        "/api/admin/privacy/dsrs",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list_json: Value = serde_json::from_str(&list_body).unwrap();
    let masked = list_json["requests"][0]["masked_user_id"].as_str().unwrap();
    assert!(masked.contains("****"));
    assert!(!masked.contains(&MEMBER_ID.to_string()));

    // Export before identity verification is blocked with 409
    let (status, _, _) = send_req(
        &app,
        Method::GET,
        &format!("/api/admin/privacy/dsrs/{}/export", dsr.id),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // PATCH cannot manually complete an erasure DSR
    let (status, _, _) = send_req(
        &app,
        Method::PATCH,
        &format!("/api/admin/privacy/dsrs/{}", dsr.id),
        Some(&admin_cookie),
        Some(serde_json::json!({ "status": "completed" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Verify identity -> unlocks export and erasure execution
    let (status, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/verify-identity", dsr.id),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _, _) = send_req(
        &app,
        Method::GET,
        &format!("/api/admin/privacy/dsrs/{}/export?format=json", dsr.id),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Execute erasure with confirm=true completes DSR and clears XP
    let (status, _, exec_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr.id),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{exec_body}");
    let exec_json: Value = serde_json::from_str(&exec_body).unwrap();
    assert_eq!(exec_json["executed"], true);

    let updated = db::privacy::get_dsr(&state.pool, GUILD_ID, dsr.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.status, "completed");

    // Backdate completed_at beyond default 365-day archive threshold and test retention sweep
    let old_ts = (Utc::now() - Duration::days(400))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE data_subject_requests SET completed_at = $1 WHERE id = $2")
        .bind(&old_ts)
        .bind(dsr.id)
        .execute(&state.pool)
        .await
        .unwrap();

    // Seed a 2nd old DSR whose archive row is deliberately tampered with (fail-closed test)
    let (tampered_dsr, _) =
        db::privacy::submit_dsr(&state.pool, GUILD_ID, MEMBER_ID + 1, None, "access", None)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE data_subject_requests SET status = 'completed', completed_at = $1 WHERE id = $2",
    )
    .bind(&old_ts)
    .bind(tampered_dsr.id)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        r#"INSERT INTO dsr_compliance_archive
           (original_dsr_id, user_id_hash, request_type, final_status, identity_verified, requested_at, completed_at, archived_at)
           VALUES ($1, 'tampered_wrong_hash', 'access', 'completed', FALSE, $2, $2, $2)"#,
    )
    .bind(tampered_dsr.id)
    .bind(&old_ts)
    .execute(&state.pool)
    .await
    .unwrap();

    let (status, _, ret_body) = send_req(
        &app,
        Method::POST,
        "/api/admin/privacy/retention/run",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{ret_body}");
    let ret: Value = serde_json::from_str(&ret_body).unwrap();
    assert_eq!(ret["dsrs_archived"], 1);
    assert_eq!(ret["dsrs_skipped_integrity"], 1);

    // Clean DSR was archived & removed from live table; tampered DSR was preserved fail-closed!
    assert!(
        db::privacy::get_dsr(&state.pool, GUILD_ID, dsr.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::privacy::get_dsr(&state.pool, GUILD_ID, tampered_dsr.id)
            .await
            .unwrap()
            .is_some()
    );

    // Compliance archive endpoint lists the archived entries
    let (status, _, arch_body) = send_req(
        &app,
        Method::GET,
        "/api/admin/privacy/dsr-archive",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let arch: Value = serde_json::from_str(&arch_body).unwrap();
    assert_eq!(arch["total"], 2);
}
