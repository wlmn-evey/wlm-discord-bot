mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::donations::UpsertDonationRecordInput;
use wlm_discord_bot::db::donations::crypto::hash_donor_email;
use wlm_discord_bot::db::networks::{
    CreateNetworkInput, NetworkError, guild_scope_key, network_scope_key,
};
use wlm_discord_bot::db::privacy::PrivacyScope;
use wlm_discord_bot::db::profiles::UpsertMemberProfileInput;
use wlm_discord_bot::db::tomato::{
    CoinTransferResult, MAX_TOMATO_COINS, TomatoPlayMode, TomatoStatField,
};
use wlm_discord_bot::db::xp_ledger::XpSource;
use wlm_discord_bot::state::{AppState, VoiceXpSession};

const GUILD_A: u64 = 810_000_000_000_000_001;
const GUILD_B: u64 = 810_000_000_000_000_002;
const GUILD_C: u64 = 810_000_000_000_000_003;

const OWNER_UID: u64 = 820_000_000_000_000_001;
const ADMIN_UID: u64 = 820_000_000_000_000_002;
const ALICE_UID: u64 = 820_000_000_000_000_010;
const BOB_UID: u64 = 820_000_000_000_000_011;
const STAFF_UID: u64 = 820_000_000_000_000_012;
const TARGET_UID: u64 = 820_000_000_000_000_013;

const HASH_SECRET: &str = "wave2-test-hmac-secret-at-least-32-bytes-long!!";

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert("BOT_OWNER_IDS".to_string(), OWNER_UID.to_string());
    env.insert(
        "DASHBOARD_SESSION_SECRET".to_string(),
        "wave2-session-secret-0123456789abcdef0123456789abcdef".to_string(),
    );
    env.insert(
        "DONATION_EMAIL_HASH_SECRET".to_string(),
        HASH_SECRET.to_string(),
    );
    env.insert(
        "PUBLIC_QA_API_KEY".to_string(),
        "wave2-public-qa-key-at-least-32-chars!!".to_string(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn seed_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary Secret Guild", Some("icon_a"), true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Standalone Guild B", Some("icon_b"), true)
        .await
        .unwrap();
    db::guilds::upsert_guild(pool, GUILD_C, "Network Peer Guild C", Some("icon_c"), true)
        .await
        .unwrap();
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    serde_json::from_str(&body_text(resp).await).unwrap()
}

async fn grant_guild_admin(state: &AppState, sid: &str, uid: u64, guild_id: u64) -> String {
    let cookie = common::create_signed_session_cookie(state, sid, uid, true, true, false).await;
    let hashed = db::sessions::hash_session_token(sid);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        true,
        true,
        false,
        true,
    )
    .await
    .unwrap();
    cookie
}

