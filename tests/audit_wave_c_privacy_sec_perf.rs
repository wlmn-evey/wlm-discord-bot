mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Body;
use axum::extract::Query;
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::donations::givebutter::fetch_givebutter_transactions_with_meta;
use wlm_discord_bot::bot::levels::voice::{
    evict_user_voice_state, pending_departed_voice_settlement_count,
    record_pending_departed_voice_settlement,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use wlm_discord_bot::db::donations::{
    DonationError, UpsertDonationRecordInput, hash_donor_email, mask_email,
};
use wlm_discord_bot::db::networks::CreateNetworkInput;
use wlm_discord_bot::db::privacy::PrivacyError;
use wlm_discord_bot::db::sessions::NewSession;
use wlm_discord_bot::state::{AppState, VoiceXpSession};

const GUILD_A: u64 = 970_000_000_000_000_001;
const GUILD_B: u64 = 970_000_000_000_000_002;

const OWNER_UID: u64 = 971_000_000_000_000_001;
const ADMIN_UID: u64 = 971_000_000_000_000_002;
const MOD_UID: u64 = 971_000_000_000_000_003;
const WW_UID: u64 = 971_000_000_000_000_004;
const MEMBER_UID: u64 = 971_000_000_000_000_010;
const FORMER_UID: u64 = 971_000_000_000_000_011;
const TARGET_UID: u64 = 971_000_000_000_000_012;

const HASH_SECRET: &str = "wave-c-test-hmac-secret-at-least-32-bytes-long!!";
const WEBHOOK_SECRET: &str = "whsec_wave_c_test_givebutter_signing_secret";

fn test_state(pool: sqlx::PgPool, with_bot_token: bool) -> AppState {
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".to_string(),
        format!("{GUILD_A},{GUILD_B}"),
    );
    env.insert("BOT_OWNER_IDS".to_string(), OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".to_string(),
        "wave-c-session-secret-0123456789abcdef0123456789abcdef".to_string(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    env.insert(
        "DONATION_CLAIM_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    env.insert(
        "GIVEBUTTER_WEBHOOK_SECRET".to_string(),
        WEBHOOK_SECRET.to_string(),
    );
    if with_bot_token {
        env.insert(
            "DISCORD_BOT_TOKEN".to_string(),
            "wave-c-configured-offline-token".to_string(),
        );
    }
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn seed_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary Wave C Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Secondary Wave C Guild", None, true)
        .await
        .unwrap();
}

async fn grant_staff_session(
    state: &AppState,
    sid: &str,
    uid: u64,
    guild_id: u64,
    is_admin: bool,
    is_mod: bool,
    is_ww: bool,
) -> String {
    let cookie =
        common::create_signed_session_cookie(state, sid, uid, is_admin, is_mod, is_ww).await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        is_admin,
        is_mod,
        is_ww,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn grant_member_session(
    state: &AppState,
    sid: &str,
    uid: u64,
    guild_id: u64,
    is_guild_member: bool,
) -> String {
    let cookie =
        common::create_signed_member_session_cookie(state, sid, uid, is_guild_member).await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        false,
        false,
        false,
        is_guild_member,
    )
    .await
    .unwrap();
    cookie
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
    };
    (status, json)
}

async fn send_givebutter_webhook(router: &Router, payload: &Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/webhooks/givebutter")
        .header("signature", WEBHOOK_SECRET)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"));
    (status, json)
}

// =============================================================================
// COPY-11 / PRIV-09: Web Privacy Policy Disclosures & 17-19 Digit Snowflakes
// =============================================================================

#[tokio::test]
async fn copy11_priv09_privacy_policy_and_snowflake_validation() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone(), false);
    let router = api::build_router(state);

    let (status, policy) = send_json(
        &router,
        Method::GET,
        "/api/public/privacy/policy",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={policy}");
    assert_eq!(policy["version"], "2.0");
    assert_eq!(policy["effective_date"], "2026-12-07");

    let sections = policy["sections"]
        .as_array()
        .expect("policy sections array");
    assert!(
        sections.len() >= 8,
        "expected comprehensive sections, got {}",
        sections.len()
    );
    let combined: String = sections
        .iter()
        .map(|s| {
            format!(
                "{}\n{}",
                s["heading"].as_str().unwrap_or(""),
                s["body"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let lower = combined.to_ascii_lowercase();

    for expected in [
        "birthday",
        "givebutter",
        "goose chaos",
        "flag",
        "365",
        "oauth",
        "discord",
        "resend",
        "community network",
        "lawful",
        "/tomato-optout",
        "retention",
        "controller",
    ] {
        assert!(
            lower.contains(expected),
            "Privacy policy missing required disclosure `{expected}`"
        );
    }
    assert!(
        !combined.contains('\u{2014}'),
        "Updated privacy policy should avoid em dashes"
    );

    // Public DSR snowflake validation must enforce 17-19 digits within 1..=i64::MAX.
    // Use a fresh AppState per request so the 3/hour public DSR IP rate limiter is not tripped.
    for (bad_id, desc) in [
        ("1234567890123456", "16 digits too short"),
        ("12345678901234567890", "20 digits too long"),
        ("9223372036854775808", "19 digits above i64::MAX"),
    ] {
        let req_router = api::build_router(test_state(pool.clone(), false));
        let (st, body) = send_json(
            &req_router,
            Method::POST,
            &format!("/api/guilds/{GUILD_A}/public/privacy/request"),
            None,
            Some(json!({
                "discord_user_id": bad_id,
                "request_type": "access",
                "notes": desc
            })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for {desc} ({bad_id}), got {st}: {body}"
        );
        let msg = body["error"].as_str().unwrap_or("");
        assert!(
            msg.contains("17 to 19 digits"),
            "expected aligned 17-19 digit message for {desc}, got `{msg}`"
        );
    }

    for valid_id in [
        "10000000000000001",
        "555000000000000111",
        "1234567890123456789",
    ] {
        let req_router = api::build_router(test_state(pool.clone(), false));
        let (st, body) = send_json(
            &req_router,
            Method::POST,
            &format!("/api/guilds/{GUILD_A}/public/privacy/request"),
            None,
            Some(json!({
                "discord_user_id": valid_id,
                "request_type": "access",
                "notes": "valid snowflake check"
            })),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::CREATED,
            "expected 201 for valid snowflake {valid_id}, got {st}: {body}"
        );
    }
}

// =============================================================================
// SEC-05, SEC-06, SEC-07: Notify Cap, Portal Gating, Overview Sanitization
// =============================================================================

#[tokio::test]
async fn sec05_sec06_sec07_config_notify_cap_portal_gating_and_overview_sanitization() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // Seed Community Network + attach GUILD_A + seed a level role reward + personal restriction
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Secret Ops Network".to_string(),
            slug: Some("secret-ops-network".to_string()),
            description: "Internal multi-guild network".to_string(),
            share_tomato_economy: true,
            share_privacy_preferences: true,
            share_givebutter_supporters: true,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE guilds SET network_id = $1 WHERE guild_id = $2")
        .bind(net.id)
        .bind(GUILD_A as i64)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO level_role_rewards (guild_id, level, role_id) VALUES ($1, 5, 555000000000000555)")
        .bind(GUILD_A as i64)
        .execute(&pool)
        .await
        .unwrap();

    let priv_scope = db::networks::resolve_privacy_scope_key(&pool, GUILD_A)
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        &priv_scope,
        FORMER_UID,
        "xp_tracking",
        Some("paused"),
    )
    .await
    .unwrap();

    // Seed moderation queues for SEC-07
    sqlx::query(
        "INSERT INTO warnings (guild_id, channel_id, moderator_id, reason, warning_type, is_active) VALUES ($1, 1001, $2, 'Active yellow flag', 'yellow', TRUE)",
    )
    .bind(GUILD_A as i64)
    .bind(MOD_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO channel_locks (guild_id, channel_id, role_id, locked_by) VALUES ($1, 1002, $1, $2)",
    )
    .bind(GUILD_A as i64)
    .bind(MOD_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO suggestions (guild_id, author_id, title, body, status) VALUES ($1, $2, 'Test idea', 'Details', 'pending')",
    )
    .bind(GUILD_A as i64)
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // SEC-05: >25 flag_notify_user_ids rejected (400), and offline configured bot fails closed (503)
    let state_with_token = test_state(pool.clone(), true);
    state_with_token
        .mark_bot_error("Discord gateway error: secret_internal_stack_trace".to_string())
        .await;
    let admin_cookie = grant_staff_session(
        &state_with_token,
        "sess-wc-admin",
        ADMIN_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;
    let mod_cookie = grant_staff_session(
        &state_with_token,
        "sess-wc-mod",
        MOD_UID,
        GUILD_A,
        false,
        true,
        false,
    )
    .await;
    let ww_cookie = grant_staff_session(
        &state_with_token,
        "sess-wc-ww",
        WW_UID,
        GUILD_A,
        false,
        false,
        true,
    )
    .await;
    let member_cookie =
        grant_member_session(&state_with_token, "sess-wc-mem", MEMBER_UID, GUILD_A, true).await;
    let former_cookie = grant_member_session(
        &state_with_token,
        "sess-wc-former",
        FORMER_UID,
        GUILD_A,
        false,
    )
    .await;
    let router = api::build_router(state_with_token);

    let too_many_ids: Vec<String> = (0..26u64)
        .map(|i| (880_000_000_000_000_000 + i).to_string())
        .collect();
    let (st_cap, cap_body) = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/config"),
        Some(&admin_cookie),
        Some(json!({
            "welcome_graduation_threshold": 25,
            "pronoun_regex": "^\\([^()]{1,32}\\)$",
            "flag_notify_user_ids": too_many_ids
        })),
    )
    .await;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST, "body={cap_body}");
    assert!(
        cap_body["error"].as_str().unwrap_or("").contains("25"),
        "expected cap error mentioning 25, got {cap_body}"
    );

    let (st_offline, offline_body) = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/config"),
        Some(&admin_cookie),
        Some(json!({
            "welcome_graduation_threshold": 25,
            "pronoun_regex": "^\\([^()]{1,32}\\)$",
            "flag_notify_user_ids": ["880000000000000999"]
        })),
    )
    .await;
    assert_eq!(
        st_offline,
        StatusCode::SERVICE_UNAVAILABLE,
        "configured bot offline must fail closed on guild member validation: {offline_body}"
    );

    // SEC-06: Current member sees guild/network metadata; former member sees redacted shell only
    let (st_mem_portal, mem_portal) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/member/portal"),
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(st_mem_portal, StatusCode::OK, "body={mem_portal}");
    assert_eq!(mem_portal["is_guild_member"], true);
    assert_eq!(mem_portal["guild_name"], "Primary Wave C Guild");
    assert_eq!(mem_portal["network_name"], "Secret Ops Network");
    assert_eq!(mem_portal["share_tomato_economy"], true);
    assert_eq!(mem_portal["share_privacy_preferences"], true);
    assert_eq!(mem_portal["share_givebutter_supporters"], true);
    assert!(mem_portal["xp"]["next_role_reward"].is_object());

    let (st_former_portal, former_portal) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/member/portal"),
        Some(&former_cookie),
        None,
    )
    .await;
    assert_eq!(st_former_portal, StatusCode::OK, "body={former_portal}");
    assert_eq!(former_portal["is_guild_member"], false);
    assert_eq!(former_portal["guild_name"], "Community Server");
    assert!(former_portal["network_name"].is_null());
    assert_eq!(former_portal["share_tomato_economy"], false);
    assert_eq!(former_portal["share_privacy_preferences"], false);
    assert_eq!(former_portal["share_givebutter_supporters"], false);
    assert_eq!(former_portal["public_leaderboard_enabled"], false);
    assert_eq!(former_portal["qa"]["qa_enabled"], false);
    assert_eq!(
        former_portal["supporter_privacy"]["donations_enabled"],
        false
    );
    assert_eq!(
        former_portal["supporter_privacy"]["has_supporter_link"],
        false
    );
    assert_eq!(former_portal["tomato"]["shared_across_network"], false);
    assert!(former_portal["xp"]["next_role_reward"].is_null());
    // Personal DSR/restriction summary must remain accessible to former members
    assert_eq!(
        former_portal["supporter_privacy"]["active_restrictions_count"],
        1
    );

    let (st_former_priv, former_priv) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/member/privacy/state"),
        Some(&former_cookie),
        None,
    )
    .await;
    assert_eq!(st_former_priv, StatusCode::OK, "body={former_priv}");
    assert_eq!(former_priv["privacy_scope_shared"], false);
    assert!(former_priv["network_name"].is_null());

    // SEC-07: Overview sanitizes `bot_error` for non-admins and gates moderation queue counts on `can_moderate`
    let (st_ww, ww_ov) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/overview"),
        Some(&ww_cookie),
        None,
    )
    .await;
    assert_eq!(st_ww, StatusCode::OK, "body={ww_ov}");
    assert_eq!(ww_ov["bot_error"], "bot_disconnected");
    assert_eq!(ww_ov["open_flags_count"], 0);
    assert_eq!(ww_ov["active_locks_count"], 0);
    assert_eq!(ww_ov["pending_suggestions_count"], 0);
    assert_eq!(ww_ov["active_ask_mod_count"], 0);
    assert_eq!(ww_ov["recent_flags"], json!([]));

    let (st_mod, mod_ov) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/overview"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st_mod, StatusCode::OK, "body={mod_ov}");
    assert_eq!(mod_ov["bot_error"], "bot_disconnected");
    assert_eq!(mod_ov["open_flags_count"], 1);
    assert_eq!(mod_ov["active_locks_count"], 1);
    assert_eq!(mod_ov["pending_suggestions_count"], 1);

    let (st_adm, adm_ov) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/overview"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_adm, StatusCode::OK, "body={adm_ov}");
    assert_eq!(
        adm_ov["bot_error"],
        "Discord gateway error: secret_internal_stack_trace"
    );
    assert_eq!(adm_ov["open_flags_count"], 1);
    assert_eq!(adm_ov["active_locks_count"], 1);
    assert_eq!(adm_ov["pending_suggestions_count"], 1);
}

