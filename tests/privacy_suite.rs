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
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".into(),
        "privacy-archive-hmac-secret-0123456789abcdef0123456789".into(),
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

    // Embedded NUL bytes are rejected upfront with 400 Bad Request by the API NUL-byte middleware
    let nul_payload = serde_json::json!({
        "discord_user_id": MEMBER_ID.to_string(),
        "discord_username": "member\u{0000}name",
        "request_type": "access",
        "notes": "Please send my data"
    });
    let (s_nul, _, _) = send_req(
        &app,
        Method::POST,
        "/api/public/privacy/request",
        None,
        Some(nul_payload),
    )
    .await;
    assert_eq!(s_nul, StatusCode::BAD_REQUEST);

    // First valid submission creates DSR with non-NUL control characters stripped
    let payload = serde_json::json!({
        "discord_user_id": MEMBER_ID.to_string(),
        "discord_username": "member\u{0007}name",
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
        Some(serde_json::json!({ "confirm": false, "scope": "all" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let prev: Value = serde_json::from_str(&prev_body).unwrap();
    assert_eq!(prev["deleted"], false);
    assert!(prev["summary"]["total_deleted"].as_i64().unwrap() >= 3);
    assert!(prev["summary"]["total_anonymized"].as_i64().unwrap() >= 2);
    assert!(prev["summary"]["total_exempt"].as_i64().unwrap() >= 1);

    for (body, expected) in [
        (serde_json::json!({"confirm":true}), StatusCode::BAD_REQUEST),
        (
            serde_json::json!({"confirm":true,"scope":null}),
            StatusCode::BAD_REQUEST,
        ),
        (
            serde_json::json!({"confirm":true,"scope":"network"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            serde_json::json!({"confirm":true,"scope":"guld"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            serde_json::json!({"confirm":true,"scope":"all"}),
            StatusCode::CONFLICT,
        ),
        (
            serde_json::json!({"confirm":true,"scope":"guild","preview_token":prev["preview_token"]}),
            StatusCode::CONFLICT,
        ),
    ] {
        let (code, _, _) = send_req(
            &app,
            Method::POST,
            "/api/member/privacy/delete",
            Some(&member_cookie),
            Some(body),
        )
        .await;
        assert_eq!(code, expected);
    }

    // Execute self-delete atomically erases personal data, redacts Q&A, preserves safety warning
    let (status, _, del_body) = send_req(
        &app,
        Method::POST,
        "/api/member/privacy/delete",
        Some(&member_cookie),
        Some(serde_json::json!({ "confirm": true, "scope": "all", "preview_token": prev["preview_token"] })),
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
    let step_up_tok = common::request_test_step_up_token(
        &app,
        None,
        &admin_cookie,
        "privacy_erasure",
        &dsr.id.to_string(),
    )
    .await;
    let (status, _, exec_body) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr.id),
        Some(&admin_cookie),
        Some(serde_json::json!({ "step_up_token": step_up_tok })),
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
           (guild_id, original_dsr_id, user_id_hash, request_type, final_status, identity_verified, requested_at, completed_at, archived_at)
           VALUES ($1, $2, 'tampered_wrong_hash', 'access', 'completed', FALSE, $3, $3, $3)"#,
    )
    .bind(GUILD_ID as i64)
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

#[tokio::test]
async fn erasure_c1_two_modal_answers_votes_coverage_dsr_notes_and_guild_scoped_retention() {
    let state = test_state().await;
    let app = build_router(state.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-c1-privacy", ADMIN_ID, true, true, false).await;

    let guild_b: u64 = 555_000_000_000_000_999;
    let user_a: u64 = 555_000_000_000_001_001;
    let user_b: u64 = 555_000_000_000_001_002;
    let owner_u: u64 = 555_000_000_000_001_003;

    // 1. CRITICAL C1 regression: TWO members submit modal answers to the SAME Q&A question.
    // Erasing BOTH must succeed without violating idx_qa_answers_modal_unique_author (23505)!
    let cat = db::qa::create_category(&state.pool, GUILD_ID, "Help", None, 1, None, ADMIN_ID)
        .await
        .unwrap();
    let q = db::qa::ask_question(
        &state.pool,
        GUILD_ID,
        owner_u,
        cat.id,
        "Shared question for C1 modal erasure test",
        "Detailed question body with two modal respondents.",
        &[],
        true,
    )
    .await
    .unwrap();

    let (ans_a_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO qa_answers (question_id, guild_id, author_id, show_author_name, body, status, source)
        VALUES ($1, $2, $3, TRUE, 'Answer from member A', 'approved', 'modal')
        RETURNING id
        "#,
    )
    .bind(q.id)
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    let (ans_b_id,): (i64,) = sqlx::query_as(
        r#"
        INSERT INTO qa_answers (question_id, guild_id, author_id, show_author_name, body, status, source)
        VALUES ($1, $2, $3, TRUE, 'Answer from member B', 'approved', 'modal')
        RETURNING id
        "#,
    )
    .bind(q.id)
    .bind(GUILD_ID as i64)
    .bind(user_b as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();

    // Seed vote from user_a on q & ans_b, plus suggestion vote, qa_xp_awards, member_notes,
    // moderation_appeals, temp_bans, goose_activity, ask_mod_threads, graduation_queue, and
    // donation_claim_audit_events so we verify complete GDPR export & erasure coverage!
    sqlx::query(
        "INSERT INTO qa_votes (voter_id, target_type, target_id, guild_id, value) VALUES ($1, 'question', $2, $3, 1)",
    )
    .bind(user_a as i64)
    .bind(q.id)
    .bind(GUILD_ID as i64)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE qa_questions SET vote_score = 1 WHERE id = $1")
        .bind(q.id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO qa_votes (voter_id, target_type, target_id, guild_id, value) VALUES ($1, 'answer', $2, $3, 1)",
    )
    .bind(user_a as i64)
    .bind(ans_b_id)
    .bind(GUILD_ID as i64)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE qa_answers SET vote_score = 1 WHERE id = $1")
        .bind(ans_b_id)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO qa_xp_awards (guild_id, user_id, award_kind, target_id, xp_amount) VALUES ($1, $2, 'accepted_answer', $3, 50)",
    )
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .bind(ans_a_id)
    .execute(&state.pool)
    .await
    .unwrap();
    db::notes::add_note(&state.pool, GUILD_ID, user_a, MOD_ID, "Mod", "Member note")
        .await
        .unwrap();
    let (case_id,): (i64,) = sqlx::query_as(
        "INSERT INTO moderation_logs (guild_id, action, target_user_id, moderator_id, reason) VALUES ($1, 'temp_ban', $2, $3, 'rule') RETURNING id",
    )
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .bind(MOD_ID as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    let future_ts = (Utc::now() + Duration::days(3))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        "INSERT INTO moderation_appeals (guild_id, case_id, appellant_id, original_moderator_id, action, reason, timeout_at) VALUES ($1, $2, $3, $4, 'temp_ban', 'my appeal text', $5)",
    )
    .bind(GUILD_ID as i64)
    .bind(case_id)
    .bind(user_a as i64)
    .bind(MOD_ID as i64)
    .bind(&future_ts)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO temp_bans (guild_id, user_id, case_id, moderator_id, reason, expires_at) VALUES ($1, $2, $3, $4, 'cooling off', $5)",
    )
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .bind(case_id)
    .bind(MOD_ID as i64)
    .bind(&future_ts)
    .execute(&state.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO goose_activity (guild_id, user_id) VALUES ($1, $2)")
        .bind(GUILD_ID as i64)
        .bind(user_a as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO level_coin_rewards_claimed (guild_id, user_id, level, coins_awarded) VALUES ($1, $2, 5, 50)",
    )
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .execute(&state.pool)
    .await
    .unwrap();
    db::graduations::enqueue_graduation(&state.pool, GUILD_ID, owner_u, Some(user_a))
        .await
        .unwrap();
    let test_email_hash = "a".repeat(64);
    sqlx::query(
        "INSERT INTO donation_claim_audit_events (guild_id, member_id, event_type, email_hash, detail_json) VALUES ($1, $2, 'claim.test', $3, '{}')",
    )
    .bind(GUILD_ID as i64)
    .bind(user_a as i64)
    .bind(&test_email_hash)
    .execute(&state.pool)
    .await
    .unwrap();

    // Export includes qa_xp_awards, temp_bans, goose_activity, and level_coin_rewards_claimed with zero warnings!
    let export_a = db::privacy::export_member_data(&state.pool, user_a)
        .await
        .unwrap();
    assert!(export_a.warnings.is_empty());
    assert_eq!(
        export_a.sections["qa_xp_awards"].as_array().unwrap().len(),
        1
    );
    assert_eq!(export_a.sections["temp_bans"].as_array().unwrap().len(), 1);
    assert_eq!(
        export_a.sections["goose_activity"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        export_a.sections["level_coin_rewards_claimed"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Erase user_a AND user_b -> both MUST succeed without 23505!
    let sum_a = db::privacy::execute_member_erasure(&state.pool, user_a)
        .await
        .expect("first modal answerer erasure must succeed");
    assert!(
        sum_a
            .steps
            .iter()
            .any(|s| s.category == "level_coin_rewards_claimed" && s.row_count == 1)
    );
    assert!(
        sum_a
            .steps
            .iter()
            .any(|s| s.category == "qa_xp_awards" && s.row_count == 1)
    );
    assert!(
        sum_a
            .steps
            .iter()
            .any(|s| s.category == "member_notes" && s.row_count == 1)
    );
    assert!(
        sum_a
            .steps
            .iter()
            .any(|s| s.category == "moderation_appeals" && s.row_count == 1)
    );
    assert!(
        sum_a
            .steps
            .iter()
            .any(|s| s.category == "temp_bans" && s.action == "exempt" && s.row_count == 1)
    );

    let _sum_b = db::privacy::execute_member_erasure(&state.pool, user_b)
        .await
        .expect("C1 regression: second modal answerer on same question must erase without 23505!");

    // Both modal answers are now anonymized (author_id = 0) and vote counters recomputed to 0!
    let (anon_count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM qa_answers WHERE question_id = $1 AND source = 'modal' AND author_id = 0 AND body = '[redacted]'",
    )
    .bind(q.id)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert_eq!(anon_count, 2);

    let (q_score,): (i64,) = sqlx::query_as("SELECT vote_score FROM qa_questions WHERE id = $1")
        .bind(q.id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        q_score, 0,
        "question vote_score must be recomputed after voter erasure"
    );

    let (ans_b_score,): (i64,) = sqlx::query_as("SELECT vote_score FROM qa_answers WHERE id = $1")
        .bind(ans_b_id)
        .fetch_one(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        ans_b_score, 0,
        "answer vote_score must be recomputed after voter erasure"
    );

    // Residual PII scrubbed
    let (grad_req,): (Option<i64>,) = sqlx::query_as(
        "SELECT requested_by FROM graduation_queue WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(GUILD_ID as i64)
    .bind(owner_u as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    assert!(grad_req.is_none());

    let (audit_hash_left,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM donation_claim_audit_events WHERE email_hash = $1")
            .bind(&test_email_hash)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(audit_hash_left, 0);

    // 2. Multi-guild DSR isolation & finalized DSR admin-note-only update vs status reopen!
    let (dsr_a, created_a) =
        db::privacy::submit_dsr(&state.pool, GUILD_ID, owner_u, None, "erasure", None)
            .await
            .unwrap();
    let (dsr_b, created_b) =
        db::privacy::submit_dsr(&state.pool, guild_b, owner_u, None, "erasure", None)
            .await
            .unwrap();
    assert!(created_a && created_b && dsr_a.id != dsr_b.id);

    // Verify & execute erasure DSR in GUILD_ID
    let (st_v, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/verify-identity", dsr_a.id),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_v, StatusCode::OK);
    let step_up_tok = common::request_test_step_up_token(
        &app,
        None,
        &admin_cookie,
        "privacy_erasure",
        &dsr_a.id.to_string(),
    )
    .await;
    let (st_e, _, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr_a.id),
        Some(&admin_cookie),
        Some(serde_json::json!({ "step_up_token": step_up_tok })),
    )
    .await;
    assert_eq!(st_e, StatusCode::OK);

    // Admin-note-only update on completed erasure DSR succeeds (200 OK), status reopen fails (409)!
    let (st_note, _, note_body) = send_req(
        &app,
        Method::PATCH,
        &format!("/api/admin/privacy/dsrs/{}", dsr_a.id),
        Some(&admin_cookie),
        Some(serde_json::json!({ "admin_notes": "Follow-up compliance note" })),
    )
    .await;
    assert_eq!(st_note, StatusCode::OK, "body={note_body}");

    let (st_reopen, _, _) = send_req(
        &app,
        Method::PATCH,
        &format!("/api/admin/privacy/dsrs/{}", dsr_a.id),
        Some(&admin_cookie),
        Some(serde_json::json!({ "status": "in_progress", "admin_notes": "reopen" })),
    )
    .await;
    assert_eq!(st_reopen, StatusCode::CONFLICT);

    // 3. Cross-guild SAM retention isolation + goose_activity & claim audit pruning!
    let old_ts = (Utc::now() - Duration::days(200))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    for g in [GUILD_ID, guild_b] {
        let (run_id,): (i64,) = sqlx::query_as(
            "INSERT INTO sam_appraisal_runs (guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at) VALUES ($1, 1, 80.0, 0, 'test', $2) RETURNING id",
        )
        .bind(g as i64)
        .bind(&old_ts)
        .fetch_one(&state.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO sam_report_history (run_id, guild_id, channel_id, channel_name, category_name, health_score, message_count_14d, moderation_actions_14d, is_underutilized, recorded_at) VALUES ($1, $2, 12345, 'ch', 'cat', 80, 10, 0, FALSE, $3)",
        )
        .bind(run_id)
        .bind(g as i64)
        .bind(&old_ts)
        .execute(&state.pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO goose_activity (guild_id, user_id, last_active_at) VALUES ($1, $2, $3)",
    )
    .bind(GUILD_ID as i64)
    .bind(owner_u as i64)
    .bind(&old_ts)
    .execute(&state.pool)
    .await
    .unwrap();

    let ret = db::privacy::run_retention_cleanup(
        &state.pool,
        GUILD_ID,
        "privacy-archive-hmac-secret-0123456789abcdef0123456789",
    )
    .await
    .unwrap();
    assert_eq!(ret.sam_history_pruned, 1);
    assert_eq!(ret.goose_activity_pruned, 1);

    // Guild B's SAM run and history MUST remain untouched!
    let (guild_b_runs,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM sam_appraisal_runs WHERE guild_id = $1")
            .bind(guild_b as i64)
            .fetch_one(&state.pool)
            .await
            .unwrap();
    assert_eq!(guild_b_runs, 1);

    // 4. Decision 4A (`PRIV-02`): When PRIVACY_ARCHIVE_HASH_SECRET is unset, retention succeeds
    //    (200 OK) with `dsr_archive_skipped_missing_secret = true` while operational cleanup Steps
    //    2–12 still execute, and settings reports `archive_hash_secret_configured = false`!
    let mut no_secret_env = HashMap::new();
    no_secret_env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    no_secret_env.insert(
        "SESSION_SECRET".into(),
        "privacy-no-archive-secret-0123456789abcdef".into(),
    );
    let no_secret_state = AppState::new(
        state.pool.clone(),
        AppConfig::from_map(&no_secret_env),
        vec![],
        CancellationToken::new(),
    );
    let no_secret_admin = create_signed_session_cookie(
        &no_secret_state,
        "admin-no-secret",
        ADMIN_ID,
        true,
        true,
        false,
    )
    .await;
    let no_secret_app = build_router(no_secret_state);
    let (st_cfg, _, cfg_body) = send_req(
        &no_secret_app,
        Method::GET,
        "/api/admin/privacy/settings",
        Some(&no_secret_admin),
        None,
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);
    let cfg_json: serde_json::Value = serde_json::from_str(&cfg_body).unwrap();
    assert_eq!(cfg_json["archive_hash_secret_configured"], false);

    // Seed an old SAM history row to prove operational cleanup Steps 2-12 still run without secret!
    let (old_run_id_2,): (i64,) = sqlx::query_as(
        "INSERT INTO sam_appraisal_runs (guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at) VALUES ($1, 1, 55.0, 0, 'test', '2020-01-01T00:00:00Z') RETURNING id",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&state.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sam_report_history (run_id, guild_id, channel_id, channel_name, category_name, health_score, message_count_14d, moderation_actions_14d, is_underutilized, recorded_at) VALUES ($1, $2, 102, 'old-channel-4a', 'cat', 55, 5, 0, FALSE, '2020-01-01T00:00:00Z')",
    )
    .bind(old_run_id_2)
    .bind(GUILD_ID as i64)
    .execute(&state.pool)
    .await
    .unwrap();

    let (st_no_secret, _, no_secret_body) = send_req(
        &no_secret_app,
        Method::POST,
        "/api/admin/privacy/retention/run",
        Some(&no_secret_admin),
        None,
    )
    .await;
    assert_eq!(st_no_secret, StatusCode::OK);
    let no_secret_report: serde_json::Value = serde_json::from_str(&no_secret_body).unwrap();
    assert_eq!(no_secret_report["dsr_archive_skipped_missing_secret"], true);
    assert_eq!(no_secret_report["dsrs_archived"], 0);
    assert!(no_secret_report["sam_history_pruned"].as_i64().unwrap() >= 1);

    // 5. Untrusted proxy cannot bypass public DSR rate limit by spoofing X-Forwarded-For!
    for i in 0..4 {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/public/privacy/request")
            .header("x-requested-with", "fetch")
            .header("x-forwarded-for", format!("198.51.100.{i}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::json!({
                    "discord_user_id": (555_000_000_000_002_000u64 + i).to_string(),
                    "request_type": "access"
                })
                .to_string(),
            ))
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        if i < 3 {
            assert_eq!(resp.status(), StatusCode::CREATED);
        } else {
            assert_eq!(
                resp.status(),
                StatusCode::TOO_MANY_REQUESTS,
                "untrusted X-Forwarded-For must NOT bypass public DSR rate limiting"
            );
        }
    }
}

#[tokio::test]
async fn retention_scrubs_retired_networks_without_touching_active_preferences() {
    let pool = test_pool().await;
    let scope = "net:87654";
    db::privacy::add_restriction(
        &pool,
        scope,
        MEMBER_ID,
        "xp_tracking",
        Some("historic reason"),
    )
    .await
    .unwrap();
    db::privacy::lift_restriction(&pool, scope, MEMBER_ID, "xp_tracking", MOD_ID)
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        scope,
        MEMBER_ID,
        "qa_participation",
        Some("active reason"),
    )
    .await
    .unwrap();
    db::privacy::grant_consent(&pool, scope, MEMBER_ID, "profile_data", "web_dashboard")
        .await
        .unwrap();
    db::privacy::revoke_consent(&pool, scope, MEMBER_ID, "profile_data")
        .await
        .unwrap();
    sqlx::query("UPDATE processing_restrictions SET lifted_at='2020-01-01T00:00:00Z' WHERE lifted_at IS NOT NULL").execute(&pool).await.unwrap();
    sqlx::query("UPDATE privacy_consents SET revoked_at='2020-01-01T00:00:00Z' WHERE revoked_at IS NOT NULL").execute(&pool).await.unwrap();
    db::privacy::retention::scrub_historical_preferences(&pool)
        .await
        .unwrap();
    assert_eq!(
        db::privacy::retention::scrub_historical_preferences(&pool)
            .await
            .unwrap(),
        0
    );
    let scrubbed: (i64,Option<i64>,Option<String>) = sqlx::query_as(
        "SELECT user_id, lifted_by, reason FROM processing_restrictions WHERE restriction_type = 'xp_tracking'"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(scrubbed, (0, None, None));
    assert!(
        db::privacy::is_restricted(&pool, scope, MEMBER_ID, "qa_participation")
            .await
            .unwrap()
    );
    let revoked: i64 = sqlx::query_scalar(
        "SELECT user_id FROM privacy_consents WHERE consent_type = 'profile_data'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(revoked, 0);
}

#[tokio::test]
async fn failed_section_is_explicit_in_json_and_blocks_csv() {
    let state = test_state().await;
    let cookie =
        create_signed_member_session_cookie(&state, "partial-export-session", MEMBER_ID, true)
            .await;
    let router = build_router(state.clone());
    // This test runs in a disposable database managed by the integration harness.
    sqlx::query("ALTER TABLE member_profiles RENAME TO unavailable_profiles")
        .execute(&state.pool)
        .await
        .unwrap();
    let (status, _, body) = send_req(
        &router,
        Method::GET,
        "/api/member/privacy/export?format=csv",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert!(body.contains("export_incomplete"));
    let (status, _, body) = send_req(
        &router,
        Method::GET,
        "/api/member/privacy/export?format=json",
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let export: Value = serde_json::from_str(&body).unwrap();
    assert!(!export["failed_sections"].as_array().unwrap().is_empty());
    assert!(!export["warnings"].as_array().unwrap().is_empty());
}