#[tokio::test]
async fn public_leaderboard_strips_snowflake_avatars_hides_disabled_meta_and_qa_vary_includes_user_id()
 {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());

    // Attach GUILD_A to a named network so we can verify disabled /meta hides network_name & tomato_scope_shared.
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Private Internal Network".to_string(),
            slug: Some("private-internal-net".to_string()),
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
    state.invalidate_all_guild_configs();

    let app = api::build_router(state.clone());

    // 1. Disabled public leaderboard meta must NOT disclose server name, icon, network_name, or tomato_scope_shared.
    let meta_off = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/leaderboard/meta?guild_id={GUILD_A}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_off.status(), StatusCode::OK);
    let meta_off_json = body_json(meta_off).await;
    assert_eq!(meta_off_json["enabled"], false);
    assert_eq!(meta_off_json["guild_name"], "Community Server");
    assert!(meta_off_json["icon_url"].is_null());
    assert!(meta_off_json["network_name"].is_null());
    assert_eq!(meta_off_json["tomato_scope_shared"], false);
    assert_eq!(meta_off_json["show_xp"], false);
    assert_eq!(meta_off_json["show_tomato"], false);

    // 2. Disabled Public Q&A meta must omit guild_name and include X-WLM-User-Id in Vary.
    db::qa::upsert_settings(
        &pool,
        GUILD_A,
        &db::qa::QaSettingsUpdate {
            enabled: true,
            public_web_enabled: false,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: false,
            forum_auto_archive_on_close: false,
            escalation_enabled: false,
            xp_awards_enabled: false,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();
    let qa_meta_off = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/qa/meta?guild_id={GUILD_A}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qa_meta_off.status(), StatusCode::OK);
    let vary = qa_meta_off
        .headers()
        .get(header::VARY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(vary, "Cookie, Authorization, X-WLM-Guild-Id, X-WLM-User-Id");
    let qa_meta_json = body_json(qa_meta_off).await;
    assert_eq!(qa_meta_json["enabled"], false);
    assert_eq!(qa_meta_json["public_web_enabled"], false);
    assert!(qa_meta_json["guild_name"].is_null());

    // 3. Enable public leaderboards and seed profiles with snowflake-bearing vs snowflake-free avatar URLs.
    db::xp_ledger::upsert_public_leaderboard_settings(&pool, GUILD_A, true, true, true)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, ALICE_UID, GUILD_A, 1_500)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, BOB_UID, GUILD_A, 900)
        .await
        .unwrap();

    let net_scope = network_scope_key(net.id);
    db::tomato::increment_stat(
        &pool,
        &net_scope,
        ALICE_UID,
        TomatoStatField::TomatoesThrown,
        30,
    )
    .await
    .unwrap();
    db::tomato::increment_stat(
        &pool,
        &net_scope,
        BOB_UID,
        TomatoStatField::TomatoesThrown,
        12,
    )
    .await
    .unwrap();

    db::profiles::upsert_profile(
        &pool,
        GUILD_A,
        ALICE_UID,
        &UpsertMemberProfileInput {
            display_name: "Alice Star".to_string(),
            avatar_url: Some(format!(
                "https://cdn.discordapp.com/avatars/{ALICE_UID}/abcdef123456.png"
            )),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::profiles::upsert_profile(
        &pool,
        GUILD_A,
        BOB_UID,
        &UpsertMemberProfileInput {
            display_name: "Bob Safe".to_string(),
            avatar_url: Some("https://cdn.discordapp.com/embed/avatars/2.png".to_string()),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    db::guilds::set_guild_network(&pool, GUILD_C, Some(net.id), false)
        .await
        .unwrap();
    let urls = [
        format!("/api/public/leaderboard/xp?guild_id={GUILD_A}"),
        format!("/api/public/leaderboard/tomato?guild_id={GUILD_A}&category=thrown"),
    ];
    // Profile data is never a source of public names or avatars, even before
    // a pause. Check both warmed pages and new pages after a peer opts out.
    for pass in 0..3 {
        if pass == 1 {
            db::privacy::add_restriction_for_guild(&pool, GUILD_C, ALICE_UID, "profile_data", None)
                .await
                .unwrap();
        }
        for url in &urls {
            let uri = if pass == 2 {
                format!("{url}&limit=26")
            } else {
                url.clone()
            };
            let resp = app
                .clone()
                .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = body_text(resp).await;
            for id in [ALICE_UID, BOB_UID] {
                assert!(
                    !raw.contains(&id.to_string()),
                    "raw snowflake leaked in {uri}"
                );
            }
            assert!(!raw.contains("Alice Star") && !raw.contains("Bob Safe"));
            let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let entries = json["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 2);
            for entry in entries {
                assert_eq!(entry["display_name"], "Community Member");
                assert!(entry["avatar_url"].is_null());
            }
        }
    }

    // A shared tracking restriction must immediately suppress the ranked row.
    for (uri, feature) in urls.iter().zip(["xp_tracking", "game_participation"]) {
        db::privacy::add_restriction_for_guild(&pool, GUILD_C, ALICE_UID, feature, None)
            .await
            .unwrap();
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let page = body_json(resp).await;
        assert_eq!(page["total_ranked"], 1);
        assert_eq!(page["entries"].as_array().unwrap().len(), 1);
        assert_eq!(page["entries"][0]["rank"], 1);
    }
}

#[tokio::test]
async fn xp_ledger_no_admin_prefix_legacy_redaction_trigger_indexes_and_reset_safety() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let now = Utc::now();

    // 1. Verify migration 0021 indexes exist and obsolete idx_tomato_stats_splatted_until is gone.
    let expected_indexes = [
        "idx_suggestion_votes_voter",
        "idx_moderation_logs_guild_target",
        "idx_moderation_logs_target_user",
        "idx_temp_bans_user",
        "idx_warnings_user",
        "idx_scheduled_messages_created_by",
        "idx_ask_mod_messages_author",
        "idx_data_subject_requests_user",
    ];
    for idx_name in expected_indexes {
        let (exists,): (bool,) = sqlx::query_as(
            "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1)",
        )
        .bind(idx_name)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(exists, "migration 0021 index `{idx_name}` must exist");
    }
    let (obsolete_exists,): (bool,) = sqlx::query_as(
        "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'idx_tomato_stats_splatted_until')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !obsolete_exists,
        "idx_tomato_stats_splatted_until must be dropped by migration 0021"
    );

    // 2. Admin XP awards must NOT embed `[admin:<actor_id>]` into `xp_ledger.reason`.
    db::xp_ledger::admin_adjust_xp_audited(
        &pool,
        GUILD_A,
        ALICE_UID,
        ADMIN_UID,
        250,
        "Helpful mentorship",
        now,
    )
    .await
    .unwrap();
    db::xp_ledger::admin_set_xp_audited(&pool, GUILD_A, ALICE_UID, ADMIN_UID, 400, "", now)
        .await
        .unwrap();

    let (entries, _) = db::xp_ledger::list_xp_ledger(&pool, GUILD_A, Some(ALICE_UID), None, 10, 0)
        .await
        .unwrap();
    assert_eq!(entries.len(), 2);
    for entry in &entries {
        assert_eq!(entry.actor_id, Some(ADMIN_UID as i64));
        assert!(
            !entry.reason.contains("[admin:"),
            "new xp_ledger.reason must not embed [admin:<id>], got {:?}",
            entry.reason
        );
    }

    // 3. Legacy `[admin:<uid>]` reason row: trigger blocks forgery even under purge flag,
    //    while GDPR erasure cleanly scrubs BOTH actor_id AND `[admin:<uid>]` substring.
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, actor_id, created_at)
         VALUES ($1, $2, 75, 'admin_award', $3, $4, utc_now_iso())",
    )
    .bind(GUILD_A as i64)
    .bind(ALICE_UID as i64)
    .bind(format!("[admin:{ADMIN_UID}] Legacy manual bonus"))
    .bind(ADMIN_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    // Arbitrary reason mutation MUST remain blocked even when wlm.allow_xp_ledger_purge = 'on'.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let forged = sqlx::query(
            "UPDATE xp_ledger SET reason = 'Completely rewritten reason' WHERE user_id = $1",
        )
        .bind(ALICE_UID as i64)
        .execute(&mut *tx)
        .await;
        assert!(
            forged.is_err(),
            "arbitrary reason mutation must be blocked by prevent_xp_ledger_mutation"
        );
        tx.rollback().await.unwrap();
    }

    // Swapping `[admin:<uid>]` to another numeric ID MUST also be blocked.
    {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL wlm.allow_xp_ledger_purge = 'on'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let swapped = sqlx::query(
            "UPDATE xp_ledger SET reason = '[admin:999999] Legacy manual bonus' WHERE reason LIKE '[admin:%'",
        )
        .execute(&mut *tx)
        .await;
        assert!(
            swapped.is_err(),
            "replacing one admin ID with another must be blocked by prevent_xp_ledger_mutation"
        );
        tx.rollback().await.unwrap();
    }

    // GDPR erasure of ADMIN_UID scrubs actor_id -> NULL and redacts `[admin:<ADMIN_UID>]`.
    let preview = db::privacy::preview_member_erasure(&pool, ADMIN_UID)
        .await
        .unwrap();
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "xp_ledger_actor_refs" && s.row_count == 3)
    );
    let summary = db::privacy::execute_member_erasure(&pool, ADMIN_UID)
        .await
        .unwrap();
    assert!(
        summary
            .steps
            .iter()
            .any(|s| s.category == "xp_ledger_actor_refs" && s.row_count == 3)
    );

    let rows: Vec<(Option<i64>, String)> =
        sqlx::query_as("SELECT actor_id, reason FROM xp_ledger WHERE user_id = $1 ORDER BY id ASC")
            .bind(ALICE_UID as i64)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), 3);
    for (actor_id, reason) in &rows {
        assert_eq!(*actor_id, None, "actor_id must be scrubbed to NULL");
        assert!(
            !reason.contains(&ADMIN_UID.to_string()),
            "erased admin snowflake must be redacted from legacy reason, got {reason:?}"
        );
    }
    assert_eq!(rows[2].1, "[admin:redacted] Legacy manual bonus");

    // 4. execute_guild_reset resets locked users cleanly and writes clean non-prefixed reason.
    db::levels::set_user_xp(&pool, BOB_UID, GUILD_A, 300)
        .await
        .unwrap();
    let reset_preview = db::xp_ledger::create_guild_reset_preview(&pool, GUILD_A, OWNER_UID, now)
        .await
        .unwrap();
    assert_eq!(reset_preview.affected_users, 2);
    let exec = db::xp_ledger::execute_guild_reset(
        &pool,
        GUILD_A,
        OWNER_UID,
        &reset_preview.confirmation_token,
        "Spring Season Reset",
        now,
    )
    .await
    .unwrap();
    assert_eq!(exec.users_reset, 2);
    assert_eq!(exec.total_xp_cleared, 700);

    let (alice_ledger, _) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_A, Some(ALICE_UID), Some(XpSource::Reset), 5, 0)
            .await
            .unwrap();
    assert_eq!(alice_ledger.len(), 1);
    assert_eq!(alice_ledger[0].amount, -400);
    assert_eq!(alice_ledger[0].actor_id, Some(OWNER_UID as i64));
    assert_eq!(alice_ledger[0].reason, "Spring Season Reset");
}