// =============================================================================
// PRIV-06, PRIV-10, Wave B Nit #2, HYG-03
// =============================================================================

#[tokio::test]
async fn priv06_priv10_nit2_hyg03_donor_verify_restrictions_consents_and_dsr_actor_name() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // PRIV-06: verify_self_service_link rejects when no active non-refunded donation exists
    let email = "donor@example.com";
    let email_hash = hash_donor_email(email, HASH_SECRET).unwrap();
    let masked = mask_email(email);
    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_A,
            provider: "givebutter".to_string(),
            external_transaction_id: "tx_refunded_only".to_string(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some(masked.clone()),
            amount_cents: 2500,
            refunded_cents: 2500,
            currency: "USD".to_string(),
            status: "refunded".to_string(),
            is_recurring: false,
            campaign_code: None,
            donated_at: "2026-12-01T00:00:00Z".to_string(),
            refunded_at: Some("2026-12-02T00:00:00Z".to_string()),
            source: "webhook".to_string(),
        },
    )
    .await
    .unwrap();

    let err =
        db::donations::verify_self_service_link(&pool, GUILD_A, MEMBER_UID, &email_hash, &masked)
            .await
            .expect_err("refunded-only donation must fail atomic verify_self_service_link");
    assert!(matches!(err, DonationError::Conflict(_)), "got {err:?}");

    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_A,
            provider: "givebutter".to_string(),
            external_transaction_id: "tx_qualifying_ok".to_string(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some(masked.clone()),
            amount_cents: 2500,
            refunded_cents: 0,
            currency: "USD".to_string(),
            status: "succeeded".to_string(),
            is_recurring: false,
            campaign_code: None,
            donated_at: "2026-12-03T00:00:00Z".to_string(),
            refunded_at: None,
            source: "webhook".to_string(),
        },
    )
    .await
    .unwrap();
    let verified =
        db::donations::verify_self_service_link(&pool, GUILD_A, MEMBER_UID, &email_hash, &masked)
            .await
            .expect("qualifying donation should verify link");
    assert_eq!(verified.status, "verified");

    // PRIV-10: add_restriction rejects dead `profile_analytics`, while legacy rows can still be lifted
    let scope_key = format!("guild:{GUILD_A}");
    let dead_err =
        db::privacy::add_restriction(&pool, &scope_key, MEMBER_UID, "profile_analytics", None)
            .await
            .expect_err("dead profile_analytics restriction must be rejected on add");
    assert!(matches!(dead_err, PrivacyError::Validation(_)));

    sqlx::query(
        "INSERT INTO processing_restrictions (scope_key, user_id, restriction_type, reason) VALUES ($1, $2, 'profile_analytics', 'legacy')",
    )
    .bind(&scope_key)
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, MEMBER_UID, "profile_analytics")
            .await
            .unwrap()
    );
    assert!(
        db::privacy::lift_restriction(
            &pool,
            &scope_key,
            MEMBER_UID,
            "profile_analytics",
            ADMIN_UID
        )
        .await
        .unwrap()
    );
    assert!(
        !db::privacy::is_restricted(&pool, &scope_key, MEMBER_UID, "profile_analytics")
            .await
            .unwrap()
    );

    // Wave B verifier nit #2: revoking `profile_data` / `census_data` creates active
    // `processing_restrictions` rows so 730-day consent retention never silently lifts a live pause.
    db::privacy::revoke_consent(&pool, &scope_key, MEMBER_UID, "profile_data")
        .await
        .unwrap();
    db::privacy::revoke_consent(&pool, &scope_key, MEMBER_UID, "census_data")
        .await
        .unwrap();
    sqlx::query(
        "UPDATE privacy_consents SET revoked_at = '2020-01-01T00:00:00Z' WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(&scope_key)
    .bind(MEMBER_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    let ret = db::privacy::run_retention_cleanup(&pool, GUILD_A, Some(HASH_SECRET))
        .await
        .unwrap();
    assert!(ret.revoked_consents_scrubbed >= 2);
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, MEMBER_UID, "profile_data")
            .await
            .unwrap(),
        "profile_data pause must survive 730-day consent retention scrub"
    );
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, MEMBER_UID, "census_data")
            .await
            .unwrap(),
        "census_data pause must survive 730-day consent retention scrub"
    );

    // HYG-03: Admin DSR verify/update/execute populate non-empty `actor_name` in `admin_audit_logs`
    let state = test_state(pool.clone(), false);
    let admin_cookie = grant_staff_session(
        &state,
        "sess-wc-dsr-admin",
        ADMIN_UID,
        GUILD_A,
        true,
        true,
        false,
    )
    .await;
    let router = api::build_router(state);

    let (dsr_id,): (i64,) = sqlx::query_as(
        "INSERT INTO data_subject_requests (guild_id, discord_user_id, discord_username, request_type, status, identity_verified, requester_notes) VALUES ($1, $2, 'targetuser', 'erasure', 'pending', FALSE, 'delete me') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (st_v, body_v) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/dsrs/{dsr_id}/verify-identity"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_v, StatusCode::OK, "body={body_v}");

    let (st_u, body_u) = send_json(
        &router,
        Method::PATCH,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/dsrs/{dsr_id}"),
        Some(&admin_cookie),
        Some(json!({ "admin_notes": "verified by staff" })),
    )
    .await;
    assert_eq!(st_u, StatusCode::OK, "body={body_u}");

    let step_up_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_A),
        &admin_cookie,
        "privacy_erasure",
        &dsr_id.to_string(),
    )
    .await;
    let (st_e, body_e) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/dsrs/{dsr_id}/execute?confirm=true"),
        Some(&admin_cookie),
        Some(json!({ "step_up_token": step_up_tok })),
    )
    .await;
    assert_eq!(st_e, StatusCode::OK, "body={body_e}");

    let audit_rows: Vec<(String, String)> = sqlx::query_as(
        r#"
        SELECT action, actor_name
        FROM admin_audit_logs
        WHERE guild_id = $1
          AND action IN (
              'privacy.dsr_identity_verified',
              'privacy.dsr_updated',
              'privacy.dsr_erasure_executed'
          )
        ORDER BY id ASC
        "#,
    )
    .bind(GUILD_A as i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        audit_rows.len(),
        3,
        "expected 3 DSR audit rows: {audit_rows:?}"
    );
    for (action, actor_name) in &audit_rows {
        assert_eq!(
            actor_name, "Tester",
            "DSR audit action `{action}` must populate authenticated actor_name instead of empty string"
        );
    }
}

