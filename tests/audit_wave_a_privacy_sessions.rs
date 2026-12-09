mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{AuditCategory, AuditEntry, AuditTargetType};
use wlm_discord_bot::db::donations::{UpsertDonationRecordInput, hash_donor_email};
use wlm_discord_bot::db::networks::CreateNetworkInput;
use wlm_discord_bot::db::privacy::PrivacyScope;
use wlm_discord_bot::db::tomato::TomatoStatField;
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 930_000_000_000_000_001;
const GUILD_B: u64 = 930_000_000_000_000_002;
const INVITABLE_GUILD: u64 = 930_000_000_000_000_099;

const OWNER_UID: u64 = 940_000_000_000_000_001;
const ADMIN_A_UID: u64 = 940_000_000_000_000_002;
const ADMIN_B_UID: u64 = 940_000_000_000_000_003;
const TARGET_UID: u64 = 940_000_000_000_000_010;
const DONOR_UID: u64 = 940_000_000_000_000_020;
const VICTIM_UID: u64 = 940_000_000_000_000_030;

const HASH_SECRET: &str = "wave-a-test-hmac-secret-at-least-32-bytes-long!!";

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".to_string(),
        format!("{GUILD_A},{GUILD_B},{INVITABLE_GUILD}"),
    );
    env.insert("BOT_OWNER_IDS".to_string(), OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".to_string(),
        "wave-a-session-secret-0123456789abcdef0123456789abcdef".to_string(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    env.insert(
        "DONATION_CLAIM_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn seed_primary_and_secondary_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary WLM Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Secondary Partner Guild", None, true)
        .await
        .unwrap();
}

async fn grant_guild_admin(state: &AppState, sid: &str, uid: u64, guild_id: u64) -> String {
    let cookie = common::create_signed_session_cookie(state, sid, uid, false, false, false).await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let raw = body_text(resp).await;
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

// =============================================================================
// PRIV-01: GDPR Redaction of `admin_audit_logs.summary` + Trigger + Hygiene
// =============================================================================

#[tokio::test]
async fn priv_01_audit_log_gdpr_summary_redaction_trigger_and_caller_hygiene() {
    let pool = common::test_pool().await;
    seed_primary_and_secondary_guilds(&pool).await;
    let state = test_state(pool.clone());

    let admin_a_cookie =
        grant_guild_admin(&state, "sess-priv01-admin-a", ADMIN_A_UID, GUILD_A).await;
    let owner_cookie = grant_guild_admin(&state, "sess-priv01-owner", OWNER_UID, GUILD_A).await;

    let alias = "UniqueErasedAlias99";
    let uid_str = TARGET_UID.to_string();

    // Seed non-exempt rows containing legacy interpolated display names / UIDs in `summary`.
    let approval_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Onboarding,
            "onboarding.member_approved",
            format!("Approved member {alias}"),
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, alias),
    )
    .await
    .unwrap();

    let session_audit_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Security,
            "security.sessions_revoked",
            format!("Revoked 2 dashboard session(s) for user {uid_str}"),
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target(
            AuditTargetType::Session,
            TARGET_UID,
            format!("User {uid_str}"),
        )
        .target_user_ref(TARGET_UID),
    )
    .await
    .unwrap();

    // Seed actor-only row where TARGET_UID was the staff actor (not target).
    let actor_only_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.settings_updated",
            "Updated guild thresholds",
        )
        .actor(Some(TARGET_UID), alias),
    )
    .await
    .unwrap();

    // Seed automod_rule_proposals (migration 0025) staff PII in Guild A (proposer & reviewer)
    // and Guild B (both proposer & reviewer) to verify guild-scoped AND network-wide scrubbing.
    let prop_a_proposed_id: i64 = sqlx::query_scalar(
        "INSERT INTO automod_rule_proposals
            (guild_id, proposal_kind, proposed_tier, rationale, status,
             proposed_by, proposed_by_name, proposed_by_role)
         VALUES ($1, 'create_rule', 'soft', 'Propose scam filter', 'pending',
                 $2, $3, 'moderator')
         RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(TARGET_UID as i64)
    .bind(alias)
    .fetch_one(&pool)
    .await
    .unwrap();

    let prop_a_reviewed_id: i64 = sqlx::query_scalar(
        "INSERT INTO automod_rule_proposals
            (guild_id, proposal_kind, proposed_tier, rationale, status,
             proposed_by, proposed_by_name, proposed_by_role,
             reviewed_by, reviewed_by_name, review_note, reviewed_at)
         VALUES ($1, 'create_rule', 'enforce', 'Review another staff proposal', 'rejected',
                 $2, 'AdminAlice', 'admin',
                 $3, $4, 'Too broad', NOW())
         RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(ADMIN_A_UID as i64)
    .bind(TARGET_UID as i64)
    .bind(alias)
    .fetch_one(&pool)
    .await
    .unwrap();

    let prop_b_both_id: i64 = sqlx::query_scalar(
        "INSERT INTO automod_rule_proposals
            (guild_id, proposal_kind, proposed_tier, rationale, status,
             proposed_by, proposed_by_name, proposed_by_role,
             reviewed_by, reviewed_by_name, review_note, reviewed_at)
         VALUES ($1, 'create_rule', 'soft', 'Guild B proposal', 'approved',
                 $2, $3, 'admin',
                 $2, $3, 'Self approved in Guild B', NOW())
         RETURNING id",
    )
    .bind(GUILD_B as i64)
    .bind(TARGET_UID as i64)
    .bind(alias)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Seed exempt rows (`moderation`, `automod`, `privacy`) that MUST remain immutable.
    let mod_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Moderation,
            "moderation.warning_created",
            format!("Warned {alias} ({uid_str})"),
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, alias),
    )
    .await
    .unwrap();

    let automod_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Automod,
            "automod.rule_triggered",
            format!("Automod flagged {alias}"),
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, alias),
    )
    .await
    .unwrap();

    let privacy_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Privacy,
            "privacy.dsr_data_exported",
            format!("Exported DSR for {alias}"),
        )
        .actor(Some(ADMIN_A_UID), "AdminAlice")
        .target_member(TARGET_UID, alias),
    )
    .await
    .unwrap();

    // 1. Trigger immutability checks under migration 0024:
    // (a) Direct summary rewrite without purge GUC must fail.
    let no_guc = sqlx::query(
        "UPDATE admin_audit_logs
         SET target_user_id = NULL, target_label = '[erased]',
             summary = CONCAT('[erased member] ', action)
         WHERE id = $1",
    )
    .bind(approval_id)
    .execute(&pool)
    .await;
    assert!(no_guc.is_err(), "Scrub without purge GUC must fail");

    // (b) Forged arbitrary summary even during a valid target scrub under purge GUC must fail.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let forged = sqlx::query(
            "UPDATE admin_audit_logs
             SET target_user_id = NULL, target_label = '[erased]',
                 summary = 'completely forged text'
             WHERE id = $1",
        )
        .bind(approval_id)
        .execute(&mut *tx)
        .await;
        assert!(
            forged.is_err(),
            "Arbitrary summary rewrite during target scrub must be blocked by 0024 trigger"
        );
        tx.rollback().await.unwrap();
    }

    // (c) Actor-only scrub must NOT be allowed to rewrite `summary`.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let actor_rewrite = sqlx::query(
            "UPDATE admin_audit_logs
             SET actor_id = NULL, actor_name = '[erased]',
                 summary = CONCAT('[erased member] ', action)
             WHERE id = $1",
        )
        .bind(actor_only_id)
        .execute(&mut *tx)
        .await;
        assert!(
            actor_rewrite.is_err(),
            "Actor-only scrub must not rewrite summary when target_user_id is NULL"
        );
        tx.rollback().await.unwrap();
    }

    // (d) Exempt categories (`moderation`, `automod`, `privacy`) must reject target + summary scrub.
    for exempt_id in [mod_id, automod_id, privacy_id] {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_admin_audit_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let res = sqlx::query(
            "UPDATE admin_audit_logs
             SET target_user_id = NULL, target_label = '[erased]',
                 summary = CONCAT('[erased member] ', action)
             WHERE id = $1",
        )
        .bind(exempt_id)
        .execute(&mut *tx)
        .await;
        assert!(
            res.is_err(),
            "Exempt audit row {exempt_id} must reject GDPR target/summary scrub"
        );
        tx.rollback().await.unwrap();
    }

    // 2. Execute GDPR erasure for TARGET_UID in GUILD_A.
    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let preview_a = db::privacy::preview_member_erasure_scoped(&pool, TARGET_UID, &scope_a)
        .await
        .unwrap();
    assert!(
        preview_a
            .steps
            .iter()
            .any(|s| s.category == "staff_actor_refs" && s.row_count == 2),
        "Guild A erasure preview must count the 2 Guild A automod_rule_proposals rows (excluding Guild B)"
    );
    let (erasure_summary, _) =
        db::privacy::execute_member_erasure_scoped(&pool, TARGET_UID, &scope_a)
            .await
            .unwrap();
    assert!(
        erasure_summary
            .steps
            .iter()
            .any(|s| s.category == "admin_audit_target_non_exempt" && s.row_count == 2)
    );
    assert!(
        erasure_summary
            .steps
            .iter()
            .any(|s| s.category == "staff_actor_refs" && s.row_count == 2)
    );

    // Guild A automod_rule_proposals staff PII is scrubbed while Guild B remains untouched.
    let prop_a_proposed: (i64, String, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT proposed_by, proposed_by_name, reviewed_by, reviewed_by_name
         FROM automod_rule_proposals WHERE id = $1",
    )
    .bind(prop_a_proposed_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(prop_a_proposed, (0, "[erased]".to_string(), None, None));

    let prop_a_reviewed: (i64, String, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT proposed_by, proposed_by_name, reviewed_by, reviewed_by_name
         FROM automod_rule_proposals WHERE id = $1",
    )
    .bind(prop_a_reviewed_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        prop_a_reviewed,
        (
            ADMIN_A_UID as i64,
            "AdminAlice".to_string(),
            None,
            Some("[erased]".to_string())
        )
    );

    let prop_b_before_net: (i64, String, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT proposed_by, proposed_by_name, reviewed_by, reviewed_by_name
         FROM automod_rule_proposals WHERE id = $1",
    )
    .bind(prop_b_both_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        prop_b_before_net,
        (
            TARGET_UID as i64,
            alias.to_string(),
            Some(TARGET_UID as i64),
            Some(alias.to_string())
        )
    );

    // Non-exempt rows now have redacted summary, NULL target_user_id, '[erased]' label, and NULL target_id.
    let approval_row = db::admin_audit::get_by_id(&pool, GUILD_A, approval_id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(approval_row.target_user_id, None);
    assert_eq!(approval_row.target_id, None);
    assert_eq!(approval_row.target_label, "[erased]");
    assert_eq!(
        approval_row.summary,
        "[erased member] onboarding.member_approved"
    );
    assert!(!approval_row.summary.contains(alias));

    let session_row = db::admin_audit::get_by_id(&pool, GUILD_A, session_audit_id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session_row.target_user_id, None);
    assert_eq!(
        session_row.target_id, None,
        "target_id matching erased user snowflake must also be nulled"
    );
    assert_eq!(session_row.target_label, "[erased]");
    assert_eq!(
        session_row.summary,
        "[erased member] security.sessions_revoked"
    );
    assert!(!session_row.summary.contains(&uid_str));

    // Actor-only row keeps its non-PII summary intact while scrubbing actor_id/actor_name.
    let actor_row = db::admin_audit::get_by_id(&pool, GUILD_A, actor_only_id, false)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actor_row.actor_id, None);
    assert_eq!(actor_row.actor_name, "[erased]");
    assert_eq!(actor_row.summary, "Updated guild thresholds");

    // Exempt rows remain completely untouched.
    for exempt_id in [mod_id, automod_id, privacy_id] {
        let row = db::admin_audit::get_by_id(&pool, GUILD_A, exempt_id, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.target_user_id, Some(TARGET_UID as i64));
        assert_eq!(row.target_label, alias);
        assert!(row.summary.contains(alias));
    }

    // 3. Full-text search & CSV export for the erased alias/UID must NOT return any non-exempt row.
    let router = api::build_router(state.clone());
    for q in [alias, uid_str.as_str()] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/audit-log?q={q}"))
                    .header(header::COOKIE, &admin_a_cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let json = body_json(resp).await;
        for entry in json["entries"].as_array().unwrap() {
            let cat = entry["category"].as_str().unwrap();
            assert!(
                matches!(cat, "moderation" | "automod" | "privacy"),
                "Non-exempt erased audit row leaked into search for {q}: {entry}"
            );
        }
    }

    let csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/audit-log/export.csv?category=onboarding&q={alias}"
                ))
                .header(header::COOKIE, &admin_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    let csv_text = body_text(csv_resp).await;
    assert!(
        !csv_text.contains(alias),
        "Erased onboarding alias must not appear in CSV export: {csv_text}"
    );

    // 4. Caller hygiene: live Tomato & session-revocation endpoints must not embed raw UID in `summary`.
    let tomato_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/guilds/{GUILD_A}/members/{TARGET_UID}/tomato"))
                .header(header::COOKIE, &admin_a_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "action": {
                            "type": "adjust_coins",
                            "mode": "add",
                            "amount": 50
                        },
                        "reason": "Contest reward",
                        "dm_user": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tomato_resp.status(), StatusCode::OK);

    let (tomato_summary, tomato_target_uid, tomato_target_label): (String, Option<i64>, String) =
        sqlx::query_as(
            "SELECT summary, target_user_id, target_label
             FROM admin_audit_logs
             WHERE guild_id = $1 AND action = 'community.tomato_adjusted'
             ORDER BY id DESC LIMIT 1",
        )
        .bind(GUILD_A as i64)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!tomato_summary.contains(&uid_str));
    assert_eq!(tomato_target_uid, Some(TARGET_UID as i64));
    assert_eq!(tomato_target_label, format!("User {uid_str}"));

    let revoke_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_A),
        &admin_a_cookie,
        "session_revoke",
        &TARGET_UID.to_string(),
    )
    .await;
    let revoke_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/guilds/{GUILD_A}/admin/sessions/user/{TARGET_UID}"
                ))
                .header(header::COOKIE, &admin_a_cookie)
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
    assert_eq!(revoke_resp.status(), StatusCode::OK);

    let (rev_summary, rev_target_uid): (String, Option<i64>) = sqlx::query_as(
        "SELECT summary, target_user_id
         FROM admin_audit_logs
         WHERE guild_id = $1 AND action = 'security.sessions_revoked'
         ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!rev_summary.contains(&uid_str));
    assert_eq!(rev_target_uid, Some(TARGET_UID as i64));

    // 5. Network erasure writes ONLY `privacy.network_erasure_executed` (no duplicate `owner.network_erasure_executed`).
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Dedup Audit Net".to_string(),
            slug: Some("dedup-audit-net".to_string()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: true,
            share_givebutter_supporters: true,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_A, Some(net.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_B, Some(net.id), false)
        .await
        .unwrap();

    let net_erase = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/owner/networks/{}/privacy/erase/{TARGET_UID}?confirm=true",
                    net.id
                ))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(net_erase.status(), StatusCode::OK);

    // Network-wide erasure must also scrub Guild B's automod_rule_proposals proposer & reviewer PII.
    let prop_b_after_net: (i64, String, Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT proposed_by, proposed_by_name, reviewed_by, reviewed_by_name
         FROM automod_rule_proposals WHERE id = $1",
    )
    .bind(prop_b_both_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        prop_b_after_net,
        (
            0,
            "[erased]".to_string(),
            None,
            Some("[erased]".to_string())
        )
    );

    let duplicate_owner_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE action = 'owner.network_erasure_executed'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        duplicate_owner_cnt, 0,
        "owner.rs must not emit duplicate owner.network_erasure_executed row"
    );

    let canonical_privacy_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs
         WHERE action = 'privacy.network_erasure_executed' AND category = 'privacy'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(canonical_privacy_cnt, 1);
}

