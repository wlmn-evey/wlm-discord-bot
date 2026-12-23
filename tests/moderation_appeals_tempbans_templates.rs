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
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 666_000_000_000_000_001;
const MEMBER_A: u64 = 666_000_000_000_000_101;
const MEMBER_B: u64 = 666_000_000_000_000_102;
const MOD_ONE: u64 = 666_000_000_000_000_201;
const MOD_TWO: u64 = 666_000_000_000_000_202;

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "appeals-test-session-secret-0123456789abcdef".into(),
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
) -> (StatusCode, String) {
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
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn appeals_enforce_ownership_coi_lock_race_safety_and_auto_timeout() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let member_a_cookie =
        create_signed_member_session_cookie(&state, "mem-a-appeal", MEMBER_A, false).await;
    let member_b_cookie =
        create_signed_member_session_cookie(&state, "mem-b-appeal", MEMBER_B, true).await;
    let mod1_cookie =
        create_signed_session_cookie(&state, "mod-1-appeal", MOD_ONE, false, true, false).await;
    let mod2_cookie =
        create_signed_session_cookie(&state, "mod-2-appeal", MOD_TWO, false, true, false).await;

    // Seed a moderation case by MOD_ONE against MEMBER_A (banned member can still appeal!)
    let case_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "ban",
        Some(MEMBER_A),
        None,
        MOD_ONE,
        "Disruptive behavior in #general",
    )
    .await
    .unwrap();

    // MEMBER_A sees their appealable case
    let (status, body) = send_req(
        &app,
        Method::GET,
        "/api/member/appeals",
        Some(&member_a_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let overview: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(overview["cases"].as_array().unwrap().len(), 1);
    assert_eq!(overview["cases"][0]["id"], case_id);

    // MEMBER_B cannot appeal MEMBER_A's case
    let (status, _) = send_req(
        &app,
        Method::POST,
        "/api/member/appeals",
        Some(&member_b_cookie),
        Some(serde_json::json!({
            "case_id": case_id,
            "reason": "Attempting to appeal another person's moderation case."
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // MEMBER_A submits appeal
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/member/appeals",
        Some(&member_a_cookie),
        Some(serde_json::json!({
            "case_id": case_id,
            "reason": "I misunderstood the channel rule and apologize sincerely."
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let appeal_id = created["id"].as_i64().unwrap();

    // Conflict of interest lock: original moderator (MOD_ONE) gets 403 forbidden
    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/appeals/{appeal_id}/resolve"),
        Some(&mod1_cookie),
        Some(serde_json::json!({
            "status": "upheld",
            "reason": "Trying to uphold my own ban"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("forbidden"));

    // Independent moderator (MOD_TWO) overturns the appeal -> voids original case & adds comment
    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/appeals/{appeal_id}/resolve"),
        Some(&mod2_cookie),
        Some(serde_json::json!({
            "status": "overturned",
            "reason": "Reviewed context; lifting ban and voiding case.",
            "reverse_action": false,
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let resolved: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resolved["appeal"]["status"], "overturned");

    // Second resolution attempt fails with 409 conflict
    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/appeals/{appeal_id}/resolve"),
        Some(&mod2_cookie),
        Some(serde_json::json!({
            "status": "upheld",
            "reason": "Duplicate resolution attempt"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("conflict"));

    // Verify original case is now marked voided and has a comment about the appeal
    let (status, detail_body) = send_req(
        &app,
        Method::GET,
        &format!("/api/moderation/cases/{case_id}"),
        Some(&mod2_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let detail: Value = serde_json::from_str(&detail_body).unwrap();
    assert!(detail["case"]["voided_at"].is_string());
    assert!(
        detail["comments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| { c["content"].as_str().unwrap().contains(": Accepted.") })
    );

    // Test 72-hour auto-timeout sweep on a fresh overdue appeal
    let case2_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "timeout",
        Some(MEMBER_B),
        None,
        MOD_ONE,
        "Heated argument in voice chat",
    )
    .await
    .unwrap();
    let overdue_appeal = db::moderation_cases::submit_appeal(
        &state.pool,
        GUILD_ID,
        case2_id,
        MEMBER_B,
        "Requesting review of my timeout from yesterday.",
    )
    .await
    .unwrap();
    let past_ts = (Utc::now() - Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE moderation_appeals SET timeout_at = $1 WHERE id = $2")
        .bind(&past_ts)
        .bind(overdue_appeal.id)
        .execute(&state.pool)
        .await
        .unwrap();

    let expired = db::moderation_cases::expire_overdue_appeals(&state.pool, GUILD_ID)
        .await
        .unwrap();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].id, overdue_appeal.id);
    assert_eq!(expired[0].status, "upheld");
}

#[tokio::test]
async fn case_comments_voiding_temp_bans_and_templates_work_end_to_end() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "mod-1-cases", MOD_ONE, false, true, false).await;

    // 1. Create a case, add comment, and void via API
    let case_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "warn_yellow",
        Some(MEMBER_A),
        None,
        MOD_ONE,
        "Initial reminder",
    )
    .await
    .unwrap();

    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/cases/{case_id}/comments"),
        Some(&mod_cookie),
        Some(serde_json::json!({ "content": "Follow-up: member resolved issue amicably." })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/cases/{case_id}/void"),
        Some(&mod_cookie),
        Some(serde_json::json!({ "reason": "Issued in error", "reverse": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let voided: Value = serde_json::from_str(&body).unwrap();
    assert!(voided["case"]["voided_at"].is_string());

    // Voiding again returns 409 conflict
    let (status, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/cases/{case_id}/void"),
        Some(&mod_cookie),
        Some(serde_json::json!({ "reason": "Duplicate void" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 2. Temp bans: create, list via API, claim due atomically, and early lift
    let tb1 = db::moderation_cases::create_temp_ban(
        &state.pool,
        GUILD_ID,
        MEMBER_A,
        Some(case_id),
        MOD_ONE,
        "7-day cooldown ban",
        60 * 24 * 7,
    )
    .await
    .unwrap();
    let tb2 = db::moderation_cases::create_temp_ban(
        &state.pool,
        GUILD_ID,
        MEMBER_B,
        None,
        MOD_ONE,
        "Short 1h temp ban",
        60,
    )
    .await
    .unwrap();

    let (status, body) = send_req(
        &app,
        Method::GET,
        "/api/moderation/temp-bans",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tb_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(tb_json["temp_bans"].as_array().unwrap().len(), 2);

    // Backdate tb2 so it is due for expiry -> claimed once and never double-claimed
    let past_ts = (Utc::now() - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE temp_bans SET expires_at = $1 WHERE id = $2")
        .bind(&past_ts)
        .bind(tb2.id)
        .execute(&state.pool)
        .await
        .unwrap();
    let claimed = db::moderation_cases::claim_due_temp_bans(&state.pool, GUILD_ID)
        .await
        .unwrap();
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].id, tb2.id);
    let claimed_again = db::moderation_cases::claim_due_temp_bans(&state.pool, GUILD_ID)
        .await
        .unwrap();
    assert!(claimed_again.is_empty());

    // Early lift checks active temp_ban first (404 when absent) and requires live bot (503 offline)
    let (status_missing, body_missing) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/moderation/temp-bans/{MEMBER_B}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status_missing, StatusCode::NOT_FOUND, "{body_missing}");

    let (status_offline, body_offline) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/moderation/temp-bans/{MEMBER_A}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(
        status_offline,
        StatusCode::SERVICE_UNAVAILABLE,
        "{body_offline}"
    );
    // Still active in DB because bot was offline and Discord unban did not execute
    assert!(
        db::moderation_cases::get_active_temp_ban(&state.pool, GUILD_ID, MEMBER_A)
            .await
            .unwrap()
            .is_some()
    );
    let _ = tb1;

    // 3. Moderation Templates CRUD + uniqueness enforcement
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/moderation/templates",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Spam Link Removal",
            "action": "timeout",
            "track": "content",
            "reason": "Posted unsolicited promotional links outside designated channels.",
            "default_duration_minutes": 60
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let tpl: Value = serde_json::from_str(&body).unwrap();
    let tpl_id = tpl["id"].as_i64().unwrap();

    // Case-insensitive duplicate name rejected with 409
    let (status, _) = send_req(
        &app,
        Method::POST,
        "/api/moderation/templates",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "spam link removal",
            "action": "warn_yellow",
            "track": "content",
            "reason": "Duplicate template name"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // Update & delete template
    let (status, body) = send_req(
        &app,
        Method::PUT,
        &format!("/api/moderation/templates/{tpl_id}"),
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Spam Link Timeout",
            "action": "timeout",
            "track": "content",
            "reason": "Updated spam link timeout wording.",
            "default_duration_minutes": 120
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let updated_tpl: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(updated_tpl["default_duration_minutes"], 120);

    let (status, _) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/moderation/templates/{tpl_id}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Template CRUD must emit audit logs (and remain excluded from disciplinary_only)
    let (all_logs, _) = db::moderation::list_actions_filtered(
        &state.pool,
        GUILD_ID,
        &db::moderation::ModerationLogFilter {
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(all_logs.iter().any(|l| l.action == "template_created"));
    assert!(all_logs.iter().any(|l| l.action == "template_updated"));
    assert!(all_logs.iter().any(|l| l.action == "template_deleted"));

    let (disc_logs, _) = db::moderation::list_actions_filtered(
        &state.pool,
        GUILD_ID,
        &db::moderation::ModerationLogFilter {
            disciplinary_only: true,
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(disc_logs.iter().all(|l| !l.action.starts_with("template_")));
}

#[tokio::test]
async fn hardening_coi_self_void_non_disciplinary_and_temp_ban_retry_backoff() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod1_cookie =
        create_signed_session_cookie(&state, "mod1-hardening", MOD_ONE, false, true, false).await;
    let mod1_member_cookie =
        create_signed_member_session_cookie(&state, "mod1-mem-hardening", MOD_ONE, true).await;

    // 1. Self-appeal COI: MOD_TWO warns MOD_ONE; MOD_ONE appeals and tries to resolve their own appeal
    let mod1_case_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "warn_yellow",
        Some(MOD_ONE),
        None,
        MOD_TWO,
        "Internal conduct warning",
    )
    .await
    .unwrap();

    // MOD_ONE cannot void a case targeting themselves
    let (status, body) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/cases/{mod1_case_id}/void"),
        Some(&mod1_cookie),
        Some(serde_json::json!({ "reason": "Self-void attempt", "reverse": false })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (st_app, app_body) = send_req(
        &app,
        Method::POST,
        "/api/member/appeals",
        Some(&mod1_member_cookie),
        Some(serde_json::json!({
            "case_id": mod1_case_id,
            "reason": "Appealing my own staff warning to test conflict-of-interest lock."
        })),
    )
    .await;
    assert_eq!(st_app, StatusCode::CREATED, "{app_body}");
    let appeal_id = serde_json::from_str::<Value>(&app_body).unwrap()["id"]
        .as_i64()
        .unwrap();

    // API rejects appellant resolving their own appeal
    let (st_self_res, body_self_res) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/appeals/{appeal_id}/resolve"),
        Some(&mod1_cookie),
        Some(serde_json::json!({
            "status": "overturned",
            "reason": "Approving my own appeal",
            "reverse_action": false,
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(st_self_res, StatusCode::FORBIDDEN, "{body_self_res}");

    // DB layer also enforces appellant_id != reviewer_id atomically
    let db_coi = db::moderation_cases::resolve_appeal(
        &state.pool,
        GUILD_ID,
        appeal_id,
        MOD_ONE,
        "overturned",
        "Bypass attempt",
    )
    .await;
    assert!(matches!(
        db_coi,
        Err(db::moderation_cases::ModCaseError::Forbidden(_))
    ));

    // 2. Non-disciplinary logs cannot be voided
    let config_case_id = db::moderation::record_action(
        &state.pool,
        GUILD_ID,
        "config_updated",
        None,
        None,
        MOD_ONE,
        "Changed settings",
    )
    .await
    .unwrap();
    let (st_non_disc, body_non_disc) = send_req(
        &app,
        Method::POST,
        &format!("/api/moderation/cases/{config_case_id}/void"),
        Some(&mod1_cookie),
        Some(serde_json::json!({ "reason": "Trying to void audit log", "reverse": false })),
    )
    .await;
    assert_eq!(st_non_disc, StatusCode::BAD_REQUEST, "{body_non_disc}");

    // 3. Concurrent create_temp_ban calls for same user do not fail with 23505
    let (r1, r2) = tokio::join!(
        db::moderation_cases::create_temp_ban(
            &state.pool,
            GUILD_ID,
            MEMBER_A,
            None,
            MOD_ONE,
            "Concurrent ban A",
            120
        ),
        db::moderation_cases::create_temp_ban(
            &state.pool,
            GUILD_ID,
            MEMBER_A,
            None,
            MOD_TWO,
            "Concurrent ban B",
            180
        )
    );
    assert!(r1.is_ok(), "r1 failed: {r1:?}");
    assert!(r2.is_ok(), "r2 failed: {r2:?}");
    let active_tb = db::moderation_cases::get_active_temp_ban(&state.pool, GUILD_ID, MEMBER_A)
        .await
        .unwrap()
        .expect("one active temp ban must remain");

    // 4. Retry-backoff lifecycle: list_due_temp_bans -> record_temp_ban_retry_failure -> mark_temp_ban_lifted_by_id
    let past_ts = (Utc::now() - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE temp_bans SET expires_at = $1 WHERE id = $2")
        .bind(&past_ts)
        .bind(active_tb.id)
        .execute(&state.pool)
        .await
        .unwrap();

    let due = db::moderation_cases::list_due_temp_bans(&state.pool, GUILD_ID)
        .await
        .unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].id, active_tb.id);

    // Record transient failure -> still unlifted, but backed off so not immediately due
    db::moderation_cases::record_temp_ban_retry_failure(&state.pool, GUILD_ID, active_tb.id)
        .await
        .unwrap();
    let due_during_backoff = db::moderation_cases::list_due_temp_bans(&state.pool, GUILD_ID)
        .await
        .unwrap();
    assert!(due_during_backoff.is_empty());
    assert!(
        db::moderation_cases::get_active_temp_ban(&state.pool, GUILD_ID, MEMBER_A)
            .await
            .unwrap()
            .is_some()
    );

    // Once Discord unban succeeds, mark_temp_ban_lifted_by_id lifts it permanently
    assert!(
        db::moderation_cases::mark_temp_ban_lifted_by_id(
            &state.pool,
            GUILD_ID,
            active_tb.id,
            "expired"
        )
        .await
        .unwrap()
    );
    assert!(
        db::moderation_cases::get_active_temp_ban(&state.pool, GUILD_ID, MEMBER_A)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn pending_temp_ban_preserves_its_marker_and_expiry_until_confirmed_or_rejected() {
    use db::moderation_cases::*;
    let pool = test_pool().await;
    for (uid, channel, confirmed) in [(MEMBER_A, None, true), (MEMBER_B, Some(1234), false)] {
        let staged = prepare_temp_ban(
            &pool,
            GUILD_ID,
            uid,
            channel,
            MOD_ONE,
            "Test\u{200b} reason",
            "Audit reason",
            120,
        )
        .await
        .unwrap();
        assert_eq!(staged.reason, "Test reason");
        assert!(matches!(
            prepare_temp_ban(
                &pool,
                GUILD_ID,
                uid,
                channel,
                MOD_ONE,
                "Duplicate",
                "Duplicate",
                120
            )
            .await,
            Err(ModCaseError::Conflict(_))
        ));
        let timer = get_active_temp_ban(&pool, GUILD_ID, uid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(timer.case_id, Some(staged.case_id));
        assert_eq!(timer.id, staged.timer_id);
        let initial: (String, i64) =
            sqlx::query_as("SELECT action,severity_weight FROM moderation_logs WHERE id=$1")
                .bind(staged.case_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(initial, ("tempban_pending".to_owned(), 0));
        // Simulate a lost acknowledgement and worker restart.
        sqlx::query("UPDATE temp_bans SET created_at='2020-01-01T00:00:00Z', expires_at='2020-01-01T00:05:00Z' WHERE id=$1")
            .bind(timer.id).execute(&pool).await.unwrap();
        let retry = list_pending_temp_bans(&pool, GUILD_ID).await.unwrap();
        assert!(retry.iter().any(|row| row.case_id == Some(staged.case_id)));
        assert!(
            !finish_pending_temp_ban(&pool, GUILD_ID, timer.id, staged.case_id + 1, confirmed)
                .await
                .unwrap()
        );
        assert!(
            finish_pending_temp_ban(&pool, GUILD_ID, timer.id, staged.case_id, confirmed)
                .await
                .unwrap()
        );
        assert!(
            !finish_pending_temp_ban(&pool, GUILD_ID, timer.id, staged.case_id, !confirmed)
                .await
                .unwrap()
        );
        let due = list_due_temp_bans(&pool, GUILD_ID).await.unwrap();
        assert_eq!(
            due.iter()
                .any(|d| d.id == staged.timer_id && d.case_id == Some(staged.case_id)),
            confirmed
        );
        let final_case: (String, i64) =
            sqlx::query_as("SELECT action,severity_weight FROM moderation_logs WHERE id=$1")
                .bind(staged.case_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            final_case,
            if confirmed {
                ("tempban".into(), 5)
            } else {
                ("tempban_unconfirmed".into(), 0)
            }
        );
    }
}