// =============================================================================
// PRIV-11, PRIV-12, PRIV-13: Partial Refunds, Currency Breakdown, Dup Page Guard
// =============================================================================

#[tokio::test]
async fn priv11_priv12_priv13_donations_partial_refunds_currency_stats_and_duplicate_page_guard() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone(), false);
    let router = api::build_router(state);

    // PRIV-11: Two sequential $50 partial refund webhooks on a $100 donation accumulate to $100
    // and transition status to `refunded`, auto-revoking the verified donor link; replay is idempotent.
    let (st1, _) = send_givebutter_webhook(
        &router,
        &json!({
            "id": "evt_orig_100",
            "event": "transaction.succeeded",
            "data": {
                "id": "tx_split_100",
                "email": "split@example.com",
                "amount": 100.0,
                "currency": "USD",
                "status": "succeeded"
            }
        }),
    )
    .await;
    assert_eq!(st1, StatusCode::OK);

    let split_hash = hash_donor_email("split@example.com", HASH_SECRET).unwrap();
    let link = db::donations::verify_self_service_link(
        &pool,
        GUILD_A,
        MEMBER_UID,
        &split_hash,
        &mask_email("split@example.com"),
    )
    .await
    .unwrap();
    assert_eq!(link.status, "verified");

    let refund_1_payload = json!({
        "id": "evt_ref_part_1",
        "event": "refund.created",
        "data": {
            "transaction_id": "tx_split_100",
            "amount": 50.0,
            "currency": "USD"
        }
    });
    let (st_r1, _) = send_givebutter_webhook(&router, &refund_1_payload).await;
    assert_eq!(st_r1, StatusCode::OK);

    // Replay of evt_ref_part_1 must be a duplicate no-op (not double-counting to $100).
    let (st_r1_dup, body_r1_dup) = send_givebutter_webhook(&router, &refund_1_payload).await;
    assert_eq!(st_r1_dup, StatusCode::OK);
    assert_eq!(body_r1_dup["status"], "duplicate");

    let (status_after_1, ref_after_1): (String, i64) = sqlx::query_as(
        "SELECT status, refunded_cents FROM donation_records WHERE guild_id = $1 AND external_transaction_id = 'tx_split_100'",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status_after_1, "partially_refunded");
    assert_eq!(ref_after_1, 5000);

    // Second $50 partial refund completes the full $100 refund and auto-revokes the link.
    let (st_r2, _) = send_givebutter_webhook(
        &router,
        &json!({
            "id": "evt_ref_part_2",
            "event": "refund.created",
            "data": {
                "transaction_id": "tx_split_100",
                "amount": 50.0,
                "currency": "USD"
            }
        }),
    )
    .await;
    assert_eq!(st_r2, StatusCode::OK);

    let (status_after_2, ref_after_2): (String, i64) = sqlx::query_as(
        "SELECT status, refunded_cents FROM donation_records WHERE guild_id = $1 AND external_transaction_id = 'tx_split_100'",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status_after_2, "refunded");
    assert_eq!(ref_after_2, 10000);

    let (link_status,): (String,) =
        sqlx::query_as("SELECT status FROM donor_member_links WHERE id = $1")
            .bind(link.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(link_status, "revoked");

    // PRIV-12: get_overview_stats filters out failed/pending/refunded and groups net cents by currency.
    for (tx_id, amount, refunded, currency, status) in [
        ("tx_usd_ok", 5000, 0, "USD", "succeeded"),
        ("tx_usd_part", 2000, 500, "USD", "partially_refunded"),
        ("tx_eur_ok", 3000, 0, "EUR", "succeeded"),
        ("tx_usd_failed", 10_000, 0, "USD", "failed"),
        ("tx_usd_pending", 7500, 0, "USD", "pending"),
    ] {
        db::donations::upsert_donation_record(
            &pool,
            &UpsertDonationRecordInput {
                guild_id: GUILD_A,
                provider: "givebutter".to_string(),
                external_transaction_id: tx_id.to_string(),
                donor_email_hash: None,
                masked_email: None,
                amount_cents: amount,
                refunded_cents: refunded,
                currency: currency.to_string(),
                status: status.to_string(),
                is_recurring: false,
                campaign_code: None,
                donated_at: "2026-12-05T00:00:00Z".to_string(),
                refunded_at: None,
                source: "reconciliation".to_string(),
            },
        )
        .await
        .unwrap();
    }

    let stats = db::donations::get_overview_stats(&pool, GUILD_A)
        .await
        .unwrap();
    assert_eq!(
        stats.total_net_cents, 9500,
        "failed and pending records must be excluded from total_net_cents"
    );
    assert_eq!(stats.net_cents_by_currency.get("USD"), Some(&6500));
    assert_eq!(stats.net_cents_by_currency.get("EUR"), Some(&3000));
    assert_eq!(stats.net_cents_by_currency.len(), 2);

    // PRIV-13: duplicate-page loop guard still triggers when a page includes an unparseable item
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&hits);
    let mock = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                Json(json!({
                    "data": [
                        { "id": "tx_dup_1", "amount": 25.0, "status": "succeeded" },
                        { "malformed": true }
                    ],
                    "links": { "next": format!("http://mock/transactions?page={}", page + 1) }
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = common::AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    }));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let fetched =
        fetch_givebutter_transactions_with_meta(&client, &format!("http://{addr}"), "k", 10)
            .await
            .unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    assert!(fetched.truncated);
    assert!(fetched.stopped_on_duplicate_page);
}