// =============================================================================
// SEC-03: Block Cross-Guild Givebutter Ledger & Non-Member Network DSR Exports
// =============================================================================

#[tokio::test]
async fn sec_03_secondary_guild_admin_dsr_export_blocks_givebutter_and_non_member_network_data() {
    let pool = common::test_pool().await;
    seed_primary_and_secondary_guilds(&pool).await;

    // Attach Primary GUILD_A and Secondary GUILD_B to a shared Community Network.
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Shared WLM Network".to_string(),
            slug: Some("shared-wlm-network".to_string()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: true,
            share_givebutter_supporters: true,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_A, Some(net.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_B, Some(net.id), false)
        .await
        .unwrap();

    let state = test_state(pool.clone());
    let admin_a_cookie =
        grant_guild_admin(&state, "sess-sec03-admin-a", ADMIN_A_UID, GUILD_A).await;
    let admin_b_cookie =
        grant_guild_admin(&state, "sess-sec03-admin-b", ADMIN_B_UID, GUILD_B).await;
    let owner_cookie = grant_guild_admin(&state, "sess-sec03-owner", OWNER_UID, GUILD_A).await;
    let donor_member_cookie =
        common::create_signed_member_session_cookie(&state, "sess-sec03-donor", DONOR_UID, true)
            .await;

    // Seed Primary Server financial donation records + claim challenge + audit event for DONOR_UID.
    let donor_email = "major.donor@example.com";
    let email_hash = hash_donor_email(donor_email, HASH_SECRET).unwrap();
    db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_A,
        DONOR_UID,
        donor_email,
        OWNER_UID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();
    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_A,
            provider: "givebutter".to_string(),
            external_transaction_id: "tx-sec03-financial-secret".to_string(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some("m***r@e***.com".to_string()),
            amount_cents: 25000,
            refunded_cents: 0,
            currency: "USD".to_string(),
            status: "succeeded".to_string(),
            is_recurring: true,
            campaign_code: Some("annual-drive".to_string()),
            donated_at: "2026-12-01T12:00:00Z".to_string(),
            refunded_at: None,
            source: "webhook".to_string(),
        },
    )
    .await
    .unwrap();
    let source_hash = "b".repeat(64);
    let code_hash = "c".repeat(64);
    sqlx::query(
        "INSERT INTO donation_claim_challenges
            (guild_id, member_id, email_hash, masked_email, source_hash, code_hash, max_attempts, expires_at)
         VALUES ($1, $2, $3, 'm***r@e***.com', $4, $5, 5, '2027-01-01T00:00:00Z')",
    )
    .bind(GUILD_A as i64)
    .bind(DONOR_UID as i64)
    .bind(&email_hash)
    .bind(&source_hash)
    .bind(&code_hash)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO donation_claim_audit_events (guild_id, member_id, event_type, email_hash, detail_json)
         VALUES ($1, $2, 'claim.verified', $3, '{}')",
    )
    .bind(GUILD_A as i64)
    .bind(DONOR_UID as i64)
    .bind(&email_hash)
    .execute(&pool)
    .await
    .unwrap();

    // Seed shared network Tomato stats & privacy preferences + Guild A XP (ZERO local Guild B data!).
    let net_scope = db::networks::network_scope_key(net.id);
    db::tomato::increment_stat(&pool, &net_scope, DONOR_UID, TomatoStatField::Coins, 4200)
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        &net_scope,
        DONOR_UID,
        "xp_tracking",
        Some("prefer quiet"),
    )
    .await
    .unwrap();
    db::privacy::grant_consent(&pool, &net_scope, DONOR_UID, "data_processing", "web")
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, DONOR_UID, GUILD_A, 900)
        .await
        .unwrap();

    // Create & self-verify an access DSR on Secondary Guild B for DONOR_UID (who has ZERO Guild B records).
    let (dsr_b, _) = db::privacy::submit_dsr(
        &pool,
        GUILD_B,
        DONOR_UID,
        Some("major_donor"),
        "access",
        Some("Secondary guild probe"),
    )
    .await
    .unwrap();
    db::privacy::verify_dsr_identity_with_audit(&pool, GUILD_B, dsr_b.id, ADMIN_B_UID)
        .await
        .unwrap();

    let router = api::build_router(state.clone());

    // 1. Secondary Guild B admin exports DSR for non-member DONOR_UID ->
    //    MUST omit all 4 Givebutter sections AND omit shared network Tomato/privacy data AND unrelated sessions!
    let sec_export_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{}/export?format=json",
                    dsr_b.id
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sec_export_resp.status(), StatusCode::OK);
    let sec_raw = body_text(sec_export_resp).await;
    let sec_json: Value = serde_json::from_str(&sec_raw).unwrap();

    for forbidden_section in [
        "donor_links",
        "donation_records",
        "donation_claim_challenges",
        "donation_claim_audit_events",
    ] {
        assert!(
            sec_json["sections"].get(forbidden_section).is_none(),
            "Secondary guild admin DSR export must omit `{forbidden_section}`"
        );
    }
    assert!(
        !sec_raw.contains("tx-sec03-financial-secret") && !sec_raw.contains("25000"),
        "Primary Givebutter financial data must never leak to Secondary Guild B admin"
    );
    assert!(
        sec_json["sections"]["tomato_game_stats"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Secondary admin must not harvest shared network Tomato stats for a user with zero Guild B presence"
    );
    assert!(
        sec_json["sections"]["processing_restrictions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Secondary admin must not harvest shared network restrictions for a user with zero Guild B presence"
    );
    assert!(
        sec_json["sections"]["privacy_consents"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Secondary admin must not harvest shared network consents for a user with zero Guild B presence"
    );
    assert!(
        sec_json["sections"]["sessions"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Secondary admin must not see unrelated zero-grant member portal sessions"
    );
    let warnings = sec_json["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("Givebutter")),
        "Secondary export must include an explicit Givebutter omission disclosure in warnings: {warnings:?}"
    );
    assert!(
        warnings.iter().any(|w| w
            .as_str()
            .unwrap_or("")
            .contains("Shared Community Network")),
        "Secondary export must include an explicit shared-network omission disclosure in warnings: {warnings:?}"
    );

    // 2. Once DONOR_UID has genuine local presence in Guild B (e.g. Guild B XP row),
    //    shared network Tomato/privacy ARE included, while Givebutter donation ledger REMAINS omitted!
    db::levels::set_user_xp(&pool, DONOR_UID, GUILD_B, 125)
        .await
        .unwrap();

    let sec_member_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{}/export?format=json",
                    dsr_b.id
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sec_member_resp.status(), StatusCode::OK);
    let sec_member_json = body_json(sec_member_resp).await;
    assert!(
        sec_member_json["sections"]
            .get("donation_records")
            .is_none()
            && sec_member_json["sections"].get("donor_links").is_none(),
        "Givebutter ledger must STILL be omitted for Secondary Guild B admin even when user is in Guild B"
    );
    assert_eq!(
        sec_member_json["sections"]["tomato_game_stats"][0]["coins"],
        4200
    );
    assert_eq!(
        sec_member_json["sections"]["processing_restrictions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 3. Bot Owner exporting the SAME Guild B DSR STILL gets full Givebutter ledger access.
    let owner_b_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{}/export?format=json",
                    dsr_b.id
                ))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_b_resp.status(), StatusCode::OK);
    let owner_b_json = body_json(owner_b_resp).await;
    assert_eq!(
        owner_b_json["sections"]["donation_records"][0]["external_transaction_id"],
        "tx-sec03-financial-secret"
    );
    assert!(owner_b_json["warnings"].as_array().unwrap().is_empty());

    // 4. Primary Guild A admin DSR export STILL includes all Givebutter donation records.
    let (dsr_a, _) = db::privacy::submit_dsr(&pool, GUILD_A, DONOR_UID, None, "access", None)
        .await
        .unwrap();
    db::privacy::verify_dsr_identity_with_audit(&pool, GUILD_A, dsr_a.id, ADMIN_A_UID)
        .await
        .unwrap();
    let primary_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/guilds/{GUILD_A}/admin/privacy/dsrs/{}/export?format=json",
                    dsr_a.id
                ))
                .header(header::COOKIE, &admin_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(primary_resp.status(), StatusCode::OK);
    let primary_json = body_json(primary_resp).await;
    assert_eq!(
        primary_json["sections"]["donation_records"][0]["external_transaction_id"],
        "tx-sec03-financial-secret"
    );
    assert_eq!(
        primary_json["sections"]["donor_links"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(primary_json["warnings"].as_array().unwrap().is_empty());

    // 5. Member self-service export (even with `scope=guild` on Secondary Guild B) STILL includes their own donations!
    let self_resp = router
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/member/privacy/export?format=json&scope=guild&guild_id={GUILD_B}"
                ))
                .header(header::COOKIE, &donor_member_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(self_resp.status(), StatusCode::OK);
    let self_json = body_json(self_resp).await;
    assert_eq!(
        self_json["sections"]["donation_records"][0]["external_transaction_id"],
        "tx-sec03-financial-secret"
    );
    assert!(self_json["warnings"].as_array().unwrap().is_empty());
}

// =============================================================================
// SEC-04: Cross-Guild Session Security, Uncorrelated `$3 > 0`, Bot Owner Immunity & DSR Safety
// =============================================================================

#[tokio::test]
async fn sec_04_session_oracle_uncorrelated_revoke_bot_owner_immunity_and_dsr_isolation() {
    let pool = common::test_pool().await;
    seed_primary_and_secondary_guilds(&pool).await;
    let state = test_state(pool.clone());

    let admin_b_cookie =
        grant_guild_admin(&state, "sess-sec04-admin-b", ADMIN_B_UID, GUILD_B).await;
    let owner_sid = "sess-sec04-owner";
    let owner_hashed = db::sessions::hash_session_token(owner_sid);
    let owner_cookie = grant_guild_admin(&state, owner_sid, OWNER_UID, GUILD_A).await;

    let router = api::build_router(state.clone());

    // --- 1. Non-member active session presence oracle & cross-guild destruction blocked ---
    let victim_a_sid = "sess-sec04-victim-guild-a";
    let victim_a_hashed = db::sessions::hash_session_token(victim_a_sid);
    let victim_a_cookie = grant_guild_admin(&state, victim_a_sid, VICTIM_UID, GUILD_A).await;

    let victim_portal_sid = "sess-sec04-victim-portal";
    let victim_portal_hashed = db::sessions::hash_session_token(victim_portal_sid);
    let _victim_portal_cookie =
        common::create_signed_member_session_cookie(&state, victim_portal_sid, VICTIM_UID, true)
            .await;

    let probe_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_B),
        &admin_b_cookie,
        "session_revoke",
        &VICTIM_UID.to_string(),
    )
    .await;
    let probe_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/sessions/user/{VICTIM_UID}"
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &probe_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(probe_resp.status(), StatusCode::OK);
    assert_eq!(
        body_json(probe_resp).await["revoked_count"],
        0,
        "Revoking a user with zero access in Guild B must return 0 (no session presence oracle)"
    );
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &victim_a_hashed, GUILD_B)
            .await
            .unwrap(),
        "Unrelated Guild A session must not receive a Guild B revocation entry"
    );
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &victim_portal_hashed, GUILD_B)
            .await
            .unwrap(),
        "Unrelated member portal session must not receive a Guild B revocation entry"
    );
    assert!(
        db::sessions::get_active_session(&pool, victim_a_sid)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::sessions::get_active_session(&pool, victim_portal_sid)
            .await
            .unwrap()
            .is_some()
    );

    // Victim's Guild A staff session still accesses Guild A normally.
    let still_ok_a = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_A}/overview"))
                .header(header::COOKIE, &victim_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(still_ok_a.status(), StatusCode::OK);

    // --- 2. Uncorrelated `$3 > 0` staff revoke bug + `manageable_guilds_json` preservation ---
    let multi_uid = VICTIM_UID + 1;
    let invitable_json = serde_json::json!([
        { "id": INVITABLE_GUILD.to_string(), "name": "Invitable Server", "icon": null }
    ])
    .to_string();

    // Session A: member-only grant in Guild B (NOT staff!)
    let s_member_b = "sess-sec04-member-only-b";
    let s_member_b_hashed = db::sessions::hash_session_token(s_member_b);
    let _c1 =
        common::create_signed_member_session_cookie(&state, s_member_b, multi_uid, true).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &s_member_b_hashed,
        GUILD_B,
        false,
        false,
        false,
        true,
    )
    .await
    .unwrap();

    // Session B: staff session with ZERO Guild B grants and an invitable server in manageable_guilds_json.
    let s_staff_invitable = "sess-sec04-staff-invitable";
    let s_staff_invitable_hashed = db::sessions::hash_session_token(s_staff_invitable);
    let _c2 = common::create_signed_session_cookie(
        &state,
        s_staff_invitable,
        multi_uid,
        false,
        false,
        false,
    )
    .await;
    db::sessions::set_session_manageable_guilds_json(
        &pool,
        s_staff_invitable,
        Some(&invitable_json),
    )
    .await
    .unwrap();

    // Revoking multi_uid on Guild B deletes ONLY s_member_b's Guild B access (non-staff!).
    // Previously, `$3 > 0` globally killed `s_staff_invitable`!
    let count_1 = db::sessions::revoke_guild_user_sessions(&pool, GUILD_B, false, multi_uid)
        .await
        .unwrap();
    assert_eq!(count_1, 1);
    assert!(
        db::sessions::get_active_session(&pool, s_staff_invitable)
            .await
            .unwrap()
            .is_some(),
        "Uncorrelated staff session must NOT be revoked when another session lost a non-staff grant"
    );
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &s_staff_invitable_hashed, GUILD_B)
            .await
            .unwrap()
    );

    // Session C: staff session that loses its Guild B staff grant BUT still has an invitable guild.
    let s_staff_b_invitable = "sess-sec04-staff-b-invitable";
    let s_staff_b_invitable_hashed = db::sessions::hash_session_token(s_staff_b_invitable);
    let _c3 = common::create_signed_session_cookie(
        &state,
        s_staff_b_invitable,
        multi_uid,
        false,
        false,
        false,
    )
    .await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &s_staff_b_invitable_hashed,
        GUILD_B,
        true,
        true,
        false,
        true,
    )
    .await
    .unwrap();
    db::sessions::set_session_manageable_guilds_json(
        &pool,
        s_staff_b_invitable,
        Some(&invitable_json),
    )
    .await
    .unwrap();

    // Session D: staff session with ONLY a Guild B staff grant and NO remaining invitable guilds.
    let s_staff_b_only = "sess-sec04-staff-b-only";
    let s_staff_b_only_hashed = db::sessions::hash_session_token(s_staff_b_only);
    let _c4 = common::create_signed_session_cookie(
        &state,
        s_staff_b_only,
        multi_uid,
        false,
        false,
        false,
    )
    .await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &s_staff_b_only_hashed,
        GUILD_B,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();

    let count_2 = db::sessions::revoke_guild_user_sessions(&pool, GUILD_B, false, multi_uid)
        .await
        .unwrap();
    assert_eq!(count_2, 2);
    assert!(
        db::sessions::is_session_revoked_for_guild(&pool, &s_staff_b_invitable_hashed, GUILD_B)
            .await
            .unwrap()
    );
    assert!(
        db::sessions::get_active_session(&pool, s_staff_b_invitable)
            .await
            .unwrap()
            .is_some(),
        "Staff session with remaining invitable guilds in manageable_guilds_json must remain active"
    );
    assert!(
        db::sessions::get_active_session(&pool, s_staff_b_only)
            .await
            .unwrap()
            .is_none(),
        "Staff session that lost its sole Guild B staff grant with no remaining grants must be revoked"
    );

    // --- 3. Bot Owner immunity to Secondary Guild Admin revocation & lockout ---
    let revoke_owner_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/sessions/user/{OWNER_UID}"
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke_owner_resp.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(revoke_owner_resp).await["code"],
        "cannot_revoke_bot_owner"
    );

    // Even if a per-guild revocation row is injected for the Bot Owner on GUILD_B,
    // Bot Owner still accesses GUILD_B and still sees GUILD_B in /api/auth/guilds.
    db::sessions::record_session_guild_revocation(&pool, &owner_hashed, GUILD_B)
        .await
        .unwrap();

    let owner_guild_b_overview = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_B}/overview"))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        owner_guild_b_overview.status(),
        StatusCode::OK,
        "Per-guild revocation row must never lock a Bot Owner out of a guild"
    );

    let owner_guilds = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/auth/guilds")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_guilds.status(), StatusCode::OK);
    let owner_guilds_json = body_json(owner_guilds).await;
    let guild_b_str = GUILD_B.to_string();
    assert!(
        owner_guilds_json["connected_guilds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["guild_id"] == guild_b_str.as_str()),
        "Bot Owner /api/auth/guilds must still include Guild B despite per-guild revocation row"
    );

    // Global revocation by a Bot Owner STILL revokes the Bot Owner's session!
    let global_revoke = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/owner/sessions/user/{OWNER_UID}"))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(global_revoke.status(), StatusCode::OK);
    let after_global_revoke = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_B}/overview"))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_global_revoke.status(), StatusCode::UNAUTHORIZED);

    // --- 4. Guild-scoped DSR erasure must NEVER count or destroy unrelated active sessions ---
    let dsr_victim_uid = VICTIM_UID + 2;
    let s_portal = "sess-sec04-dsr-portal";
    let s_portal_hashed = db::sessions::hash_session_token(s_portal);
    let _cp =
        common::create_signed_member_session_cookie(&state, s_portal, dsr_victim_uid, true).await;

    let s_invitable = "sess-sec04-dsr-invitable";
    let s_invitable_hashed = db::sessions::hash_session_token(s_invitable);
    let _ci = common::create_signed_session_cookie(
        &state,
        s_invitable,
        dsr_victim_uid,
        false,
        false,
        false,
    )
    .await;
    db::sessions::set_session_manageable_guilds_json(&pool, s_invitable, Some(&invitable_json))
        .await
        .unwrap();

    let s_only_a = "sess-sec04-dsr-only-a";
    let s_only_a_hashed = db::sessions::hash_session_token(s_only_a);
    let _ca = grant_guild_admin(&state, s_only_a, dsr_victim_uid, GUILD_A).await;

    let (erase_dsr_b, _) =
        db::privacy::submit_dsr(&pool, GUILD_B, dsr_victim_uid, None, "erasure", None)
            .await
            .unwrap();
    db::privacy::verify_dsr_identity_with_audit(&pool, GUILD_B, erase_dsr_b.id, ADMIN_B_UID)
        .await
        .unwrap();

    // Preview under Guild B must report 0 sessions (no presence oracle).
    let preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{}/execute?confirm=false",
                    erase_dsr_b.id
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_resp.status(), StatusCode::OK);
    let preview_json = body_json(preview_resp).await;
    let preview_sessions_cnt = preview_json["summary"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["category"] == "sessions")
        .unwrap()["row_count"]
        .as_i64()
        .unwrap();
    assert_eq!(
        preview_sessions_cnt, 0,
        "Guild B DSR preview must not count unrelated member/invitable/Guild-A sessions"
    );

    // Execute under Guild B must delete 0 sessions and leave all 3 unrelated sessions intact.
    let exec_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_B),
        &admin_b_cookie,
        "privacy_erasure",
        &erase_dsr_b.id.to_string(),
    )
    .await;
    let exec_resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{}/execute?confirm=true",
                    erase_dsr_b.id
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &exec_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exec_resp.status(), StatusCode::OK);
    for (label, raw_sid, hashed_sid) in [
        ("portal", s_portal, &s_portal_hashed),
        ("invitable", s_invitable, &s_invitable_hashed),
        ("guild_a", s_only_a, &s_only_a_hashed),
    ] {
        assert!(
            db::sessions::get_active_session(&pool, raw_sid)
                .await
                .unwrap()
                .is_some(),
            "Guild B DSR erasure must NOT destroy unrelated {label} session"
        );
        assert!(
            !db::sessions::is_session_revoked_for_guild(&pool, hashed_sid, GUILD_B)
                .await
                .unwrap(),
            "Guild B DSR erasure must NOT write revocations for untouched {label} session"
        );
    }

    // Now verify a touched single-guild Guild B session IS deleted cleanly while untouched sessions survive.
    let s_only_b = "sess-sec04-dsr-only-b";
    let _cb = grant_guild_admin(&state, s_only_b, dsr_victim_uid, GUILD_B).await;
    let s_both = "sess-sec04-dsr-both-ab";
    let s_both_hashed = db::sessions::hash_session_token(s_both);
    let _cab = grant_guild_admin(&state, s_both, dsr_victim_uid, GUILD_A).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &s_both_hashed,
        GUILD_B,
        true,
        true,
        false,
        true,
    )
    .await
    .unwrap();

    let scope_b = PrivacyScope::for_guild(&pool, GUILD_B).await.unwrap();
    db::privacy::execute_member_erasure_scoped(&pool, dsr_victim_uid, &scope_b)
        .await
        .unwrap();

    assert!(
        db::sessions::get_active_session(&pool, s_only_b)
            .await
            .unwrap()
            .is_none(),
        "Touched single-guild Guild B session must be deleted on Guild B erasure"
    );
    assert!(
        db::sessions::get_active_session(&pool, s_both)
            .await
            .unwrap()
            .is_some(),
        "Multi-guild session with remaining Guild A access must survive Guild B erasure"
    );
    assert!(
        db::sessions::is_session_revoked_for_guild(&pool, &s_both_hashed, GUILD_B)
            .await
            .unwrap(),
        "Surviving touched multi-guild session must record Guild B revocation"
    );
    assert!(
        db::sessions::get_active_session(&pool, s_portal)
            .await
            .unwrap()
            .is_some(),
        "Untouched member portal session must still survive even when another session was touched"
    );
    assert!(
        db::sessions::get_active_session(&pool, s_invitable)
            .await
            .unwrap()
            .is_some(),
        "Untouched invitable-guild session must still survive even when another session was touched"
    );
}
