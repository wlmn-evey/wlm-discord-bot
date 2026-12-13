mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::NaiveDate;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use wlm_discord_bot::db::ask_mod::{AskModError, NewAskModInquiry, NewAskModMessage};
use wlm_discord_bot::db::donations::{UpsertDonationRecordInput, hash_donor_email};
use wlm_discord_bot::db::moderation_cases::ModCaseError;
use wlm_discord_bot::db::networks::CreateNetworkInput;
use wlm_discord_bot::db::privacy::{ACTIVE_CONSENT_TYPES, ErasureExecutionOptions, PrivacyScope};
use wlm_discord_bot::db::profiles::{
    ProfileError, UpsertMemberProfileInput, UpsertProfileModalInput,
};
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 960_000_000_000_000_001;
const GUILD_B: u64 = 960_000_000_000_000_002;

const OWNER_UID: u64 = 961_000_000_000_000_001;
const ADMIN_A_UID: u64 = 961_000_000_000_000_002;
const MOD_ISSUER_UID: u64 = 961_000_000_000_000_003;
const MOD_REVIEWER_UID: u64 = 961_000_000_000_000_004;
const TARGET_UID: u64 = 961_000_000_000_000_010;
const STAFF_ERASED_UID: u64 = 961_000_000_000_000_020;

const HASH_SECRET: &str = "wave-b-test-hmac-secret-at-least-32-bytes-long!!";

fn test_state(pool: sqlx::PgPool, with_archive_secret: bool) -> AppState {
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".to_string(),
        format!("{GUILD_A},{GUILD_B}"),
    );
    env.insert("BOT_OWNER_IDS".to_string(), OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".to_string(),
        "wave-b-session-secret-0123456789abcdef0123456789abcdef".to_string(),
    );
    if with_archive_secret {
        env.insert(
            "PRIVACY_ARCHIVE_HASH_SECRET".to_string(),
            HASH_SECRET.to_string(),
        );
    }
    env.insert(
        "DONATION_CLAIM_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn seed_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary Wave B Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Secondary Wave B Guild", None, true)
        .await
        .unwrap();
}

async fn grant_guild_session(
    state: &AppState,
    sid: &str,
    uid: u64,
    guild_id: u64,
    is_admin: bool,
    is_mod: bool,
) -> String {
    let cookie =
        common::create_signed_session_cookie(state, sid, uid, is_admin, is_mod, false).await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        is_admin,
        is_mod,
        false,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn send_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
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
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
    };
    (status, headers, json)
}

// =============================================================================
// PRIV-02 (Decision 4A): Decoupled Daily Retention + Abandoned DSR Scrubbing
// =============================================================================