// =============================================================================
// PRIV-14 & PRIV-15: Global Session Prune, Donor/Restriction/ModLog Retention, Audit Redaction
// =============================================================================

#[tokio::test]
async fn priv14_priv15_retention_completeness_and_self_erasure_pseudonymization() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // PRIV-14a: Global prune_stale_sessions removes orphaned expired sessions (zero guild rows)
    db::sessions::create_session(
        &pool,
        &NewSession {
            id: "orphan-expired-session",
            public_id: "pub-orphan-expired",
            user_id: MEMBER_UID,
            username: "orphan",
            display_name: "Orphan",
            avatar_url: None,
            is_admin: false,
            is_moderator: false,
            is_welcome_wagon: false,
            is_guild_member: false,
            session_scope: "member",
            user_agent: None,
            expires_at: Utc::now() - Duration::hours(2),
        },
    )
    .await
    .unwrap();
    let pruned = db::sessions::prune_stale_sessions(&pool).await.unwrap();
    assert!(pruned >= 1);

    // PRIV-14b: Retention prunes >180d synced revoked donor links (preserving unsynced ones),
    // scrubs >730d lifted restrictions (`user_id = 0, reason = NULL`), and pseudonymizes legacy
    // `privacy_self_erasure` moderation logs.
    let hash_synced = hash_donor_email("synced@example.com", HASH_SECRET).unwrap();
    let hash_unsynced = hash_donor_email("unsynced@example.com", HASH_SECRET).unwrap();
    sqlx::query(
        r#"
        INSERT INTO donor_member_links (
            guild_id, member_id, donor_email_hash, masked_email, status,
            revoked_at, role_synced_at, updated_at
        )
        VALUES
            ($1, $2, $3, 's***d@e***.com', 'revoked', '2020-01-01T00:00:00Z', '2020-01-02T00:00:00Z', '2020-01-02T00:00:00Z'),
            ($1, $2, $4, 'u***d@e***.com', 'revoked', '2020-01-01T00:00:00Z', NULL, '2020-01-01T00:00:00Z')
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(MEMBER_UID as i64)
    .bind(&hash_synced)
    .bind(&hash_unsynced)
    .execute(&pool)
    .await
    .unwrap();

    let scope_key = format!("guild:{GUILD_A}");
    let (old_lifted_id,): (i64,) = sqlx::query_as(
        "INSERT INTO processing_restrictions (scope_key, user_id, restriction_type, reason, created_at, lifted_at, lifted_by) VALUES ($1, $2, 'xp_tracking', 'sensitive reason', '2020-01-01T00:00:00Z', '2020-01-02T00:00:00Z', $3) RETURNING id",
    )
    .bind(&scope_key)
    .bind(MEMBER_UID as i64)
    .bind(ADMIN_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (legacy_log_id,): (i64,) = sqlx::query_as(
        "INSERT INTO moderation_logs (guild_id, action, target_user_id, moderator_id, reason) VALUES ($1, 'privacy_self_erasure', $2, $2, 'legacy self erasure') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(MEMBER_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();

    let ret = db::privacy::run_retention_cleanup(&pool, GUILD_A, Some(HASH_SECRET))
        .await
        .unwrap();
    assert_eq!(ret.revoked_donor_links_pruned, 1);
    assert_eq!(ret.self_erasure_logs_pseudonymized, 1);

    let (remaining_unsynced,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM donor_member_links WHERE guild_id = $1 AND donor_email_hash = $2",
    )
    .bind(GUILD_A as i64)
    .bind(&hash_unsynced)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_unsynced, 1,
        "unsynced revoked donor link awaiting role cleanup must not be pruned"
    );

    let (lifted_uid, lifted_reason, lifted_by): (i64, Option<String>, Option<i64>) =
        sqlx::query_as(
            "SELECT user_id, reason, lifted_by FROM processing_restrictions WHERE id = $1",
        )
        .bind(old_lifted_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(lifted_uid, 0);
    assert!(lifted_reason.is_none());
    assert!(lifted_by.is_none());

    let (leg_target, leg_mod): (Option<i64>, i64) =
        sqlx::query_as("SELECT target_user_id, moderator_id FROM moderation_logs WHERE id = $1")
            .bind(legacy_log_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(leg_target.is_none());
    assert_eq!(leg_mod, 0);

    // Self-service erasure via API must write pseudonymized `privacy_self_erasure` (no plaintext UID)
    let state = test_state(pool.clone(), false);
    let member_cookie =
        grant_member_session(&state, "sess-wc-self-del", TARGET_UID, GUILD_A, true).await;
    let router = api::build_router(state);
    let (preview_status, preview) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/member/privacy/delete"),
        Some(&member_cookie),
        Some(json!({ "confirm": false, "scope": "guild" })),
    )
    .await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    let (st_del, body_del) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/member/privacy/delete"),
        Some(&member_cookie),
        Some(
            json!({ "confirm": true, "scope": "guild", "preview_token":preview["preview_token"] }),
        ),
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "body={body_del}");
    assert_eq!(body_del["deleted"], true);

    let (new_target, new_mod, new_reason): (Option<i64>, i64, String) = sqlx::query_as(
        "SELECT target_user_id, moderator_id, reason FROM moderation_logs WHERE guild_id = $1 AND action = 'privacy_self_erasure' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(new_target.is_none());
    assert_eq!(new_mod, 0);
    assert!(
        !new_reason.contains(&TARGET_UID.to_string()),
        "self-erasure reason must not leak plaintext user ID: {new_reason}"
    );
    assert!(new_reason.contains("subject_hmac="));

    // PRIV-15: Plaintext emails in `target_label` and `details.masked_email` are always redacted
    let entry_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Donations,
            "donations.link_verified",
            "Verified donor link",
        )
        .actor(Some(ADMIN_UID), "Admin")
        .target(AuditTargetType::DonorLink, 42, "real.person@example.org")
        .details(json!({
            "masked_email": "leaked.email@example.org",
            "legit_mask": "r***n@e***.org"
        })),
    )
    .await
    .unwrap();

    let (stored_label, stored_details): (String, String) =
        sqlx::query_as("SELECT target_label, details::text FROM admin_audit_logs WHERE id = $1")
            .bind(entry_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_label, "[REDACTED]");
    assert!(!stored_details.contains("leaked.email@example.org"));
    assert!(stored_details.contains("[REDACTED]"));
    assert!(stored_details.contains("r***n@e***.org"));
}