#[tokio::test]
async fn gdpr_erasure_supporter_expansion_staff_scrub_session_revocation_export_and_voice_eviction()
{
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());

    // 1. Create a shared Givebutter network containing Primary GUILD_A and Peer GUILD_C.
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Shared Supporters".to_string(),
            slug: Some("shared-supporters".to_string()),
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
    db::guilds::set_guild_network(&pool, GUILD_C, Some(net.id), false)
        .await
        .unwrap();

    // Seed verified donor link + donation_records for ALICE_UID under primary GUILD_A.
    let donor_email = "alice.supporter@example.com";
    let email_hash = hash_donor_email(donor_email, HASH_SECRET).unwrap();
    db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_A,
        ALICE_UID,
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
            external_transaction_id: "tx-wave2-001".to_string(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some("a***r@example.com".to_string()),
            amount_cents: 2500,
            refunded_cents: 0,
            currency: "USD".to_string(),
            status: "succeeded".to_string(),
            is_recurring: false,
            campaign_code: Some("spring".to_string()),
            donated_at: "2026-12-01T12:00:00Z".to_string(),
            refunded_at: None,
            source: "webhook".to_string(),
        },
    )
    .await
    .unwrap();

    // 2. GDPR Export must include linked `donation_records` (without exposing `donor_email_hash`).
    let export = db::privacy::export_member_data(&pool, ALICE_UID)
        .await
        .unwrap();
    let exported_donations = export.sections["donation_records"].as_array().unwrap();
    assert_eq!(exported_donations.len(), 1);
    assert_eq!(
        exported_donations[0]["external_transaction_id"],
        "tx-wave2-001"
    );
    assert_eq!(exported_donations[0]["amount_cents"], 2500);
    assert!(exported_donations[0].get("donor_email_hash").is_none());

    // 3. PlatformAll erasure of ALICE_UID must expand `verified_donor_guilds` to BOTH GUILD_A & GUILD_C.
    let (_summary, donor_guilds) =
        db::privacy::execute_member_erasure_returning_donor_guilds(&pool, ALICE_UID)
            .await
            .unwrap();
    assert!(
        donor_guilds.contains(&GUILD_A) && donor_guilds.contains(&GUILD_C),
        "PlatformAll erasure must return all Givebutter participating guilds, got {donor_guilds:?}"
    );

    // 4. Multi-guild session surviving guild-scoped erasure must upsert `session_guild_revocations`.
    let raw_sid = "multi-guild-session-bob";
    let hashed_sid = db::sessions::hash_session_token(raw_sid);
    let _cookie =
        common::create_signed_session_cookie(&state, raw_sid, BOB_UID, false, true, false).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &hashed_sid,
        GUILD_A,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();
    db::sessions::upsert_session_guild_access(
        &pool,
        &hashed_sid,
        GUILD_B,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();

    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    db::privacy::execute_member_erasure_scoped(&pool, BOB_UID, &scope_a)
        .await
        .unwrap();

    assert!(
        db::sessions::get_active_session(&pool, raw_sid)
            .await
            .unwrap()
            .is_some(),
        "multi-guild session must survive when GUILD_B access remains"
    );
    assert!(
        db::sessions::get_session_guild_access(&pool, &hashed_sid, GUILD_A)
            .await
            .unwrap()
            .is_none(),
        "GUILD_A access must be deleted"
    );
    assert!(
        db::sessions::is_session_revoked_for_guild(&pool, &hashed_sid, GUILD_A)
            .await
            .unwrap(),
        "surviving multi-guild session must have durable session_guild_revocations row for GUILD_A"
    );
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &hashed_sid, GUILD_B)
            .await
            .unwrap(),
        "unrelated GUILD_B must not be revoked"
    );

    // 5. Staff-actor scrubbing across member_notes, ask_mod_threads, moderation_case_comments,
    //    qa_questions, qa_answers, suggestions, and moderation_appeals.
    db::notes::add_note(
        &pool,
        GUILD_B,
        TARGET_UID,
        STAFF_UID,
        "StaffUser",
        "Internal staff note",
    )
    .await
    .unwrap();

    db::qa::upsert_settings(
        &pool,
        GUILD_B,
        &db::qa::settings::QaSettingsUpdate {
            enabled: true,
            public_web_enabled: false,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: None,
            forum_sync_enabled: false,
            forum_auto_archive_on_close: true,
            escalation_enabled: false,
            xp_awards_enabled: false,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();
    let cat = db::qa::create_category(&pool, GUILD_B, "General", None, 1, None, OWNER_UID)
        .await
        .unwrap();
    let q = db::qa::ask_question(
        &pool,
        GUILD_B,
        TARGET_UID,
        cat.id,
        "Question title?",
        "Detailed question body",
        &[],
        false,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE qa_questions SET moderated_by = $1, closed_by = $1 WHERE id = $2")
        .bind(STAFF_UID as i64)
        .bind(q.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO qa_answers (question_id, guild_id, author_id, body, status, moderated_by)
         VALUES ($1, $2, $3, 'An answer', 'approved', $4)",
    )
    .bind(q.id)
    .bind(GUILD_B as i64)
    .bind(TARGET_UID as i64)
    .bind(STAFF_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO suggestions (guild_id, author_id, title, body, moderated_by, status_updated_by)
         VALUES ($1, $2, 'Idea', 'Body', $3, $3)",
    )
    .bind(GUILD_B as i64)
    .bind(TARGET_UID as i64)
    .bind(STAFF_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO ask_mod_threads (guild_id, author_id, subject, initial_message, parent_channel_id, thread_id, claimed_by, closed_by)
         VALUES ($1, $2, 'Help', 'Message', 111, 222, $3, $3)",
    )
    .bind(GUILD_B as i64)
    .bind(TARGET_UID as i64)
    .bind(STAFF_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    let case_id = db::moderation::record_action(
        &pool,
        GUILD_B,
        "warn_yellow",
        Some(TARGET_UID),
        None,
        OWNER_UID,
        "Case reason",
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO moderation_case_comments (guild_id, case_id, author_id, content)
         VALUES ($1, $2, $3, 'Staff comment')",
    )
    .bind(GUILD_B as i64)
    .bind(case_id)
    .bind(STAFF_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO moderation_appeals (guild_id, case_id, appellant_id, original_moderator_id, action, reason, status, reviewer_id, timeout_at)
         VALUES ($1, $2, $3, $4, 'warn_yellow', 'Appeal text', 'upheld', $5, utc_now_iso())",
    )
    .bind(GUILD_B as i64)
    .bind(case_id)
    .bind(TARGET_UID as i64)
    .bind(OWNER_UID as i64)
    .bind(STAFF_UID as i64)
    .execute(&pool)
    .await
    .unwrap();

    let staff_preview = db::privacy::preview_member_erasure(&pool, STAFF_UID)
        .await
        .unwrap();
    let staff_exec = db::privacy::execute_member_erasure(&pool, STAFF_UID)
        .await
        .unwrap();
    let preview_cnt = staff_preview
        .steps
        .iter()
        .find(|s| s.category == "staff_actor_refs")
        .unwrap()
        .row_count;
    let exec_cnt = staff_exec
        .steps
        .iter()
        .find(|s| s.category == "staff_actor_refs")
        .unwrap()
        .row_count;
    assert_eq!(preview_cnt, 7);
    assert_eq!(exec_cnt, 7);

    let (note_author_id, note_author_name): (i64, String) = sqlx::query_as(
        "SELECT author_id, author_name FROM member_notes WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(GUILD_B as i64)
    .bind(TARGET_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(note_author_id, 0);
    assert_eq!(note_author_name, "[erased]");

    let (cc_author,): (i64,) =
        sqlx::query_as("SELECT author_id FROM moderation_case_comments WHERE case_id = $1")
            .bind(case_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cc_author, 0);

    let (t_claimed, t_closed): (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT claimed_by, closed_by FROM ask_mod_threads WHERE guild_id = $1")
            .bind(GUILD_B as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((t_claimed, t_closed), (None, None));

    let (q_mod, q_closed): (Option<i64>, Option<i64>) =
        sqlx::query_as("SELECT moderated_by, closed_by FROM qa_questions WHERE id = $1")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((q_mod, q_closed), (None, None));

    let (a_mod,): (Option<i64>,) =
        sqlx::query_as("SELECT moderated_by FROM qa_answers WHERE question_id = $1")
            .bind(q.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(a_mod, None);

    let (s_mod, s_upd): (Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT moderated_by, status_updated_by FROM suggestions WHERE guild_id = $1",
    )
    .bind(GUILD_B as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((s_mod, s_upd), (None, None));

    let (rev_id,): (Option<i64>,) =
        sqlx::query_as("SELECT reviewer_id FROM moderation_appeals WHERE case_id = $1")
            .bind(case_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rev_id, None);

    // 6. Voice XP session eviction on self-service erasure + format validation BEFORE DSR export audit write.
    state.voice_xp_sessions.insert(
        (GUILD_B, TARGET_UID),
        VoiceXpSession {
            channel_id: 999,
            started_at_utc: Utc::now(),
            last_settled_at_utc: Utc::now(),
            intervals_awarded: 0,
        },
    );
    let member_sid = "mem-voice-evict";
    let member_cookie =
        common::create_signed_member_session_cookie(&state, member_sid, TARGET_UID, true).await;
    let member_hashed = db::sessions::hash_session_token(member_sid);
    db::sessions::upsert_session_guild_access(
        &pool,
        &member_hashed,
        GUILD_B,
        false,
        false,
        false,
        true,
    )
    .await
    .unwrap();

    let app = api::build_router(state.clone());
    let preview_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/member/privacy/delete")
                .header(header::COOKIE, &member_cookie)
                .header("x-requested-with", "fetch")
                .header("X-WLM-Guild-Id", GUILD_B.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"confirm":false,"scope":"guild"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let preview: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(preview_resp.into_body(), 1_000_000)
            .await
            .unwrap(),
    )
    .unwrap();
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/member/privacy/delete")
                .header(header::COOKIE, &member_cookie)
                .header("x-requested-with", "fetch")
                .header("X-WLM-Guild-Id", GUILD_B.to_string())
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::json!({"confirm":true,"scope":"guild","preview_token":preview["preview_token"]}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    assert!(
        !state.voice_xp_sessions.contains_key(&(GUILD_B, TARGET_UID)),
        "voice_xp_sessions entry must be evicted on guild-scoped self-service erasure"
    );

    // Admin DSR export format validation BEFORE writing privacy_dsr_export audit log.
    let (dsr, _) =
        db::privacy::submit_dsr(&pool, GUILD_B, TARGET_UID, Some("target"), "access", None)
            .await
            .unwrap();
    db::privacy::verify_dsr_identity_with_audit(&pool, GUILD_B, dsr.id, ADMIN_UID)
        .await
        .unwrap();
    let admin_cookie = grant_guild_admin(&state, "admin-dsr-fmt-sess", ADMIN_UID, GUILD_B).await;

    let bad_fmt = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/admin/privacy/dsrs/{}/export?format=xml_bad",
                    dsr.id
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_B.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_fmt.status(), StatusCode::BAD_REQUEST);

    let (audit_cnt_after_bad,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM moderation_logs WHERE guild_id = $1 AND action = 'privacy_dsr_export'",
    )
    .bind(GUILD_B as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        audit_cnt_after_bad, 0,
        "invalid format must fail BEFORE writing privacy_dsr_export audit log"
    );

    let good_fmt = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/admin/privacy/dsrs/{}/export?format=%20CSV%20",
                    dsr.id
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_B.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(good_fmt.status(), StatusCode::OK);

    let (audit_reason,): (String,) = sqlx::query_as(
        "SELECT reason FROM moderation_logs WHERE guild_id = $1 AND action = 'privacy_dsr_export' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_B as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        audit_reason.contains("(format=csv)"),
        "audit log must record canonicalized format, got {audit_reason:?}"
    );
}

#[tokio::test]
async fn network_atomic_attach_merge_last_guild_detach_cleanup_false_to_true_merge_and_error_constraint()
 {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;
    let state = test_state(pool.clone());
    let owner_cookie =
        common::create_signed_session_cookie(&state, "owner-net-w2", OWNER_UID, true, true, true)
            .await;
    let app = api::build_router(state.clone());

    let scope_a = guild_scope_key(GUILD_A);
    let scope_c = guild_scope_key(GUILD_C);

    // Seed standalone Tomato coins & privacy opt-out on GUILD_A.
    db::tomato::increment_stat(&pool, &scope_a, ALICE_UID, TomatoStatField::Coins, 250)
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        &scope_a,
        ALICE_UID,
        "xp_tracking",
        Some("prefer quiet"),
    )
    .await
    .unwrap();

    // 1. Atomic attach to nonexistent network with merge_tomato_into_network=true must NOT touch GUILD_A's coins.
    let missing_attach = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/owner/guilds/{GUILD_A}/network"))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"network_id":999999,"merge_tomato_into_network":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_attach.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        db::tomato::get_stats(&pool, &scope_a, ALICE_UID)
            .await
            .unwrap()
            .unwrap()
            .coins,
        250
    );

    // 2. Create network with shared privacy + Tomato, attach GUILD_A atomically with merge.
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Atomic Net".to_string(),
            slug: Some("atomic-net".to_string()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: true,
            share_givebutter_supporters: false,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    let net_scope = network_scope_key(net.id);

    let attach_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/owner/guilds/{GUILD_A}/network"))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "network_id": net.id,
                        "merge_tomato_into_network": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(attach_resp.status(), StatusCode::OK);
    let attach_json = body_json(attach_resp).await;
    assert_eq!(attach_json["merged_tomato_profiles"], 1);
    assert_eq!(
        db::tomato::get_stats(&pool, &net_scope, ALICE_UID)
            .await
            .unwrap()
            .unwrap()
            .coins,
        250
    );
    assert!(
        db::tomato::get_stats(&pool, &scope_a, ALICE_UID)
            .await
            .unwrap()
            .is_none()
    );

    // 3. Detach the LAST guild from the network -> active privacy rows copied back to guild:<A>
    //    AND stale active `net:<id>` rows cleared so they cannot resurrect later.
    let detach_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/owner/guilds/{GUILD_A}/network"))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"network_id":null}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detach_resp.status(), StatusCode::OK);
    assert!(
        db::privacy::list_active_restrictions(&pool, &scope_a, ALICE_UID)
            .await
            .unwrap()
            .iter()
            .any(|r| r.restriction_type == "xp_tracking"),
        "active restriction must be preserved on detached guild scope"
    );
    assert!(
        db::privacy::list_active_restrictions(&pool, &net_scope, ALICE_UID)
            .await
            .unwrap()
            .is_empty(),
        "stale active net:<id> privacy rows must be cleared when last guild detaches"
    );

    // 4. Enabling `share_tomato_economy` (`false -> true`) in `update_network` merges attached guilds into `net:<id>`.
    let net2 = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Merge Toggle Net".to_string(),
            slug: Some("merge-toggle-net".to_string()),
            description: String::new(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    let net2_scope = network_scope_key(net2.id);

    db::tomato::increment_stat(&pool, &scope_a, BOB_UID, TomatoStatField::Coins, 120)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, &scope_c, BOB_UID, TomatoStatField::Coins, 80)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_A, Some(net2.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_C, Some(net2.id), false)
        .await
        .unwrap();

    let flip_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/owner/networks/{}", net2.id))
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "Merge Toggle Net",
                        "slug": "merge-toggle-net",
                        "description": "",
                        "share_tomato_economy": true,
                        "share_privacy_preferences": false,
                        "share_givebutter_supporters": false
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(flip_resp.status(), StatusCode::OK);
    assert_eq!(
        db::tomato::get_stats(&pool, &net2_scope, BOB_UID)
            .await
            .unwrap()
            .unwrap()
            .coins,
        200,
        "false -> true share_tomato_economy transition must merge all attached guilds into net:<id>"
    );
    assert!(
        db::tomato::get_stats(&pool, &scope_a, BOB_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::tomato::get_stats(&pool, &scope_c, BOB_UID)
            .await
            .unwrap()
            .is_none()
    );

    // 5. Duplicate slug returns Conflict, while non-slug 23505 is NOT misreported as duplicate slug.
    let dup_slug = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Duplicate".to_string(),
            slug: Some("merge-toggle-net".to_string()),
            description: String::new(),
            share_tomato_economy: false,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(dup_slug, NetworkError::Conflict(ref m) if m.contains("slug")),
        "duplicate slug must map to NetworkError::Conflict, got {dup_slug:?}"
    );

    let non_slug_23505 = sqlx::query("INSERT INTO guilds (guild_id, name) VALUES ($1, 'dup')")
        .bind(GUILD_A as i64)
        .execute(&pool)
        .await
        .unwrap_err();
    let mapped = NetworkError::from(non_slug_23505);
    assert!(
        matches!(mapped, NetworkError::Database(_)),
        "non-slug 23505 must NOT be misreported as duplicate slug, got {mapped:?}"
    );
}

#[tokio::test]
async fn donation_stale_processing_reclaim_tomato_cap_network_splat_and_iso_timestamps() {
    let pool = common::test_pool().await;
    seed_guilds(&pool).await;

    // 1. Stale `'processing'` webhook event reclaim (10-minute threshold).
    let claimed = db::donations::record_webhook_event_if_new(
        &pool,
        GUILD_A,
        "givebutter",
        "evt-crash-reclaim-001",
        "transaction.succeeded",
        Some("tx-crash-001"),
        "processing",
        "{}",
    )
    .await
    .unwrap();
    assert!(claimed.is_some());

    // Fresh `'processing'` row must NOT be reclaimed yet.
    let active_dup = db::donations::record_webhook_event_if_new(
        &pool,
        GUILD_A,
        "givebutter",
        "evt-crash-reclaim-001",
        "transaction.succeeded",
        Some("tx-crash-001"),
        "processing",
        "{}",
    )
    .await
    .unwrap();
    assert!(
        active_dup.is_none(),
        "fresh in-flight processing webhook must still deduplicate"
    );

    // Age `received_at` by 15 minutes (simulating crashed worker with processed_at IS NULL).
    let stale_ts = (Utc::now() - Duration::minutes(15))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE donation_webhook_events SET received_at = $1 WHERE idempotency_key = $2")
        .bind(&stale_ts)
        .bind("evt-crash-reclaim-001")
        .execute(&pool)
        .await
        .unwrap();

    let reclaimed = db::donations::record_webhook_event_if_new(
        &pool,
        GUILD_A,
        "givebutter",
        "evt-crash-reclaim-001",
        "transaction.succeeded",
        Some("tx-crash-001"),
        "processing",
        r#"{"retry":true}"#,
    )
    .await
    .unwrap();
    let reclaimed_row = reclaimed.expect("stale crashed processing row must be reclaimed");
    assert_eq!(reclaimed_row.status, "processing");
    assert!(reclaimed_row.processed_at.is_none());

    // Once marked `'processed'`, even an old `received_at` must NEVER be reclaimed.
    db::donations::update_webhook_event_status(&pool, reclaimed_row.id, "processed", "{}")
        .await
        .unwrap();
    sqlx::query("UPDATE donation_webhook_events SET received_at = $1 WHERE id = $2")
        .bind(&stale_ts)
        .bind(reclaimed_row.id)
        .execute(&pool)
        .await
        .unwrap();
    let replay_processed = db::donations::record_webhook_event_if_new(
        &pool,
        GUILD_A,
        "givebutter",
        "evt-crash-reclaim-001",
        "transaction.succeeded",
        Some("tx-crash-001"),
        "processing",
        "{}",
    )
    .await
    .unwrap();
    assert!(
        replay_processed.is_none(),
        "completed processed webhook must never be reclaimed"
    );

    // 2. Tomato `transfer_coins` must reject transfers that would overflow MAX_TOMATO_COINS
    //    BEFORE debiting sender (zero coins destroyed).
    let scope_a = guild_scope_key(GUILD_A);
    db::tomato::increment_stat(&pool, &scope_a, ALICE_UID, TomatoStatField::Coins, 500)
        .await
        .unwrap();
    db::tomato::increment_stat(
        &pool,
        &scope_a,
        BOB_UID,
        TomatoStatField::Coins,
        MAX_TOMATO_COINS - 10,
    )
    .await
    .unwrap();

    let cap_err = db::tomato::transfer_coins(&pool, &scope_a, ALICE_UID, BOB_UID, 100).await;
    assert!(
        cap_err.is_err(),
        "transfer exceeding recipient MAX_TOMATO_COINS must error without debiting sender"
    );
    assert_eq!(
        db::tomato::get_stats(&pool, &scope_a, ALICE_UID)
            .await
            .unwrap()
            .unwrap()
            .coins,
        500,
        "sender must retain all 500 coins when cap check fails"
    );
    assert_eq!(
        db::tomato::get_stats(&pool, &scope_a, BOB_UID)
            .await
            .unwrap()
            .unwrap()
            .coins,
        MAX_TOMATO_COINS - 10
    );

    // Exact remaining headroom (10 coins) succeeds cleanly and conserves supply.
    let exact = db::tomato::transfer_coins(&pool, &scope_a, ALICE_UID, BOB_UID, 10)
        .await
        .unwrap();
    assert_eq!(
        exact,
        CoinTransferResult::Transferred {
            sender_balance: 490,
            recipient_balance: MAX_TOMATO_COINS,
        }
    );

    // 3. Opt-out / Basil-Only on a shared `net:<id>` scope clears `tomato_splatted_states` across ALL peer guilds.
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Splat Scope Net".to_string(),
            slug: Some("splat-scope-net".to_string()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(OWNER_UID),
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_A, Some(net.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_C, Some(net.id), false)
        .await
        .unwrap();
    let net_scope = network_scope_key(net.id);
    let scope_b = guild_scope_key(GUILD_B);
    let future_iso = (Utc::now() + Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    db::tomato::mark_user_splatted(&pool, &net_scope, GUILD_A, ALICE_UID, &future_iso)
        .await
        .unwrap();
    db::tomato::mark_user_splatted(&pool, &net_scope, GUILD_C, ALICE_UID, &future_iso)
        .await
        .unwrap();
    db::tomato::mark_user_splatted(&pool, &scope_b, GUILD_B, ALICE_UID, &future_iso)
        .await
        .unwrap();

    db::tomato::set_play_mode(
        &pool,
        &net_scope,
        GUILD_A,
        ALICE_UID,
        TomatoPlayMode::BasilOnly,
    )
    .await
    .unwrap();

    assert!(
        db::tomato::get_user_splatted_until(&pool, GUILD_A, ALICE_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::tomato::get_user_splatted_until(&pool, GUILD_C, ALICE_UID)
            .await
            .unwrap()
            .is_none(),
        "peer guild GUILD_C sharing net:<id> must also clear splatted state"
    );
    assert!(
        db::tomato::get_user_splatted_until(&pool, GUILD_B, ALICE_UID)
            .await
            .unwrap()
            .is_some(),
        "unrelated standalone GUILD_B splatted state must remain untouched"
    );

    // 4. Normalized `%Y-%m-%dT%H:%M:%SZ` timestamps in `tomato/economy.rs` & `db/jobs.rs`.
    db::tomato::process_daily_claim(&pool, &scope_b, BOB_UID, 25, Utc::now())
        .await
        .unwrap();
    let bob_daily = db::tomato::get_stats(&pool, &scope_b, BOB_UID)
        .await
        .unwrap()
        .unwrap()
        .last_daily_claim
        .unwrap();
    assert_eq!(
        bob_daily.len(),
        20,
        "expected YYYY-MM-DDTHH:MM:SSZ, got {bob_daily}"
    );
    assert!(bob_daily.ends_with('Z'));

    db::tomato::admin_reset_daily(&pool, &scope_b, BOB_UID, Some(3))
        .await
        .unwrap();
    let bob_reset_daily = db::tomato::get_stats(&pool, &scope_b, BOB_UID)
        .await
        .unwrap()
        .unwrap()
        .last_daily_claim
        .unwrap();
    assert_eq!(
        bob_reset_daily.len(),
        20,
        "expected YYYY-MM-DDTHH:MM:SSZ, got {bob_reset_daily}"
    );
    assert!(bob_reset_daily.ends_with('Z'));

    db::jobs::record_run(&pool, GUILD_A, "wave2_test_job")
        .await
        .unwrap();
    let (job_ts,): (String,) = sqlx::query_as(
        "SELECT last_run_at FROM scheduled_job_runs WHERE guild_id = $1 AND job_name = $2",
    )
    .bind(GUILD_A as i64)
    .bind("wave2_test_job")
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        job_ts.len(),
        20,
        "expected YYYY-MM-DDTHH:MM:SSZ, got {job_ts}"
    );
    assert!(job_ts.ends_with('Z'));
}
