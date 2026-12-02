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

    // Verify original case is now marked voided and has [APPEAL OVERTURNED] comment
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
    assert!(detail["comments"].as_array().unwrap().iter().any(|c| {
        c["content"]
            .as_str()
            .unwrap()
            .contains("[APPEAL OVERTURNED]")
    }));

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

    // Lift tb1 early via DELETE /api/moderation/temp-bans/{user_id}
    let (status, body) = send_req(
        &app,
        Method::DELETE,
        &format!("/api/moderation/temp-bans/{MEMBER_A}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let lift_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(lift_json["lifted"], true);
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
}