// =============================================================================
// CHAOS-11, PERF-11, HYG-11: Voice Eviction, Atomic Job Claim, Guild Session Revoke
// =============================================================================

#[tokio::test]
async fn chaos11_perf11_hyg11_voice_eviction_atomic_job_claim_and_session_revocation() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone(), false);

    // CHAOS-11: evict_user_voice_state clears BOTH active voice_xp_sessions and
    // PENDING_DEPARTED_VOICE_SETTLEMENTS for guild-scoped and platform-wide erasure.
    let now = Utc::now();
    let sample_session = VoiceXpSession {
        channel_id: 5001,
        started_at_utc: now - Duration::minutes(10),
        last_settled_at_utc: now - Duration::minutes(5),
        intervals_awarded: 1,
    };
    state
        .voice_xp_sessions
        .insert((GUILD_A, MEMBER_UID), sample_session.clone());
    state
        .voice_xp_sessions
        .insert((GUILD_B, MEMBER_UID), sample_session.clone());
    record_pending_departed_voice_settlement(
        GUILD_A,
        MEMBER_UID,
        sample_session.clone(),
        now,
        vec![],
        1,
    );
    record_pending_departed_voice_settlement(GUILD_B, MEMBER_UID, sample_session, now, vec![], 1);

    evict_user_voice_state(&state, Some(GUILD_A), MEMBER_UID).await;
    assert!(!state.voice_xp_sessions.contains_key(&(GUILD_A, MEMBER_UID)));
    assert_eq!(pending_departed_voice_settlement_count(GUILD_A), 0);
    assert!(state.voice_xp_sessions.contains_key(&(GUILD_B, MEMBER_UID)));
    assert_eq!(pending_departed_voice_settlement_count(GUILD_B), 1);

    evict_user_voice_state(&state, None, MEMBER_UID).await;
    assert!(!state.voice_xp_sessions.contains_key(&(GUILD_B, MEMBER_UID)));
    assert_eq!(pending_departed_voice_settlement_count(GUILD_B), 0);

    // PERF-11: Atomic try_claim_due_job lets exactly 1 concurrent caller win, and
    // release_claim_for_retry allows immediate retry on failure.
    let mut handles = Vec::with_capacity(8);
    for _ in 0..8 {
        let p = pool.clone();
        handles.push(tokio::spawn(async move {
            db::jobs::try_claim_due_job(&p, GUILD_A, "atomic_claim_test", Duration::hours(24))
                .await
                .unwrap()
        }));
    }
    let mut winners = 0usize;
    for h in handles {
        if h.await.unwrap() {
            winners += 1;
        }
    }
    assert_eq!(
        winners, 1,
        "exactly one concurrent worker may claim a due job"
    );

    db::jobs::release_claim_for_retry(&pool, GUILD_A, "atomic_claim_test", Duration::hours(24))
        .await
        .unwrap();
    assert!(
        db::jobs::try_claim_due_job(&pool, GUILD_A, "atomic_claim_test", Duration::hours(24))
            .await
            .unwrap(),
        "released claim must be immediately re-claimable for retry"
    );

    // HYG-11: revoke_guild_user_sessions writes durable `session_guild_revocations` so old
    // cookies fail immediately with 401 `session_revoked_for_guild`.
    let cookie = grant_member_session(&state, "sess-hyg11-member", MEMBER_UID, GUILD_A, true).await;
    let hashed = db::sessions::hash_session_token("sess-hyg11-member");
    let revoked_count = db::sessions::revoke_guild_user_sessions(&pool, GUILD_A, true, MEMBER_UID)
        .await
        .unwrap();
    assert!(revoked_count >= 1);
    assert!(
        db::sessions::is_session_revoked_for_guild(&pool, &hashed, GUILD_A)
            .await
            .unwrap()
    );

    let router = api::build_router(state);
    let (st_rev, body_rev) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/member/portal"),
        Some(&cookie),
        None,
    )
    .await;
    assert_eq!(st_rev, StatusCode::UNAUTHORIZED, "body={body_rev}");
    assert_eq!(body_rev["code"], "session_revoked_for_guild");
}
