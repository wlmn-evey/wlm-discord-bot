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
const BOT_OWNER_ID: u64 = 777_000_000_000_000_299;

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_ID.to_string());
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
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-automod-1", MOD_ID + 1, true, true, true).await;
    let owner_cookie =
        create_signed_session_cookie(&state, "owner-automod-1", BOT_OWNER_ID, true, true, true)
            .await;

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

    // Staged promotion (Decision 6B + SEC-02):
    // - Non-admin moderators cannot promote shadow -> soft (403); Admins can.
    // - Promoting soft -> enforce for destructive actions (`timeout`) requires live Discord
    //   MODERATE_MEMBERS/ADMINISTRATOR perms or Bot Owner (fails closed with 403 when offline).
    let (s1_mod, b1_mod) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s1_mod, StatusCode::FORBIDDEN, "{b1_mod}");

    let (s1, b1) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(s1, StatusCode::OK, "{b1}");
    assert_eq!(serde_json::from_str::<Value>(&b1).unwrap()["tier"], "soft");

    let (s2_mod, b2_mod) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s2_mod, StatusCode::FORBIDDEN, "{b2_mod}");

    // Offline non-owner Admin fails closed (403) because live Discord perms cannot be verified.
    let (s2_adm_offline, b2_adm_offline) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(s2_adm_offline, StatusCode::FORBIDDEN, "{b2_adm_offline}");

    let (s2, b2) = send_req(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&owner_cookie),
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
        Some(&owner_cookie),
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

#[tokio::test]
async fn automod_hardening_rbac_config_limits_audit_logs_and_raid_mode_validation() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "mod-am-hard", MOD_ID, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "adm-am-hard", MOD_ID + 1, true, true, true).await;

    // 1. Non-admin mods must start new rules in shadow tier (cannot create directly in soft/enforce)
    let (st_soft, b_soft) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Direct Soft Bypass",
            "rule_type": "keyword",
            "pattern": "scamlink",
            "tier": "soft",
            "action": "warn"
        })),
    )
    .await;
    assert_eq!(st_soft, StatusCode::FORBIDDEN, "{b_soft}");

    // 2. Unknown config keys and oversized config_json (>2KB) rejected with 400
    let (st_unknown_cfg, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Unknown Config Key",
            "rule_type": "keyword",
            "pattern": "badword",
            "config": { "bogus_key": 123 }
        })),
    )
    .await;
    assert_eq!(st_unknown_cfg, StatusCode::BAD_REQUEST);

    let big_domains: Vec<String> = (0..200)
        .map(|i| format!("spam-domain-{i}.example.com"))
        .collect();
    let (st_huge_cfg, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Huge Config",
            "rule_type": "link_filter",
            "config": { "domains": big_domains }
        })),
    )
    .await;
    assert_eq!(st_huge_cfg, StatusCode::BAD_REQUEST);

    // 3. Dry-run tester rejects content > 4,000 chars with 400
    let huge_content = "a".repeat(4_001);
    let (st_huge_test, _) = send_req(
        &app,
        Method::POST,
        "/api/automod/test",
        Some(&mod_cookie),
        Some(serde_json::json!({ "content": huge_content })),
    )
    .await;
    assert_eq!(st_huge_test, StatusCode::BAD_REQUEST);

    // 4. Malformed JSON on raid-mode deactivate returns 400 Bad Request
    let bad_raid_req = Request::builder()
        .method(Method::POST)
        .uri("/api/moderation/raid-mode/deactivate")
        .header("x-requested-with", "fetch")
        .header(header::COOKIE, &mod_cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{invalid-json"))
        .unwrap();
    let bad_raid_resp = app.clone().oneshot(bad_raid_req).await.unwrap();
    assert_eq!(bad_raid_resp.status(), StatusCode::BAD_REQUEST);

    // 5. Rule creation writes audit log excluded from disciplinary_only
    let (st_ok, ok_body) = send_req(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Audit Verified Rule",
            "rule_type": "keyword",
            "pattern": "phishing",
            "tier": "shadow",
            "action": "warn"
        })),
    )
    .await;
    assert_eq!(st_ok, StatusCode::CREATED, "{ok_body}");
    let rule_id = serde_json::from_str::<Value>(&ok_body).unwrap()["id"]
        .as_i64()
        .unwrap();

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
    assert!(all_logs.iter().any(|l| l.action == "automod_rule_created"));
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
    assert!(disc_logs.iter().all(|l| !l.action.starts_with("automod_")));

    // 6. Concurrent promote_rule never skips tiers
    let (p1, p2) = tokio::join!(
        db::automod::promote_rule(&state.pool, GUILD_ID, rule_id),
        db::automod::promote_rule(&state.pool, GUILD_ID, rule_id),
    );
    let ok_tiers: Vec<String> = [p1, p2]
        .into_iter()
        .filter_map(|r| r.ok().map(|rule| rule.tier))
        .collect();
    assert!(!ok_tiers.is_empty());
    assert!(ok_tiers.iter().all(|t| t == "soft" || t == "enforce"));
}
