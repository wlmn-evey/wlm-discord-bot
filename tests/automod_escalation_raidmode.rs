mod common;

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 777_000_000_000_000_001;
const MEMBER_ID: u64 = 777_000_000_000_000_101;
const MOD_ID: u64 = 777_000_000_000_000_201;

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "automod-test-session-secret-0123456789abcdef".into(),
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
async fn automod_rules_crud_staged_promotion_and_live_anti_evasion_tester_work() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "mod-automod-1", MOD_ID, false, true, false).await;

    // Create a keyword rule in shadow mode with an exempt channel
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Scam Phrase Guard",
            "rule_type": "keyword",
            "pattern": "free nitro, crypto giveaway",
            "tier": "shadow",
            "action": "timeout",
            "action_duration_minutes": 15,
            "track": "content",
            "exempt_channel_ids": ["123456789012345678"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let created: Value = serde_json::from_str(&body).unwrap();
    let rule_id = created["id"].as_i64().unwrap();
    assert_eq!(created["tier"], "shadow");

    // Staged promotion: shadow -> soft -> enforce -> 409 conflict
    let (s1, b1) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "{b1}");
    assert_eq!(serde_json::from_str::<Value>(&b1).unwrap()["tier"], "soft");

    let (s2, b2) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s2, StatusCode::OK, "{b2}");
    assert_eq!(
        serde_json::from_str::<Value>(&b2).unwrap()["tier"],
        "enforce"
    );

    let (s3, _) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s3, StatusCode::CONFLICT);

    // Invalid regex rejected with 400
    let (bad_re, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Bad Regex",
            "rule_type": "regex",
            "pattern": "[unclosed("
        })),
    )
    .await;
    assert_eq!(bad_re, StatusCode::BAD_REQUEST);

    // Dry-run tester catches zero-width + Cyrillic homoglyph evasion
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/automod/test",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "content": "Claim your f\u{200B}r\u{0435}e n\u{0456}tr\u{043E} now!"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let test_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(test_json["matches"].as_array().unwrap().len(), 1);
    assert_eq!(test_json["matches"][0]["rule_id"], rule_id);

    // Exempt channel skips matching rule
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/automod/test",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "content": "free nitro",
            "channel_id": "123456789012345678"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let exempt_json: Value = serde_json::from_str(&body).unwrap();
    assert!(exempt_json["matches"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn escalation_ladder_time_decay_void_exclusion_and_raid_mode_expiry_work() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "mod-esc-1", MOD_ID, false, true, false).await;

    // Configure two Content escalation tiers (threshold 2.0 -> timeout, threshold 5.0 -> kick)
    let (s1, _) = send_req(
        &app,
        Method::POST,
        "/api/moderation/escalation",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "track": "content",
            "tier_order": 1,
            "severity_threshold": 2.0,
            "recommended_action": "timeout",
            "duration_minutes": 60,
            "label": "Tier 1 — 1h Cooldown"
        })),
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED);

    let (s2, _) = send_req(
        &app,
        Method::POST,
        "/api/moderation/escalation",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "track": "content",
            "tier_order": 2,
            "severity_threshold": 5.0,
            "recommended_action": "kick",
            "label": "Tier 2 — Kick Review"
        })),
    )
    .await;
    assert_eq!(s2, StatusCode::CREATED);

    // Seed 3 content cases for MEMBER_ID:
    //  a) recent timeout (weight 2 * 1.0 = 2.0)
    //  b) 45-day-old timeout (weight 2 * 0.5 = 1.0)
    //  c) voided ban (weight 5 -> EXCLUDED because voided!)
    db::moderation::record_case(
        &state.pool,
        GUILD_ID,
        "timeout",
        Some(MEMBER_ID),
        None,
        MOD_ID,
        "Recent content infraction",
        "content",
        2,
        Some(60),
    )
    .await
    .unwrap();

    let older_id = db::moderation::record_case(
        &state.pool,
        GUILD_ID,
        "timeout",
        Some(MEMBER_ID),
        None,
        MOD_ID,
        "45d old content infraction",
        "content",
        2,
        Some(60),
    )
    .await
    .unwrap();
    let ts_45d = (Utc::now() - Duration::days(45))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE moderation_logs SET created_at = $1 WHERE id = $2")
        .bind(&ts_45d)
        .bind(older_id)
        .execute(&state.pool)
        .await
        .unwrap();

    let voided_id = db::moderation::record_case(
        &state.pool,
        GUILD_ID,
        "ban",
        Some(MEMBER_ID),
        None,
        MOD_ID,
        "Mistaken ban",
        "content",
        5,
        None,
    )
    .await
    .unwrap();
    db::moderation_cases::void_case(&state.pool, GUILD_ID, voided_id, MOD_ID, "Voided error")
        .await
        .unwrap();

    // Expected content score = 2.0 + 1.0 = 3.0 -> matches Tier 1, next is Tier 2
    let (status, body) = send_req(
        &app,
        Method::GET,
        &format!("/api/moderation/users/{MEMBER_ID}/escalation"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let esc: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(esc["content"]["score"], 3.0);
    assert_eq!(esc["content"]["infraction_count"], 2);
    assert_eq!(
        esc["content"]["matched_tier"]["label"],
        "Tier 1 — 1h Cooldown"
    );
    assert_eq!(esc["content"]["next_tier"]["label"], "Tier 2 — Kick Review");

    // Raid mode activate -> check status -> backdate expiry -> auto-expires cleanly
    let (status, body) = send_req(
        &app,
        Method::POST,
        "/api/moderation/raid-mode/activate",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "duration_minutes": 15,
            "reason": "Coordinated spam wave",
            "alert_on_join": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let raid: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(raid["active"], true);

    let past_ts = (Utc::now() - Duration::minutes(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE raid_mode_state SET expires_at = $1 WHERE guild_id = $2")
        .bind(&past_ts)
        .bind(GUILD_ID as i64)
        .execute(&state.pool)
        .await
        .unwrap();

    // GET /api/moderation/raid-mode opportunistically expires overdue raid mode
    let (status, body) = send_req(
        &app,
        Method::GET,
        "/api/moderation/raid-mode",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let after: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after["active"], false);
}