#[tokio::test]
async fn priv02_decision_4a_decoupled_retention_and_abandoned_dsr_scrub() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // Seed an old completed DSR (>365d old), an abandoned pending DSR (>90d old),
    // a recent pending DSR, an old SAM history row, and a stale session.
    sqlx::query(
        r#"
        INSERT INTO data_subject_requests (
            guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, requester_notes, completed_at, created_at, updated_at
        )
        VALUES
            ($1, $2, 'completeduser', 'access', 'completed', TRUE, 'old notes', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
            ($1, $3, 'abandoneduser', 'access', 'pending', FALSE, 'forgotten request PII', NULL, '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z'),
            ($1, $4, 'freshuser', 'access', 'pending', FALSE, 'recent request', NULL, utc_now_iso(), utc_now_iso())
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind((TARGET_UID + 1) as i64)
    .bind((TARGET_UID + 2) as i64)
    .execute(&pool)
    .await
    .unwrap();

    let (run_id,): (i64,) = sqlx::query_as(
        "INSERT INTO sam_appraisal_runs (guild_id, channel_count, avg_score, underutilized_count, triggered_by, created_at) VALUES ($1, 1, 42.0, 0, 'test', '2020-01-01T00:00:00Z') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO sam_report_history (run_id, guild_id, channel_id, channel_name, category_name, health_score, message_count_14d, moderation_actions_14d, is_underutilized, recorded_at) VALUES ($1, $2, 777, 'old-chan', 'cat', 42, 5, 0, FALSE, '2020-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(GUILD_A as i64)
    .execute(&pool)
    .await
    .unwrap();

    // 1. Run via API WITHOUT PRIVACY_ARCHIVE_HASH_SECRET -> 200 OK, archive skipped, Steps 1a & 2-12 run!
    let state_no_secret = test_state(pool.clone(), false);
    let admin_cookie = grant_guild_session(
        &state_no_secret,
        "sess-priv02-admin",
        ADMIN_A_UID,
        GUILD_A,
        true,
        true,
    )
    .await;
    let router_no_secret = api::build_router(state_no_secret);

    let (st_cfg, _, cfg_json) = send_json(
        &router_no_secret,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/settings"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);
    assert_eq!(cfg_json["archive_hash_secret_configured"], false);

    let (st_run, _, report) = send_json(
        &router_no_secret,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/retention/run"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_run, StatusCode::OK, "body={report}");
    assert_eq!(report["dsr_archive_skipped_missing_secret"], true);
    assert_eq!(report["dsrs_archived"], 0);
    assert_eq!(report["abandoned_dsrs_scrubbed"], 1);
    assert_eq!(report["sam_history_pruned"], 1);

    // Abandoned >90d DSR was scrubbed and auto-closed to `rejected`; fresh DSR untouched;
    // completed DSR preserved awaiting valid archive secret.
    let (ab_status, ab_user, ab_notes): (String, Option<String>, String) = sqlx::query_as(
        "SELECT status, discord_username, requester_notes FROM data_subject_requests WHERE discord_user_id = $1",
    )
    .bind((TARGET_UID + 1) as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ab_status, "rejected");
    assert!(ab_user.is_none());
    assert_eq!(ab_notes, "[redacted]");

    let (fresh_status, fresh_user): (String, Option<String>) = sqlx::query_as(
        "SELECT status, discord_username FROM data_subject_requests WHERE discord_user_id = $1",
    )
    .bind((TARGET_UID + 2) as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fresh_status, "pending");
    assert_eq!(fresh_user.as_deref(), Some("freshuser"));

    let (completed_still_present,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM data_subject_requests WHERE discord_user_id = $1 AND status = 'completed'",
    )
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(completed_still_present, 1);

    // 2. Run WITH a valid 32+ char secret -> archive_hash_secret_configured = true and completed DSR archives!
    let state_with_secret = test_state(pool.clone(), true);
    let router_with_secret = api::build_router(state_with_secret);
    let (st_cfg2, _, cfg2) = send_json(
        &router_with_secret,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/settings"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_cfg2, StatusCode::OK);
    assert_eq!(cfg2["archive_hash_secret_configured"], true);

    let (st_run2, _, report2) = send_json(
        &router_with_secret,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/retention/run"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_run2, StatusCode::OK, "body={report2}");
    assert_eq!(report2["dsr_archive_skipped_missing_secret"], false);
    assert_eq!(report2["dsrs_archived"], 1);
}

// =============================================================================
// PRIV-03 (Decision 5A): Real profile_data & census_data Enforcement + Sync
// =============================================================================

#[tokio::test]
async fn priv03_decision_5a_profile_census_enforcement_and_consent_sync() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let scope_key = db::networks::guild_scope_key(GUILD_A);

    // 1. Legacy "data_processing" dropped from ACTIVE_CONSENT_TYPES & API options
    assert!(
        !ACTIVE_CONSENT_TYPES
            .iter()
            .any(|(k, _)| *k == "data_processing")
    );

    let state = test_state(pool.clone(), true);
    let member_cookie = grant_guild_session(
        &state,
        "sess-priv03-member",
        TARGET_UID,
        GUILD_A,
        false,
        false,
    )
    .await;
    let router = api::build_router(state);

    let (st_state, _, state_json) = send_json(
        &router,
        Method::GET,
        &format!("/api/member/privacy/state?guild_id={GUILD_A}"),
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(st_state, StatusCode::OK);
    let consent_keys: Vec<&str> = state_json["consent_options"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["key"].as_str())
        .collect();
    assert!(!consent_keys.contains(&"data_processing"));
    assert!(consent_keys.contains(&"profile_data"));
    assert!(consent_keys.contains(&"census_data"));

    // 2. Overlapping consent/restriction 1:1 sync (`xp_tracking`, `game_participation`, `qa_participation`)
    db::privacy::grant_consent(&pool, &scope_key, TARGET_UID, "xp_tracking", "member")
        .await
        .unwrap();
    assert!(
        !db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "xp_tracking")
            .await
            .unwrap()
    );

    // Revoking xp_tracking consent activates the xp_tracking restriction!
    db::privacy::revoke_consent(&pool, &scope_key, TARGET_UID, "xp_tracking")
        .await
        .unwrap();
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "xp_tracking")
            .await
            .unwrap()
    );

    // Granting xp_tracking consent lifts the xp_tracking restriction!
    db::privacy::grant_consent(&pool, &scope_key, TARGET_UID, "xp_tracking", "member")
        .await
        .unwrap();
    assert!(
        !db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "xp_tracking")
            .await
            .unwrap()
    );

    // Adding game_participation restriction revokes an active game_participation consent,
    // and lifting it restores the consent!
    db::privacy::grant_consent(
        &pool,
        &scope_key,
        TARGET_UID,
        "game_participation",
        "member",
    )
    .await
    .unwrap();
    db::privacy::add_restriction(&pool, &scope_key, TARGET_UID, "game_participation", None)
        .await
        .unwrap();
    assert!(
        db::privacy::list_active_consents(&pool, &scope_key, TARGET_UID)
            .await
            .unwrap()
            .iter()
            .all(|c| c.consent_type != "game_participation")
    );
    db::privacy::lift_restriction(
        &pool,
        &scope_key,
        TARGET_UID,
        "game_participation",
        TARGET_UID,
    )
    .await
    .unwrap();
    assert!(
        db::privacy::list_active_consents(&pool, &scope_key, TARGET_UID)
            .await
            .unwrap()
            .iter()
            .any(|c| c.consent_type == "game_participation")
    );

    // 3. `profile_data` real runtime enforcement (blocks edits, hides profile, skips birthdays)
    db::profiles::upsert_profile(
        &pool,
        GUILD_A,
        TARGET_UID,
        &UpsertMemberProfileInput {
            display_name: "Alice".to_string(),
            pronouns: Some("she/her".to_string()),
            birthday_month: Some(6),
            birthday_day: Some(15),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(
        db::profiles::get_profile(&pool, GUILD_A, TARGET_UID)
            .await
            .unwrap()
            .is_some()
    );
    let bday_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    assert_eq!(
        db::profiles::find_unannounced_birthdays_for_date(&pool, GUILD_A, &scope_key, bday_date)
            .await
            .unwrap()
            .len(),
        1
    );

    // Revoke profile_data consent (even without a prior active grant -> still enforces!)
    db::privacy::revoke_consent(&pool, &scope_key, TARGET_UID, "profile_data")
        .await
        .unwrap();
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "profile_data")
            .await
            .unwrap()
    );
    assert!(
        db::profiles::get_profile(&pool, GUILD_A, TARGET_UID)
            .await
            .unwrap()
            .is_none(),
        "Revoked profile_data must hide profile from get_profile"
    );
    assert!(
        db::profiles::find_unannounced_birthdays_for_date(&pool, GUILD_A, &scope_key, bday_date)
            .await
            .unwrap()
            .is_empty(),
        "Revoked profile_data must skip member in birthday queries"
    );
    let (admin_list, admin_total) = db::profiles::list_profiles_admin(&pool, GUILD_A, None, 25, 0)
        .await
        .unwrap();
    assert_eq!(admin_total, 0);
    assert!(admin_list.is_empty());

    let modal_err = db::profiles::upsert_profile_modal_fields(
        &pool,
        GUILD_A,
        TARGET_UID,
        &UpsertProfileModalInput {
            display_name: "Blocked Edit".to_string(),
            pronouns: None,
            bio: None,
            location: None,
            birthday_month: None,
            birthday_day: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(modal_err, ProfileError::Validation(_)));

    // Re-granting profile_data restores visibility and editability!
    db::privacy::grant_consent(&pool, &scope_key, TARGET_UID, "profile_data", "member")
        .await
        .unwrap();
    assert!(
        !db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "profile_data")
            .await
            .unwrap()
    );
    assert!(
        db::profiles::get_profile(&pool, GUILD_A, TARGET_UID)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        db::profiles::find_unannounced_birthdays_for_date(&pool, GUILD_A, &scope_key, bday_date)
            .await
            .unwrap()
            .len(),
        1
    );

    // 4. `census_data` real runtime enforcement (blocks future submissions & clears saved responses)
    let (cat_id,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_categories (guild_id, name, created_by) VALUES ($1, 'Region', $2) RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(ADMIN_A_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (opt_id,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_options (guild_id, category_id, label) VALUES ($1, $2, 'PNW') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(cat_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO onboarding_census_responses (guild_id, user_id, category_id, option_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind(cat_id)
    .bind(opt_id)
    .execute(&pool)
    .await
    .unwrap();
    db::privacy::grant_consent(&pool, &scope_key, TARGET_UID, "census_data", "onboarding")
        .await
        .unwrap();

    // Revoking census_data clears onboarding_census_responses immediately and marks restricted!
    db::privacy::revoke_consent(&pool, &scope_key, TARGET_UID, "census_data")
        .await
        .unwrap();
    assert!(
        db::privacy::is_restricted(&pool, &scope_key, TARGET_UID, "census_data")
            .await
            .unwrap()
    );
    let (remaining_census,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM onboarding_census_responses WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_census, 0,
        "Revoking census_data must clear saved census responses"
    );
}

// =============================================================================
// PRIV-04: GDPR Erasure & Export Completeness
// =============================================================================

#[tokio::test]
async fn priv04_erasure_and_export_completeness() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // Seed users.notes, channel flag report, staff-actor refs across all remaining tables,
    // free-text PII columns, revoked-after-verified donor link + donation_record,
    // closed & active DSRs, non-exempt admin_audit_logs, and sessions.manageable_guilds_json.
    sqlx::query(
        "INSERT INTO users (guild_id, user_id, xp, level, is_approved, notes) VALUES ($1, $2, 120, 2, TRUE, 'Legacy member note PII')",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Channel flag report filed by TARGET_UID (user_id IS NULL) + user warning resolved by STAFF_ERASED_UID
    sqlx::query(
        "INSERT INTO warnings (guild_id, channel_id, user_id, moderator_id, reason, warning_type, resolved_by)
         VALUES ($1, 555, NULL, $2, 'Channel heat flag', 'yellow', $3),
                ($1, 555, $2, $3, 'User warning', 'yellow', $3)",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind(STAFF_ERASED_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Non-exempt & exempt admin_audit_logs targeting TARGET_UID
    db::admin_audit::record(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Xp,
            "xp.adjusted",
            "Adjusted XP for target",
        )
        .actor(Some(STAFF_ERASED_UID), "StaffName")
        .target(AuditTargetType::Member, TARGET_UID, "Target")
        .target_user_ref(TARGET_UID),
    )
    .await;
    db::admin_audit::record(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Privacy,
            "privacy.dsr_identity_verified",
            "Exempt privacy compliance entry",
        )
        .actor(Some(STAFF_ERASED_UID), "StaffName")
        .target(AuditTargetType::Member, TARGET_UID, "Target")
        .target_user_ref(TARGET_UID),
    )
    .await;

    // Donation record + previously verified (now revoked) donor link
    let email_hash = hash_donor_email("donor@example.com", HASH_SECRET).unwrap();
    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_A,
            provider: "givebutter".to_string(),
            external_transaction_id: "tx-priv04-1".to_string(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some("d***r@example.com".to_string()),
            amount_cents: 2500,
            refunded_cents: 0,
            currency: "USD".to_string(),
            status: "succeeded".to_string(),
            is_recurring: false,
            campaign_code: None,
            donated_at: "2026-05-01T12:00:00Z".to_string(),
            refunded_at: None,
            source: "webhook".to_string(),
        },
    )
    .await
    .unwrap();
    sqlx::query(
        r#"
        INSERT INTO donor_member_links (
            guild_id, member_id, donor_email_hash, masked_email, status, verification_method,
            linked_by, verified_by, verified_at, revoked_by, revoked_at
        )
        VALUES
            ($1, $2, $3, 'd***r@example.com', 'revoked', 'self_service_email', $4, $4, '2026-05-02T00:00:00Z', $4, '2026-05-03T00:00:00Z'),
            ($1, $5, $3, 'd***r@example.com', 'verified', 'admin', $4, $4, '2026-05-02T00:00:00Z', NULL, NULL)
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind(&email_hash)
    .bind(STAFF_ERASED_UID as i64)
    .bind((TARGET_UID + 99) as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Free-text PII columns: Q&A, Suggestions, Ask-a-Mod (with staff reply & internal_note), Moderation Appeal
    let cat = db::qa::create_category(
        &pool,
        GUILD_A,
        "Privacy Cat",
        None,
        1,
        None,
        STAFF_ERASED_UID,
    )
    .await
    .unwrap();
    let q = db::qa::ask_question(
        &pool,
        GUILD_A,
        TARGET_UID,
        cat.id,
        "Sensitive question",
        "Sensitive body",
        &[],
        false,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE qa_questions SET moderation_reason = 'Mod PII note', close_reason = 'Close PII note', internal_close_note = 'Internal PII note' WHERE id = $1",
    )
    .bind(q.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO qa_answers (question_id, guild_id, author_id, body, status, moderation_reason)
         VALUES ($1, $2, $3, 'Sensitive answer', 'approved', 'Answer mod PII')",
    )
    .bind(q.id)
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO suggestions (guild_id, author_id, title, body, staff_response, internal_note)
         VALUES ($1, $2, 'Suggestion PII', 'Body PII', 'Staff reply mentioning Alice', 'Internal staff note Alice')",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    let inq = db::ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: TARGET_UID,
            author_name: "TargetUser",
            topic: "question",
            subject: "Private PII inquiry",
            initial_message: "Initial PII message",
            parent_channel_id: 1001,
            thread_id: 2001,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();
    db::ask_mod::update_internal_note(
        &pool,
        GUILD_A,
        inq.id,
        Some("Internal note naming TargetUser"),
    )
    .await
    .unwrap();
    db::ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_A,
            discord_message_id: Some(900_001),
            author_id: MOD_ISSUER_UID,
            author_name: "StaffMod",
            is_staff: true,
            via_dashboard: false,
            content: "Staff reply repeating TargetUser's private details",
            attachments: vec![],
        },
    )
    .await
    .unwrap();

    let case_id = db::moderation::record_action(
        &pool,
        GUILD_A,
        "warn_yellow",
        Some(TARGET_UID),
        None,
        STAFF_ERASED_UID,
        "Case reason",
    )
    .await
    .unwrap();
    sqlx::query("UPDATE moderation_logs SET voided_by = $1 WHERE id = $2")
        .bind(STAFF_ERASED_UID as i64)
        .bind(case_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO moderation_appeals (guild_id, case_id, appellant_id, original_moderator_id, action, reason, status, reviewer_id, reviewer_reason, resolved_at, timeout_at)
         VALUES ($1, $2, $3, $4, 'warn_yellow', 'Appeal PII', 'upheld', $4, 'Reviewer PII summary', utc_now_iso(), utc_now_iso())",
    )
    .bind(GUILD_A as i64)
    .bind(case_id)
    .bind(TARGET_UID as i64)
    .bind(STAFF_ERASED_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Remaining staff-actor tables for STAFF_ERASED_UID
    db::moderation_cases::create_temp_ban(
        &pool,
        GUILD_A,
        TARGET_UID + 50,
        None,
        STAFF_ERASED_UID,
        "tempban",
        60,
    )
    .await
    .unwrap();
    sqlx::query("INSERT INTO channel_locks (guild_id, channel_id, role_id, locked_by) VALUES ($1, 888, 999, $2)")
        .bind(GUILD_A as i64)
        .bind(STAFF_ERASED_UID as i64)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO moderation_templates (guild_id, name, action, reason, created_by) VALUES ($1, 'tpl1', 'warn_yellow', 'r', $2)")
        .bind(GUILD_A as i64)
        .bind(STAFF_ERASED_UID as i64)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO automod_rules (guild_id, name, rule_type, config_json, action, created_by) VALUES ($1, 'rule1', 'keyword', '{}', 'warn', $2)")
        .bind(GUILD_A as i64)
        .bind(STAFF_ERASED_UID as i64)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO raid_mode_state (guild_id, active, activated_by) VALUES ($1, TRUE, $2) ON CONFLICT (guild_id) DO UPDATE SET activated_by = $2")
        .bind(GUILD_A as i64)
        .bind(STAFF_ERASED_UID as i64)
        .execute(&pool)
        .await
        .unwrap();
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Staff Created Net".to_string(),
            slug: Some("staff-created-net".to_string()),
            description: String::new(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(STAFF_ERASED_UID),
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO guild_settings (guild_id, flag_notify_user_ids) VALUES ($1, $2)
         ON CONFLICT (guild_id) DO UPDATE SET flag_notify_user_ids = $2",
    )
    .bind(GUILD_A as i64)
    .bind(serde_json::json!([STAFF_ERASED_UID.to_string(), ADMIN_A_UID.to_string()]).to_string())
    .execute(&pool)
    .await
    .unwrap();

    // Closed + active DSRs for TARGET_UID (verified/completed by STAFF_ERASED_UID)
    sqlx::query(
        r#"
        INSERT INTO data_subject_requests (
            guild_id, discord_user_id, discord_username, request_type, status,
            identity_verified, identity_verified_by, requester_notes, completed_by, completed_at
        )
        VALUES
            ($1, $2, 'targetclosed', 'access', 'completed', TRUE, $3, 'Closed DSR PII note', $3, utc_now_iso()),
            ($1, $2, 'targetactive', 'rectification', 'in_progress', TRUE, $3, 'Active DSR note', NULL, NULL)
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind(STAFF_ERASED_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Multi-guild session with manageable_guilds_json containing GUILD_A and GUILD_B
    let state = test_state(pool.clone(), true);
    let _cookie =
        grant_guild_session(&state, "sess-priv04-multi", TARGET_UID, GUILD_B, true, true).await;
    let multi_mg = json!([
        { "id": GUILD_A.to_string(), "name": "Guild A" },
        { "id": GUILD_B.to_string(), "name": "Guild B" }
    ])
    .to_string();
    db::sessions::set_session_manageable_guilds_json(&pool, "sess-priv04-multi", Some(&multi_mg))
        .await
        .unwrap();

    db::moderation::record_action(
        &pool,
        GUILD_A,
        "note",
        Some(TARGET_UID),
        None,
        STAFF_ERASED_UID,
        "Historical confidential note",
    )
    .await
    .unwrap();
    db::moderation::record_action(
        &pool,
        GUILD_A,
        "note_deleted",
        Some(TARGET_UID),
        None,
        STAFF_ERASED_UID,
        "Historical deleted note",
    )
    .await
    .unwrap();

    // 1. Verify Export Completeness (scoped to GUILD_A and platform-wide)
    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let export_a = db::privacy::export_member_data_scoped(&pool, TARGET_UID, &scope_a)
        .await
        .unwrap();
    assert_eq!(
        export_a.sections["channel_flag_reports"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let exported_audit = export_a.sections["admin_audit_logs"].as_array().unwrap();
    assert_eq!(exported_audit.len(), 1);
    assert_eq!(exported_audit[0]["category"], "xp");
    assert_eq!(
        export_a.sections["donation_records"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "Previously verified (now revoked) donor link must still export matched donation_records"
    );

    let export_all = db::privacy::export_member_data(&pool, TARGET_UID)
        .await
        .unwrap();
    for export in [&export_a, &export_all] {
        let user = &export.sections["levels_and_approval"][0];
        assert!(user.get("xp").is_some());
        assert!(user.get("notes").is_none());
        let exported = serde_json::to_string(&export.sections).unwrap();
        for private in [
            "Legacy member note PII",
            "Historical confidential note",
            "Historical deleted note",
        ] {
            assert!(!exported.contains(private));
        }
    }
    let exported_mg = export_all.sections["sessions"][0]["manageable_guilds_json"]
        .as_str()
        .expect("platform export must include manageable_guilds_json");
    assert!(exported_mg.contains(&GUILD_A.to_string()));
    assert!(exported_mg.contains(&GUILD_B.to_string()));

    // 2. Verify Erasure Completeness for TARGET_UID on GUILD_A
    let outcome_target = db::privacy::execute_member_erasure_scoped_with_options(
        &pool,
        TARGET_UID,
        &scope_a,
        ErasureExecutionOptions::default(),
    )
    .await
    .unwrap();
    let steps = &outcome_target.summary.steps;
    assert_eq!(
        steps
            .iter()
            .find(|s| s.category == "channel_flag_reports")
            .unwrap()
            .row_count,
        1
    );
    assert_eq!(
        steps
            .iter()
            .find(|s| s.category == "data_subject_requests_closed_pii")
            .unwrap()
            .row_count,
        1
    );
    assert_eq!(
        steps
            .iter()
            .find(|s| s.category == "data_subject_requests_active")
            .unwrap()
            .row_count,
        1
    );
    assert_eq!(
        steps
            .iter()
            .find(|s| s.category == "data_subject_requests_active")
            .unwrap()
            .action,
        "exempt"
    );
    let don_step = steps
        .iter()
        .find(|s| s.category == "donation_records")
        .unwrap();
    assert_eq!(don_step.action, "exempt");
    assert_eq!(don_step.row_count, 1);

    // Check DB state after TARGET_UID erasure
    let (ch_flag_mod,): (i64,) =
        sqlx::query_as("SELECT moderator_id FROM warnings WHERE guild_id = $1 AND user_id IS NULL")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ch_flag_mod, 0);

    let (q_mod, q_close, q_internal): (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT moderation_reason, close_reason, internal_close_note FROM qa_questions WHERE id = $1")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(q_mod.as_deref(), Some("[redacted]"));
    assert_eq!(q_close.as_deref(), Some("[redacted]"));
    assert!(q_internal.is_none());

    let (a_mod,): (Option<String>,) =
        sqlx::query_as("SELECT moderation_reason FROM qa_answers WHERE question_id = $1")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(a_mod.as_deref(), Some("[redacted]"));

    let (s_resp, s_note): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT staff_response, internal_note FROM suggestions WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(s_resp.as_deref(), Some("[redacted]"));
    assert!(s_note.is_none());

    let (t_note,): (Option<String>,) =
        sqlx::query_as("SELECT internal_note FROM ask_mod_threads WHERE id = $1")
            .bind(inq.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(t_note.is_none());

    let staff_msg_contents: Vec<(String,)> =
        sqlx::query_as("SELECT content FROM ask_mod_messages WHERE inquiry_id = $1")
            .bind(inq.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        staff_msg_contents.iter().all(|(c,)| c == "[redacted]"),
        "Both member messages and staff replies inside erased private inquiry must be redacted: {staff_msg_contents:?}"
    );

    let (app_rev_reason,): (Option<String>,) =
        sqlx::query_as("SELECT reviewer_reason FROM moderation_appeals WHERE case_id = $1")
            .bind(case_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(app_rev_reason.as_deref(), Some("[redacted]"));

    let (closed_dsr_user, closed_dsr_notes): (Option<String>, String) = sqlx::query_as(
        "SELECT discord_username, requester_notes FROM data_subject_requests WHERE discord_user_id = $1 AND status = 'completed'",
    )
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(closed_dsr_user.is_none());
    assert_eq!(closed_dsr_notes, "[redacted]");

    // Surviving session on GUILD_B must have GUILD_A stripped from manageable_guilds_json while keeping GUILD_B!
    let hashed_multi = db::sessions::hash_session_token("sess-priv04-multi");
    let (mg_after,): (Option<String>,) =
        sqlx::query_as("SELECT manageable_guilds_json FROM sessions WHERE id = $1")
            .bind(&hashed_multi)
            .fetch_one(&pool)
            .await
            .unwrap();
    let mg_after_str = mg_after.expect("GUILD_B must remain in manageable_guilds_json");
    assert!(!mg_after_str.contains(&GUILD_A.to_string()));
    assert!(mg_after_str.contains(&GUILD_B.to_string()));

    // 3. Verify ALL remaining staff-actor refs scrubbed when STAFF_ERASED_UID is erased platform-wide
    let staff_summary = db::privacy::execute_member_erasure(&pool, STAFF_ERASED_UID)
        .await
        .unwrap();
    let staff_refs_cnt = staff_summary
        .steps
        .iter()
        .find(|s| s.category == "staff_actor_refs")
        .unwrap()
        .row_count;
    assert!(
        staff_refs_cnt >= 13,
        "expected all staff actor refs scrubbed, got {staff_refs_cnt}"
    );

    let (warn_mod, warn_res): (i64, Option<i64>) = sqlx::query_as(
        "SELECT moderator_id, resolved_by FROM warnings WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(warn_mod, 0);
    assert!(warn_res.is_none());

    let (ml_mod, ml_void): (i64, Option<i64>) =
        sqlx::query_as("SELECT moderator_id, voided_by FROM moderation_logs WHERE id = $1")
            .bind(case_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ml_mod, 0);
    assert!(ml_void.is_none());

    let (tb_mod,): (i64,) =
        sqlx::query_as("SELECT moderator_id FROM temp_bans WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(tb_mod, 0);

    let (cl_by,): (i64,) =
        sqlx::query_as("SELECT locked_by FROM channel_locks WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cl_by, 0);

    let (tpl_by,): (i64,) =
        sqlx::query_as("SELECT created_by FROM moderation_templates WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(tpl_by, 0);

    let (ar_by,): (i64,) =
        sqlx::query_as("SELECT created_by FROM automod_rules WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ar_by, 0);

    let (rm_by,): (Option<i64>,) =
        sqlx::query_as("SELECT activated_by FROM raid_mode_state WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(rm_by.is_none());

    let (qc_by,): (i64,) = sqlx::query_as("SELECT created_by FROM qa_categories WHERE id = $1")
        .bind(cat.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(qc_by, 0);

    let (net_by,): (Option<i64>,) =
        sqlx::query_as("SELECT created_by FROM community_networks WHERE id = $1")
            .bind(net.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(net_by.is_none());

    let (dl_linked, dl_ver): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT linked_by, verified_by FROM donor_member_links WHERE guild_id = $1 AND member_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind((TARGET_UID + 99) as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(dl_linked.is_none());
    assert!(dl_ver.is_none());

    let (notify_json,): (Option<String>,) =
        sqlx::query_as("SELECT flag_notify_user_ids FROM guild_settings WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    let notify_str = notify_json.unwrap();
    assert!(!notify_str.contains(&STAFF_ERASED_UID.to_string()));
    assert!(notify_str.contains(&ADMIN_A_UID.to_string()));
}

// =============================================================================
// PRIV-07: Guild-Scoped Self-Erasure Preserves Caller Session & Strips Staff
// =============================================================================

#[tokio::test]
async fn priv07_guild_self_erasure_preserves_caller_member_session_and_strips_staff() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone(), true);

    // Seed data for TARGET_UID in GUILD_A
    db::levels::set_user_xp(&pool, TARGET_UID, GUILD_A, 500)
        .await
        .unwrap();

    // Caller's active session (has admin grant on GUILD_A + GUILD_A in manageable_guilds_json)
    let caller_sid = "sess-priv07-caller";
    let caller_hashed = db::sessions::hash_session_token(caller_sid);
    let caller_cookie =
        grant_guild_session(&state, caller_sid, TARGET_UID, GUILD_A, true, true).await;
    db::sessions::set_session_manageable_guilds_json(
        &pool,
        caller_sid,
        Some(&json!([{ "id": GUILD_A.to_string(), "name": "Guild A" }]).to_string()),
    )
    .await
    .unwrap();

    // Another session belonging to the same user on GUILD_A (must be deleted/revoked!)
    let other_sid = "sess-priv07-other";
    let _other_cookie =
        grant_guild_session(&state, other_sid, TARGET_UID, GUILD_A, true, false).await;

    let router = api::build_router(state.clone());

    // 1. Guild-scoped self-erasure via web API
    let (preview_status, _, preview) = send_json(
        &router,
        Method::POST,
        &format!("/api/member/privacy/delete?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        Some(json!({ "confirm": false, "scope": "guild" })),
    )
    .await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    let (st_del, hdrs_del, del_json) = send_json(
        &router,
        Method::POST,
        &format!("/api/member/privacy/delete?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        Some(
            json!({ "confirm": true, "scope": "guild", "preview_token":preview["preview_token"] }),
        ),
    )
    .await;
    assert_eq!(st_del, StatusCode::OK, "body={del_json}");
    assert_eq!(del_json["deleted"], true);
    assert_eq!(del_json["session_cleared"], false);
    assert!(
        hdrs_del.get(header::SET_COOKIE).is_none(),
        "Preserved guild-scoped self-erasure must NOT clear the session cookie"
    );

    // Other session was deleted, caller's session survives as member with staff stripped!
    assert!(
        db::sessions::get_active_session(&pool, other_sid)
            .await
            .unwrap()
            .is_none()
    );
    let caller_session = db::sessions::get_active_session(&pool, caller_sid)
        .await
        .unwrap()
        .expect("caller session must survive guild-scoped self-erasure");
    assert_eq!(caller_session.session_scope, "member");
    assert!(!caller_session.is_admin);
    assert!(!caller_session.is_moderator);
    assert!(caller_session.manageable_guilds_json.is_none());
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &caller_hashed, GUILD_A)
            .await
            .unwrap()
    );

    // Follow-up member privacy state fetch succeeds (200 OK — NO 401 receipt wipe!)
    let (st_state, _, _) = send_json(
        &router,
        Method::GET,
        &format!("/api/member/privacy/state?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        None,
    )
    .await;
    assert_eq!(st_state, StatusCode::OK);

    // Follow-up staff/admin request using the downgraded session is rejected (403 Forbidden)!
    let (st_admin, _, _) = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/admin/privacy/settings"),
        Some(&caller_cookie),
        None,
    )
    .await;
    assert_eq!(st_admin, StatusCode::FORBIDDEN);

    let (replay_status, _, _) = send_json(
        &router,
        Method::POST,
        &format!("/api/member/privacy/delete?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        Some(json!({"confirm":true,"scope":"guild","preview_token":preview["preview_token"]})),
    )
    .await;
    assert_eq!(replay_status, StatusCode::CONFLICT);

    // 2. All-servers self-erasure deletes the session and returns session_cleared = true + removal cookie!
    let (preview_status, _, preview) = send_json(
        &router,
        Method::POST,
        &format!("/api/member/privacy/delete?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        Some(json!({ "confirm": false, "scope": "all" })),
    )
    .await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    let (st_all, hdrs_all, all_json) = send_json(
        &router,
        Method::POST,
        &format!("/api/member/privacy/delete?guild_id={GUILD_A}"),
        Some(&caller_cookie),
        Some(json!({ "confirm": true, "scope": "all", "preview_token":preview["preview_token"] })),
    )
    .await;
    assert_eq!(st_all, StatusCode::OK, "body={all_json}");
    assert_eq!(all_json["deleted"], true);
    assert_eq!(all_json["session_cleared"], true);
    assert!(hdrs_all.get(header::SET_COOKIE).is_some());
    assert!(
        db::sessions::get_active_session(&pool, caller_sid)
            .await
            .unwrap()
            .is_none()
    );
}

// =============================================================================
// CHAOS-01 & CHAOS-09: Erased Pending Appeals COI/UI Loop + Temp-Ban NUL Safety
// =============================================================================

#[tokio::test]
async fn chaos01_and_chaos09_erased_appeals_coi_ui_loop_and_tempban_nul() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone(), true);

    // 1. CHAOS-09: create_temp_ban strips embedded NUL bytes instead of throwing Postgres 0x00 error
    let tb = db::moderation_cases::create_temp_ban(
        &pool,
        GUILD_A,
        TARGET_UID,
        None,
        MOD_ISSUER_UID,
        "Reason\0with\0NULs",
        60,
    )
    .await
    .unwrap();
    assert_eq!(tb.reason, "ReasonwithNULs");

    // 2. CHAOS-01: Pending appeal is auto-withdrawn on GDPR erasure & member UI sees already_appealed
    let case_id = db::moderation::record_action(
        &pool,
        GUILD_A,
        "timeout",
        Some(TARGET_UID),
        None,
        MOD_ISSUER_UID,
        "Timeout reason",
    )
    .await
    .unwrap();
    let appeal = db::moderation_cases::submit_appeal(
        &pool,
        GUILD_A,
        case_id,
        TARGET_UID,
        "Please reconsider my timeout.",
    )
    .await
    .unwrap();
    assert_eq!(appeal.status, "pending");

    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    db::privacy::execute_member_erasure_scoped(&pool, TARGET_UID, &scope_a)
        .await
        .unwrap();

    let after = db::moderation_cases::get_appeal(&pool, GUILD_A, appeal.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.status, "withdrawn");
    assert_eq!(after.appellant_id, 0);
    assert_eq!(after.reason, "[redacted]");
    assert!(after.resolved_at.is_some());

    // Member appeals overview joins by case_id so erased member sees already_appealed = true (no 409 UI loop!)
    let member_cookie = grant_guild_session(
        &state,
        "sess-chaos01-member",
        TARGET_UID,
        GUILD_A,
        false,
        false,
    )
    .await;
    let router = api::build_router(state.clone());
    let (st_my, _, my_json) = send_json(
        &router,
        Method::GET,
        &format!("/api/member/appeals?guild_id={GUILD_A}"),
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(st_my, StatusCode::OK, "body={my_json}");
    assert_eq!(my_json["guild_id"], GUILD_A.to_string());
    let case_entry = my_json["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_i64() == Some(case_id))
        .expect("case must remain listed");
    assert_eq!(case_entry["already_appealed"], true);
    assert_eq!(case_entry["appeal_status"], "withdrawn");

    // 3. CHAOS-01 defense-in-depth: even if a legacy pending appeal exists with `appellant_id = 0`
    //    (and/or `original_moderator_id = 0`), COI checks join `moderation_logs.target_user_id`
    //    & `moderation_logs.moderator_id`, and resolution writes the real target UID (never 0!).
    let mod_self_uid = MOD_REVIEWER_UID + 10;
    let case2 = db::moderation::record_action(
        &pool,
        GUILD_A,
        "warn_red",
        Some(mod_self_uid),
        None,
        MOD_ISSUER_UID,
        "Legacy erased appeal case",
    )
    .await
    .unwrap();
    let app2 = db::moderation_cases::submit_appeal(
        &pool,
        GUILD_A,
        case2,
        mod_self_uid,
        "Appealing this warning.",
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE moderation_appeals SET appellant_id = 0, original_moderator_id = 0 WHERE id = $1",
    )
    .bind(app2.id)
    .execute(&pool)
    .await
    .unwrap();

    // Target moderator trying to resolve their own anonymized appeal -> Forbidden!
    let self_err = db::moderation_cases::resolve_appeal(
        &pool,
        GUILD_A,
        app2.id,
        mod_self_uid,
        "overturned",
        "Self overturn attempt",
    )
    .await
    .unwrap_err();
    assert!(matches!(self_err, ModCaseError::Forbidden(_)));

    // Issuing moderator trying to resolve appeal after original_moderator_id was zeroed -> Forbidden!
    let issuer_err = db::moderation_cases::resolve_appeal(
        &pool,
        GUILD_A,
        app2.id,
        MOD_ISSUER_UID,
        "upheld",
        "Issuer self-review attempt",
    )
    .await
    .unwrap_err();
    assert!(matches!(issuer_err, ModCaseError::Forbidden(_)));

    // Independent moderator resolves it cleanly, and moderation_logs records real target UID (never 0)!
    let resolved2 = db::moderation_cases::resolve_appeal(
        &pool,
        GUILD_A,
        app2.id,
        MOD_REVIEWER_UID,
        "overturned",
        "Independent reviewer overturned",
    )
    .await
    .unwrap();
    assert_eq!(resolved2.status, "overturned");

    let (logged_target,): (Option<i64>,) = sqlx::query_as(
        "SELECT target_user_id FROM moderation_logs WHERE guild_id = $1 AND action = 'appeal_resolved' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(logged_target, Some(mod_self_uid as i64));
}

// =============================================================================
// CHAOS-06: Ask-a-Mod Closed on Erasure & Post-Erasure PII Re-Ingestion Blocked
// =============================================================================

#[tokio::test]
async fn chaos06_ask_mod_closed_on_erasure_and_blocks_post_erasure_ingestion() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    const THREAD_ID: u64 = 777_000_000_000_000_123;
    let inq = db::ask_mod::create_inquiry(
        &pool,
        &NewAskModInquiry {
            guild_id: GUILD_A,
            author_id: TARGET_UID,
            author_name: "MemberOne",
            topic: "question",
            subject: "Open thread before erasure",
            initial_message: "Initial private details",
            parent_channel_id: 555_111,
            thread_id: THREAD_ID,
            starter_message_id: None,
        },
    )
    .await
    .unwrap();

    db::ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_A,
            discord_message_id: Some(888_001),
            author_id: TARGET_UID,
            author_name: "MemberOne",
            is_staff: false,
            via_dashboard: false,
            content: "Follow-up message",
            attachments: vec![],
        },
    )
    .await
    .unwrap();

    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let outcome = db::privacy::execute_member_erasure_scoped_with_options(
        &pool,
        TARGET_UID,
        &scope_a,
        ErasureExecutionOptions::default(),
    )
    .await
    .unwrap();
    assert!(outcome.discord_cleanup_pending);
    let jobs: Vec<(String, i64)> =
        sqlx::query_as("SELECT kind, target_id FROM privacy_discord_cleanup WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        jobs,
        vec![("ask_thread".to_owned(), THREAD_ID as i64)],
        "A missing bot must leave a durable thread job and skip native member messages"
    );
    assert_eq!(outcome.closed_ask_mod_threads, vec![(GUILD_A, THREAD_ID)]);

    // A Discord send that started earlier can finish after the deletion. Its
    // receipt must create a durable, deduplicated card job without copying text.
    for _ in 0..2 {
        db::ask_mod::set_starter_message(&pool, GUILD_A, inq.id, 888_002)
            .await
            .unwrap();
    }
    let delayed: Vec<(String, i64, i64)> = sqlx::query_as(
        "SELECT kind, target_id, source_id FROM privacy_discord_cleanup
         WHERE guild_id = $1 AND kind = 'moderator_message'",
    )
    .bind(GUILD_A as i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        delayed,
        vec![("moderator_message".to_owned(), 888_002, inq.id)]
    );

    let closed_inq = db::ask_mod::get_inquiry(&pool, GUILD_A, inq.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closed_inq.status, "closed");
    assert_eq!(closed_inq.author_id, 0);
    assert_eq!(
        closed_inq.close_summary.as_deref(),
        Some("Closed due to GDPR erasure")
    );

    // Post-erasure message ingestion MUST be refused (returns Ok(None))!
    let reingested = db::ask_mod::record_message(
        &pool,
        &NewAskModMessage {
            inquiry_id: inq.id,
            guild_id: GUILD_A,
            discord_message_id: Some(888_002),
            author_id: TARGET_UID,
            author_name: "MemberOne",
            is_staff: false,
            via_dashboard: false,
            content: "Post-erasure PII leak attempt",
            attachments: vec![],
        },
    )
    .await
    .unwrap();
    assert!(reingested.is_none());

    // Post-erasure message edit MUST NOT overwrite `[redacted]`!
    let edited = db::ask_mod::update_recorded_message(&pool, GUILD_A, 888_001, "Restored PII")
        .await
        .unwrap();
    assert!(!edited);

    // Reopening a GDPR-erased inquiry MUST be rejected!
    let reopen_err = db::ask_mod::reopen_inquiry(&pool, GUILD_A, inq.id)
        .await
        .unwrap_err();
    assert!(matches!(reopen_err, AskModError::Conflict(_)));
}

// =============================================================================
// PERF-07: Birthday UNNEST Batching Preserves Order & Idempotency
// =============================================================================

#[tokio::test]
async fn perf07_birthday_unnest_batch_preserves_order_and_idempotency() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    let bday_date = NaiveDate::from_ymd_opt(2026, 6, 15).unwrap();
    let first = db::profiles::claim_birthdays_for_announcement(
        &pool,
        GUILD_A,
        &[303, 101, 202, 101],
        bday_date,
    )
    .await
    .unwrap();
    assert_eq!(first, vec![303, 101, 202]);

    let second = db::profiles::claim_birthdays_for_announcement(
        &pool,
        GUILD_A,
        &[101, 404, 202, 505],
        bday_date,
    )
    .await
    .unwrap();
    assert_eq!(second, vec![404, 505]);

    // Empty input short-circuits cleanly
    let empty = db::profiles::claim_birthdays_for_announcement(&pool, GUILD_A, &[], bday_date)
        .await
        .unwrap();
    assert!(empty.is_empty());
}
