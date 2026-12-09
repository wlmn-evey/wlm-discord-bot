mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::donations::{
    DonationSettingsUpdate, UpsertDonationRecordInput, hash_claim_code, hash_donor_email,
    hash_source_id,
};
use wlm_discord_bot::db::levels::MAX_USER_XP;
use wlm_discord_bot::db::profiles::{UpsertMemberProfileInput, validate_https_avatar_url};
use wlm_discord_bot::db::qa;
use wlm_discord_bot::db::tomato::{TomatoPlayMode, TomatoStatField};
use wlm_discord_bot::db::xp_ledger::{PassiveXpAwardInput, XpLeaderboardWindow, XpSource};
use wlm_discord_bot::state::AppState;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};

const GUILD_A: u64 = 111_000_000_000_001;
const GUILD_B: u64 = 222_000_000_000_002;
const GUILD_C: u64 = 333_000_000_000_003;
const GUILD_D: u64 = 444_000_000_000_004;
const GHOST_GUILD: u64 = 999_888_777_666_555;

const OWNER_UID: u64 = 900_000_000_000_001;
const ADMIN_A_UID: u64 = 900_000_000_000_002;
const ADMIN_B_UID: u64 = 900_000_000_000_003;
const ADMIN_C_UID: u64 = 900_000_000_000_004;
const MEMBER_1_UID: u64 = 900_000_000_000_101;
const MEMBER_2_UID: u64 = 900_000_000_000_102;
const HASH_SECRET: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn build_config(extra: &[(&str, &str)]) -> AppConfig {
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), GUILD_A.to_string());
    env.insert("BOT_OWNER_IDS".into(), OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "audit-hardening-test-secret-with-more-than-32-characters-for-tests".into(),
    );
    env.insert("DONATION_CLAIM_HASH_SECRET".into(), HASH_SECRET.into());
    for (k, v) in extra {
        env.insert((*k).into(), (*v).into());
    }
    AppConfig::from_map(&env)
}

async fn seed_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary Server", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Standalone Partner", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(pool, GUILD_C, "Sister Network Server", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(pool, GUILD_D, "Other Network Server", None, true)
        .await
        .unwrap();
}

async fn grant_guild_admin(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    guild_id: u64,
) -> String {
    let cookie =
        create_signed_session_cookie(state, session_id, user_id, false, false, false).await;
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &db::sessions::hash_session_token(session_id),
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

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}): {}", String::from_utf8_lossy(&bytes)))
}

async fn send_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    cookie: &str,
    payload: Option<serde_json::Value>,
) -> axum::response::Response {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header("X-Requested-With", "fetch");
    let body = match payload {
        Some(val) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(val.to_string())
        }
        None => Body::empty(),
    };
    router
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap()
}

// ---------------------------------------------------------------------------
// 1. Privacy opt-outs & consents survive network link, unlink, flag toggle & delete
// ---------------------------------------------------------------------------

#[tokio::test]
async fn privacy_opt_outs_and_consents_survive_network_link_unlink_toggle_and_delete() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-priv-owner", OWNER_UID, true, true, true).await;
    let router = api::build_router(state.clone());

    let scope_a = db::networks::guild_scope_key(GUILD_A);
    let scope_b = db::networks::guild_scope_key(GUILD_B);
    let scope_c = db::networks::guild_scope_key(GUILD_C);

    // Seed pre-existing opt-outs & consents in GUILD_A and GUILD_C (including a shared duplicate).
    db::privacy::add_restriction(&pool, &scope_a, MEMBER_1_UID, "xp_tracking", Some("A"))
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        &scope_a,
        MEMBER_1_UID,
        "birthday_announcements",
        Some("A"),
    )
    .await
    .unwrap();
    db::privacy::grant_consent(&pool, &scope_a, MEMBER_1_UID, "profile_data", "member")
        .await
        .unwrap();

    db::privacy::add_restriction(&pool, &scope_c, MEMBER_1_UID, "xp_tracking", Some("C"))
        .await
        .unwrap();
    db::privacy::add_restriction(&pool, &scope_c, MEMBER_1_UID, "qa_participation", Some("C"))
        .await
        .unwrap();
    db::privacy::add_restriction(
        &pool,
        &scope_c,
        MEMBER_2_UID,
        "game_participation",
        Some("C"),
    )
    .await
    .unwrap();
    db::privacy::grant_consent(&pool, &scope_c, MEMBER_2_UID, "data_processing", "member")
        .await
        .unwrap();

    // Create a Community Network with shared privacy preferences.
    let create_net = send_json(
        &router,
        Method::POST,
        "/api/owner/networks",
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Privacy Preservation Network",
            "slug": "privacy-preserve",
            "share_tomato_economy": false,
            "share_privacy_preferences": true,
            "share_givebutter_supporters": false
        })),
    )
    .await;
    assert_eq!(create_net.status(), StatusCode::CREATED);
    let net_id = body_json(create_net).await["id"].as_i64().unwrap();
    let net_scope = db::networks::network_scope_key(net_id);

    // Link GUILD_A and GUILD_C into the network.
    for gid in [GUILD_A, GUILD_C] {
        let resp = send_json(
            &router,
            Method::PUT,
            &format!("/api/owner/guilds/{gid}/network"),
            &owner_cookie,
            Some(serde_json::json!({
                "network_id": net_id,
                "merge_tomato_into_network": false
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Strict union of opt-outs and consents must be active in net:<id> and enforced across both guilds.
    for (gid, uid, rtype) in [
        (GUILD_A, MEMBER_1_UID, "xp_tracking"),
        (GUILD_A, MEMBER_1_UID, "birthday_announcements"),
        (GUILD_A, MEMBER_1_UID, "qa_participation"),
        (GUILD_C, MEMBER_1_UID, "birthday_announcements"),
        (GUILD_C, MEMBER_1_UID, "qa_participation"),
        (GUILD_A, MEMBER_2_UID, "game_participation"),
        (GUILD_C, MEMBER_2_UID, "game_participation"),
    ] {
        assert!(
            state.is_privacy_restricted(gid, uid, rtype).await,
            "expected {rtype} active for user {uid} in guild {gid}"
        );
    }
    assert!(
        !state
            .is_privacy_restricted(GUILD_B, MEMBER_1_UID, "xp_tracking")
            .await
    );
    assert!(
        !db::privacy::list_active_consents(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !db::privacy::list_active_consents(&pool, &net_scope, MEMBER_2_UID)
            .await
            .unwrap()
            .is_empty()
    );

    // Lift `xp_tracking` in the shared network scope, then unlink GUILD_C.
    assert!(
        db::privacy::lift_restriction(&pool, &net_scope, MEMBER_1_UID, "xp_tracking", MEMBER_1_UID)
            .await
            .unwrap()
    );
    let unlink_c = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/guilds/{GUILD_C}/network"),
        &owner_cookie,
        Some(serde_json::json!({
            "network_id": null,
            "merge_tomato_into_network": false
        })),
    )
    .await;
    assert_eq!(unlink_c.status(), StatusCode::OK);

    // GUILD_C must retain active opt-outs/consents without resurrecting the lifted `xp_tracking` row!
    assert!(
        !state
            .is_privacy_restricted(GUILD_C, MEMBER_1_UID, "xp_tracking")
            .await,
        "lifted restriction must not resurrect on unlink"
    );
    assert!(
        state
            .is_privacy_restricted(GUILD_C, MEMBER_1_UID, "birthday_announcements")
            .await
    );
    assert!(
        state
            .is_privacy_restricted(GUILD_C, MEMBER_1_UID, "qa_participation")
            .await
    );
    assert!(
        state
            .is_privacy_restricted(GUILD_C, MEMBER_2_UID, "game_participation")
            .await
    );
    assert!(
        !db::privacy::list_active_consents(&pool, &scope_c, MEMBER_1_UID)
            .await
            .unwrap()
            .is_empty()
    );

    // Re-attach GUILD_C, then toggle `share_privacy_preferences` OFF -> both guilds retain opt-outs & consents.
    let relink_c = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/guilds/{GUILD_C}/network"),
        &owner_cookie,
        Some(serde_json::json!({
            "network_id": net_id,
            "merge_tomato_into_network": false
        })),
    )
    .await;
    assert_eq!(relink_c.status(), StatusCode::OK);

    let toggle_off = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Privacy Preservation Network",
            "slug": "privacy-preserve",
            "description": "",
            "share_tomato_economy": false,
            "share_privacy_preferences": false,
            "share_givebutter_supporters": false
        })),
    )
    .await;
    assert_eq!(toggle_off.status(), StatusCode::OK);

    for gid in [GUILD_A, GUILD_C] {
        assert!(
            state
                .is_privacy_restricted(gid, MEMBER_1_UID, "birthday_announcements")
                .await
        );
        assert!(
            state
                .is_privacy_restricted(gid, MEMBER_2_UID, "game_participation")
                .await
        );
        assert!(
            !db::privacy::list_active_consents(
                &pool,
                &db::networks::guild_scope_key(gid),
                MEMBER_1_UID
            )
            .await
            .unwrap()
            .is_empty()
        );
    }

    // Lift `qa_participation` in BOTH isolated guilds, then toggle `share_privacy_preferences` ON again ->
    // stale `net:<id>` rows were cleared on toggle-off so `qa_participation` stays lifted!
    db::privacy::lift_restriction(
        &pool,
        &scope_a,
        MEMBER_1_UID,
        "qa_participation",
        MEMBER_1_UID,
    )
    .await
    .unwrap();
    db::privacy::lift_restriction(
        &pool,
        &scope_c,
        MEMBER_1_UID,
        "qa_participation",
        MEMBER_1_UID,
    )
    .await
    .unwrap();

    let toggle_on = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Privacy Preservation Network",
            "slug": "privacy-preserve",
            "description": "",
            "share_tomato_economy": false,
            "share_privacy_preferences": true,
            "share_givebutter_supporters": false
        })),
    )
    .await;
    assert_eq!(toggle_on.status(), StatusCode::OK);
    assert!(
        !state
            .is_privacy_restricted(GUILD_A, MEMBER_1_UID, "qa_participation")
            .await,
        "lifted restriction must not resurrect when re-enabling shared privacy"
    );
    assert!(
        state
            .is_privacy_restricted(GUILD_A, MEMBER_1_UID, "birthday_announcements")
            .await
    );

    // Delete the network -> both formerly attached guilds keep their opt-outs & consents.
    let del_net = send_json(
        &router,
        Method::DELETE,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(del_net.status(), StatusCode::OK);

    for gid in [GUILD_A, GUILD_C] {
        assert!(
            state
                .is_privacy_restricted(gid, MEMBER_1_UID, "birthday_announcements")
                .await
        );
        assert!(
            state
                .is_privacy_restricted(gid, MEMBER_2_UID, "game_participation")
                .await
        );
        assert!(
            !db::privacy::list_active_consents(
                &pool,
                &db::networks::guild_scope_key(gid),
                MEMBER_2_UID
            )
            .await
            .unwrap()
            .is_empty()
        );
    }
    assert!(
        !db::privacy::is_restricted(&pool, &scope_b, MEMBER_1_UID, "birthday_announcements")
            .await
            .unwrap()
    );
}

// ---------------------------------------------------------------------------
// 2. set_primary_guild migrates Givebutter ledger & rejects unregistered ghost IDs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn set_primary_guild_migrates_givebutter_ledger_and_rejects_unregistered_guilds() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-prim-owner", OWNER_UID, true, true, true).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-prim-member", MEMBER_1_UID, true).await;
    let admin_c_cookie = grant_guild_admin(&state, "sess-prim-admin-c", ADMIN_C_UID, GUILD_C).await;
    let router = api::build_router(state.clone());

    // Ghost / unregistered guild IDs must return 404 guild_not_found and never create ghost rows.
    let ghost_primary = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/guilds/{GHOST_GUILD}/primary"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(ghost_primary.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(ghost_primary).await["code"], "guild_not_found");
    assert!(!db::guilds::guild_exists(&pool, GHOST_GUILD).await.unwrap());

    let ghost_network = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/guilds/{GHOST_GUILD}/network"),
        &owner_cookie,
        Some(serde_json::json!({ "network_id": null, "merge_tomato_into_network": false })),
    )
    .await;
    assert_eq!(ghost_network.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_json(ghost_network).await["code"], "guild_not_found");

    // Seed all 6 shared Givebutter ledger tables under GUILD_A (current Primary).
    let email = "supporter@example.com";
    let email_hash = hash_donor_email(email, HASH_SECRET).unwrap();
    db::donations::upsert_donation_record(
        &pool,
        &UpsertDonationRecordInput {
            guild_id: GUILD_A,
            provider: "givebutter".into(),
            external_transaction_id: "tx-migrate-001".into(),
            donor_email_hash: Some(email_hash.clone()),
            masked_email: Some("s***r@example.com".into()),
            amount_cents: 2500,
            refunded_cents: 0,
            currency: "USD".into(),
            status: "succeeded".into(),
            is_recurring: false,
            campaign_code: Some("spring".into()),
            donated_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            refunded_at: None,
            source: "webhook".into(),
        },
    )
    .await
    .unwrap();

    db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_A,
        MEMBER_1_UID,
        email,
        OWNER_UID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();

    let src_hash = hash_source_id("127.0.0.1", HASH_SECRET).unwrap();
    let code_hash = hash_claim_code(&email_hash, "123456", HASH_SECRET).unwrap();
    db::donations::create_claim_challenge(
        &pool,
        GUILD_A,
        MEMBER_2_UID,
        &email_hash,
        "s***r@example.com",
        &src_hash,
        &code_hash,
        15,
        5,
    )
    .await
    .unwrap();

    db::donations::record_webhook_event_if_new(
        &pool,
        GUILD_A,
        "givebutter",
        "evt-migrate-001",
        "transaction.succeeded",
        Some("tx-migrate-001"),
        "processed",
        "{}",
    )
    .await
    .unwrap();

    db::donations::create_reconciliation_run(&pool, GUILD_A, "manual", 1)
        .await
        .unwrap();

    db::donations::append_claim_audit_event(
        &pool,
        GUILD_A,
        None,
        Some(MEMBER_1_UID),
        "donor_link.admin_created_verified",
        Some(&email_hash),
        serde_json::json!({"ok": true}),
    )
    .await
    .unwrap();

    // Transfer primary guild to GUILD_C via Bot Owner API.
    let transfer = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/guilds/{GUILD_C}/primary"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(transfer.status(), StatusCode::OK);
    assert_eq!(
        body_json(transfer).await["primary_guild_id"],
        GUILD_C.to_string()
    );
    assert_eq!(
        db::guilds::get_primary_guild_id(&pool).await.unwrap(),
        Some(GUILD_C)
    );

    // All 6 shared Givebutter tables must have migrated seamlessly to GUILD_C (0 left on GUILD_A).
    for table in [
        "donation_records",
        "donor_member_links",
        "donation_claim_challenges",
        "donation_webhook_events",
        "donation_reconciliation_runs",
        "donation_claim_audit_events",
    ] {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE guild_id = $1");
        let (old_cnt,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql.clone()))
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
        let (new_cnt,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(GUILD_C as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            old_cnt, 0,
            "{table} should have 0 rows left under old primary"
        );
        assert_eq!(
            new_cnt, 1,
            "{table} should have migrated its row to new primary"
        );
    }

    // Verified donor link is immediately visible on GUILD_C for both member status & primary admin links!
    let status_resp = send_json(
        &router,
        Method::GET,
        &format!("/api/member/donations/status?guild_id={GUILD_C}"),
        &member_cookie,
        None,
    )
    .await;
    assert_eq!(status_resp.status(), StatusCode::OK);
    let status_json = body_json(status_resp).await;
    assert_eq!(status_json["has_supporter_link"], true);
    assert_eq!(status_json["links"].as_array().unwrap().len(), 1);

    let links_resp = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_C}/admin/donations/links"),
        &admin_c_cookie,
        None,
    )
    .await;
    assert_eq!(links_resp.status(), StatusCode::OK);
    let links_json = body_json(links_resp).await;
    assert_eq!(links_json["total"], 1);
}

// ---------------------------------------------------------------------------
// 3. Secondary Givebutter admin blocked on ledger, allowed local settings,
//    Primary policy enforced on claims, non-primary network excluded
// ---------------------------------------------------------------------------

#[tokio::test]
async fn secondary_givebutter_admin_blocked_on_ledger_allowed_local_settings_and_primary_policy_enforced()
 {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-gb-owner", OWNER_UID, true, true, true).await;
    let admin_c_cookie = grant_guild_admin(&state, "sess-gb-admin-c", ADMIN_C_UID, GUILD_C).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-gb-member", MEMBER_1_UID, true).await;
    let router = api::build_router(state.clone());

    // Network 1 (Primary network): GUILD_A + GUILD_C with share_givebutter_supporters = true.
    let net1_id = body_json(
        send_json(
            &router,
            Method::POST,
            "/api/owner/networks",
            &owner_cookie,
            Some(serde_json::json!({
                "name": "Primary Network",
                "slug": "primary-net",
                "share_tomato_economy": true,
                "share_privacy_preferences": true,
                "share_givebutter_supporters": true
            })),
        )
        .await,
    )
    .await["id"]
        .as_i64()
        .unwrap();

    // Network 2 (NON-primary network): GUILD_B + GUILD_D with share_givebutter_supporters = true.
    let net2_id = body_json(
        send_json(
            &router,
            Method::POST,
            "/api/owner/networks",
            &owner_cookie,
            Some(serde_json::json!({
                "name": "Partner Network",
                "slug": "partner-net",
                "share_tomato_economy": true,
                "share_privacy_preferences": true,
                "share_givebutter_supporters": true
            })),
        )
        .await,
    )
    .await["id"]
        .as_i64()
        .unwrap();

    for (gid, nid) in [
        (GUILD_A, net1_id),
        (GUILD_C, net1_id),
        (GUILD_B, net2_id),
        (GUILD_D, net2_id),
    ] {
        let resp = send_json(
            &router,
            Method::PUT,
            &format!("/api/owner/guilds/{gid}/network"),
            &owner_cookie,
            Some(serde_json::json!({
                "network_id": nid,
                "merge_tomato_into_network": false
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Non-primary network guilds (GUILD_B & GUILD_D) MUST be excluded from Givebutter participation!
    let participating = db::guilds::list_givebutter_participating_guild_ids(&pool, Some(GUILD_A))
        .await
        .unwrap();
    assert_eq!(participating, vec![GUILD_A, GUILD_C]);
    assert!(
        !state
            .guild_config(GUILD_B)
            .await
            .share_givebutter_supporters
    );
    assert!(
        !state
            .guild_config(GUILD_D)
            .await
            .share_givebutter_supporters
    );

    let owner_guilds = body_json(
        send_json(
            &router,
            Method::GET,
            "/api/owner/guilds",
            &owner_cookie,
            None,
        )
        .await,
    )
    .await;
    for g in owner_guilds["guilds"].as_array().unwrap() {
        let gid = g["guild_id"].as_str().unwrap();
        let expected = gid == GUILD_A.to_string() || gid == GUILD_C.to_string();
        assert_eq!(
            g["share_givebutter_supporters"].as_bool(),
            Some(expected),
            "guild {gid} share_givebutter_supporters mismatch"
        );
    }

    let partner_donate = send_json(
        &router,
        Method::GET,
        &format!("/api/member/donations/status?guild_id={GUILD_B}"),
        &member_cookie,
        None,
    )
    .await;
    assert_eq!(partner_donate.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(partner_donate).await["code"],
        "donations_not_enabled_for_guild"
    );

    // Configure authoritative Primary Guild (GUILD_A) donation policy.
    db::donations::upsert_settings(
        &pool,
        GUILD_A,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: "https://givebutter.com/primary-official".into(),
            supporter_role_id: None,
            alert_channel_id: None,
            self_service_claim_enabled: false,
            auto_revoke_on_refund: true,
            send_confirmation_dm: true,
            code_ttl_minutes: 25,
            max_verify_attempts: 4,
        },
    )
    .await
    .unwrap();

    // Even if GUILD_C has stale local policy values in DB, member portal enforces Primary Guild policy!
    db::donations::upsert_settings(
        &pool,
        GUILD_C,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: "https://givebutter.com/stale-secondary".into(),
            supporter_role_id: None,
            alert_channel_id: None,
            self_service_claim_enabled: true,
            auto_revoke_on_refund: false,
            send_confirmation_dm: true,
            code_ttl_minutes: 10,
            max_verify_attempts: 8,
        },
    )
    .await
    .unwrap();

    // Secondary Admin C is blocked (403 primary_guild_admin_required) on ALL 8 shared-ledger endpoints.
    for (method, path, payload) in [
        (
            Method::GET,
            format!("/api/guilds/{GUILD_C}/admin/donations/overview"),
            None,
        ),
        (
            Method::GET,
            format!("/api/guilds/{GUILD_C}/admin/donations/links"),
            None,
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_C}/admin/donations/links"),
            Some(serde_json::json!({
                "member_id": MEMBER_1_UID.to_string(),
                "donor_email": "donor@example.com",
                "auto_verify": true
            })),
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_C}/admin/donations/links/1/verify"),
            None,
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_C}/admin/donations/links/1/revoke"),
            Some(serde_json::json!({ "reason": "test" })),
        ),
        (
            Method::GET,
            format!("/api/guilds/{GUILD_C}/admin/donations/webhooks"),
            None,
        ),
        (
            Method::GET,
            format!("/api/guilds/{GUILD_C}/admin/donations/reconciliation"),
            None,
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_C}/admin/donations/reconciliation/run"),
            None,
        ),
    ] {
        let resp = send_json(&router, method.clone(), &path, &admin_c_cookie, payload).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "secondary admin must be blocked on {method} {path}"
        );
        assert_eq!(
            body_json(resp).await["code"],
            "primary_guild_admin_required",
            "expected primary_guild_admin_required on {method} {path}"
        );
    }

    // Secondary Admin C CAN read settings (seeing authoritative Primary policy overlaid)...
    let get_c_settings = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_C}/admin/donations/settings"),
        &admin_c_cookie,
        None,
    )
    .await;
    assert_eq!(get_c_settings.status(), StatusCode::OK);
    let c_settings_json = body_json(get_c_settings).await;
    assert_eq!(
        c_settings_json["donation_url"],
        "https://givebutter.com/primary-official"
    );
    assert_eq!(c_settings_json["self_service_claim_enabled"], false);
    assert_eq!(c_settings_json["code_ttl_minutes"], 25);
    assert_eq!(c_settings_json["max_verify_attempts"], 4);

    // ...is blocked (403 primary_guild_admin_required) when attempting to tamper with shared policy...
    let tamper_policy = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_C}/admin/donations/settings"),
        &admin_c_cookie,
        Some(serde_json::json!({
            "enabled": true,
            "donation_url": "https://givebutter.com/primary-official",
            "supporter_role_id": null,
            "alert_channel_id": "555000000000001",
            "self_service_claim_enabled": true,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": false,
            "code_ttl_minutes": 25,
            "max_verify_attempts": 4
        })),
    )
    .await;
    assert_eq!(tamper_policy.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(tamper_policy).await["code"],
        "primary_guild_admin_required"
    );

    // ...and IS allowed to update local donation settings (enabled, alert_channel_id, send_confirmation_dm)!
    let local_ok = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_C}/admin/donations/settings"),
        &admin_c_cookie,
        Some(serde_json::json!({
            "enabled": false,
            "donation_url": "https://givebutter.com/primary-official",
            "supporter_role_id": null,
            "alert_channel_id": "555000000000001",
            "self_service_claim_enabled": false,
            "auto_revoke_on_refund": true,
            "send_confirmation_dm": false,
            "code_ttl_minutes": 25,
            "max_verify_attempts": 4
        })),
    )
    .await;
    assert_eq!(local_ok.status(), StatusCode::OK);
    let local_json = body_json(local_ok).await;
    assert_eq!(local_json["enabled"], false);
    assert_eq!(local_json["alert_channel_id"], "555000000000001");
    assert_eq!(local_json["send_confirmation_dm"], false);

    // Member claims on secondary GUILD_C strictly enforce Primary Guild's policy (self_service_claim_enabled = false).
    let member_status = body_json(
        send_json(
            &router,
            Method::GET,
            &format!("/api/member/donations/status?guild_id={GUILD_C}"),
            &member_cookie,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(
        member_status["donation_url"],
        "https://givebutter.com/primary-official"
    );
    assert_eq!(member_status["self_service_claim_enabled"], false);
    assert_eq!(member_status["code_ttl_minutes"], 25);

    let claim_req = send_json(
        &router,
        Method::POST,
        &format!("/api/member/donations/claim/request?guild_id={GUILD_C}"),
        &member_cookie,
        Some(serde_json::json!({ "email": "donor@example.com" })),
    )
    .await;
    assert_eq!(claim_req.status(), StatusCode::FORBIDDEN);

    let claim_verify = send_json(
        &router,
        Method::POST,
        &format!("/api/member/donations/claim/verify?guild_id={GUILD_C}"),
        &member_cookie,
        Some(serde_json::json!({ "email": "donor@example.com", "code": "123456" })),
    )
    .await;
    assert_eq!(claim_verify.status(), StatusCode::FORBIDDEN);
}

// ---------------------------------------------------------------------------
// 4. Durable per-guild session force-revocation returns 401 without nuking other guilds
// ---------------------------------------------------------------------------

#[tokio::test]
async fn durable_per_guild_session_revocation_rejects_with_401_without_affecting_other_guilds() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );

    let dual_sess = "sess-dual-guild-staff";
    let dual_cookie =
        create_signed_session_cookie(&state, dual_sess, ADMIN_A_UID, false, false, false).await;
    let dual_hashed = db::sessions::hash_session_token(dual_sess);
    for gid in [GUILD_A, GUILD_B] {
        db::sessions::upsert_session_guild_access(&pool, &dual_hashed, gid, true, true, true, true)
            .await
            .unwrap();
    }

    let admin_b_cookie = grant_guild_admin(&state, "sess-revoker-b", ADMIN_B_UID, GUILD_B).await;
    let router = api::build_router(state.clone());

    // Sanity check: staff member accesses BOTH GUILD_A and GUILD_B before revocation.
    assert_eq!(
        send_json(
            &router,
            Method::GET,
            &format!("/api/guilds/{GUILD_A}/overview"),
            &dual_cookie,
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::GET,
            &format!("/api/guilds/{GUILD_B}/overview"),
            &dual_cookie,
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );

    // Admin B force-revokes ADMIN_A_UID on GUILD_B via API.
    let revoke_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_B),
        &admin_b_cookie,
        "session_revoke",
        &ADMIN_A_UID.to_string(),
    )
    .await;
    let revoke_resp = send_json(
        &router,
        Method::DELETE,
        &format!("/api/guilds/{GUILD_B}/admin/sessions/user/{ADMIN_A_UID}"),
        &admin_b_cookie,
        Some(serde_json::json!({ "step_up_token": revoke_tok })),
    )
    .await;
    assert_eq!(revoke_resp.status(), StatusCode::OK);
    assert_eq!(body_json(revoke_resp).await["revoked_count"], 1);

    assert!(
        db::sessions::is_session_revoked_for_guild(&pool, &dual_hashed, GUILD_B)
            .await
            .unwrap()
    );
    assert!(
        !db::sessions::is_session_revoked_for_guild(&pool, &dual_hashed, GUILD_A)
            .await
            .unwrap()
    );

    // Access to revoked GUILD_B returns 401 session_revoked_for_guild...
    let revoked_b = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_B}/overview"),
        &dual_cookie,
        None,
    )
    .await;
    assert_eq!(revoked_b.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        body_json(revoked_b).await["code"],
        "session_revoked_for_guild"
    );

    // ...while GUILD_A remains 100% functional (other guilds' sessions are NOT nuked)...
    let still_ok_a = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/overview"),
        &dual_cookie,
        None,
    )
    .await;
    assert_eq!(still_ok_a.status(), StatusCode::OK);

    // ...and /api/auth/guilds omits revoked GUILD_B while keeping GUILD_A!
    let guilds_resp = send_json(&router, Method::GET, "/api/auth/guilds", &dual_cookie, None).await;
    assert_eq!(guilds_resp.status(), StatusCode::OK);
    let guilds_json = body_json(guilds_resp).await;
    let listed_ids: Vec<&str> = guilds_json["connected_guilds"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|g| g["guild_id"].as_str())
        .collect();
    assert!(listed_ids.contains(&GUILD_A.to_string().as_str()));
    assert!(!listed_ids.contains(&GUILD_B.to_string().as_str()));
}

// ---------------------------------------------------------------------------
// 5. Public Q&A Vary header includes X-WLM-Guild-Id
// ---------------------------------------------------------------------------

#[tokio::test]
async fn public_qa_responses_include_x_wlm_guild_id_in_vary_header() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    let cat = qa::create_category(&pool, GUILD_A, "General", Some("Help"), 1, None, OWNER_UID)
        .await
        .unwrap();
    let tag = qa::create_tag(&pool, GUILD_A, "FAQ").await.unwrap();
    let q = qa::ask_question(
        &pool,
        GUILD_A,
        MEMBER_1_UID,
        cat.id,
        "How does multi-guild Vary caching work?",
        "Checking response Vary headers on Public Q&A.",
        &[tag.id],
        false,
    )
    .await
    .unwrap();
    qa::moderate_question(&pool, GUILD_A, q.id, OWNER_UID, "approved", None)
        .await
        .unwrap();

    for uri in [
        "/api/public/qa/meta",
        "/api/public/qa/categories",
        "/api/public/qa/tags",
        "/api/public/qa/questions",
        &format!("/api/public/qa/questions/{}", q.id),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("X-WLM-Guild-Id", GUILD_A.to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected 200 on {uri}");
        let vary = resp
            .headers()
            .get(header::VARY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            vary.contains("X-WLM-Guild-Id"),
            "Vary header on {uri} must include X-WLM-Guild-Id, got: {vary:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Non-member PUT /api/member/profile blocked (403) while GET/DELETE work,
//    Discord CDN-only avatar_url validation, cross-guild birthday opt-out isolation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn member_profile_non_member_guard_discord_cdn_avatar_validation_and_birthday_scope_isolation()
 {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let non_member_cookie =
        create_signed_member_session_cookie(&state, "sess-ex-member", MEMBER_1_UID, false).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-cur-member", MEMBER_2_UID, true).await;
    let router = api::build_router(state);

    // Seed an existing profile for MEMBER_1_UID (who later left/was banned -> is_guild_member = false).
    db::profiles::upsert_profile(
        &pool,
        GUILD_A,
        MEMBER_1_UID,
        &UpsertMemberProfileInput {
            display_name: "Former Member".into(),
            birthday_month: Some(3),
            birthday_day: Some(15),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    // Non-member PUT /api/member/profile is blocked with 403 guild_membership_required.
    let put_blocked = send_json(
        &router,
        Method::PUT,
        &format!("/api/member/profile?guild_id={GUILD_A}"),
        &non_member_cookie,
        Some(serde_json::json!({ "display_name": "Unauthorized Edit" })),
    )
    .await;
    assert_eq!(put_blocked.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        body_json(put_blocked).await["code"],
        "guild_membership_required"
    );

    // Non-member GET and DELETE still succeed for GDPR access & erasure!
    let get_ok = send_json(
        &router,
        Method::GET,
        &format!("/api/member/profile?guild_id={GUILD_A}"),
        &non_member_cookie,
        None,
    )
    .await;
    assert_eq!(get_ok.status(), StatusCode::OK);
    assert_eq!(
        body_json(get_ok).await["profile"]["display_name"],
        "Former Member"
    );

    let del_ok = send_json(
        &router,
        Method::DELETE,
        &format!("/api/member/profile?guild_id={GUILD_A}"),
        &non_member_cookie,
        None,
    )
    .await;
    assert_eq!(del_ok.status(), StatusCode::OK);
    assert_eq!(body_json(del_ok).await["deleted"], true);

    // Discord CDN-only avatar_url validation (both DB helper and HTTP PUT).
    for valid in [
        "https://cdn.discordapp.com/avatars/12345/abcdef.png",
        "https://media.discordapp.net/avatars/12345/abcdef.webp?size=256",
    ] {
        assert!(
            validate_https_avatar_url(Some(valid)).is_ok(),
            "expected Discord CDN URL to pass: {valid}"
        );
    }
    for invalid in [
        "https://evil.example.com/tracker.png",
        "https://cdn.discordapp.com.evil.com/a.png",
        "https://cdn.discordapp.com:8443/avatars/1/a.png",
        "https://user:pass@cdn.discordapp.com/avatars/1/a.png",
        "http://cdn.discordapp.com/avatars/1/a.png",
    ] {
        assert!(
            validate_https_avatar_url(Some(invalid)).is_err(),
            "expected non-CDN or unsafe avatar URL to fail: {invalid}"
        );
        let resp = send_json(
            &router,
            Method::PUT,
            &format!("/api/member/profile?guild_id={GUILD_A}"),
            &member_cookie,
            Some(serde_json::json!({
                "display_name": "Member Two",
                "avatar_url": invalid
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "URL: {invalid}");
    }

    let ok_media_cdn = send_json(
        &router,
        Method::PUT,
        &format!("/api/member/profile?guild_id={GUILD_A}"),
        &member_cookie,
        Some(serde_json::json!({
            "display_name": "Member Two",
            "avatar_url": "https://media.discordapp.net/avatars/2/avatar.png",
            "birthday_month": 3,
            "birthday_day": 15
        })),
    )
    .await;
    assert_eq!(ok_media_cdn.status(), StatusCode::OK);

    // Cross-guild birthday opt-out isolation: opting out in GUILD_A does NOT suppress isolated GUILD_B!
    db::profiles::upsert_profile(
        &pool,
        GUILD_B,
        MEMBER_2_UID,
        &UpsertMemberProfileInput {
            display_name: "Member Two in B".into(),
            birthday_month: Some(3),
            birthday_day: Some(15),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let scope_a = db::networks::guild_scope_key(GUILD_A);
    let scope_b = db::networks::guild_scope_key(GUILD_B);
    db::privacy::add_restriction(
        &pool,
        &scope_a,
        MEMBER_2_UID,
        "birthday_announcements",
        Some("guild A only"),
    )
    .await
    .unwrap();

    let mar_15 = NaiveDate::from_ymd_opt(2026, 3, 15).unwrap();
    let due_a = db::profiles::find_unannounced_birthdays_for_date(&pool, GUILD_A, &scope_a, mar_15)
        .await
        .unwrap();
    let due_b = db::profiles::find_unannounced_birthdays_for_date(&pool, GUILD_B, &scope_b, mar_15)
        .await
        .unwrap();
    assert!(
        due_a.is_empty(),
        "GUILD_A birthday must be suppressed by GUILD_A opt-out"
    );
    assert_eq!(
        due_b.iter().map(|r| r.user_id as u64).collect::<Vec<_>>(),
        vec![MEMBER_2_UID],
        "isolated GUILD_B birthday must NOT be suppressed by GUILD_A opt-out"
    );
}

// ---------------------------------------------------------------------------
// 7. merge_guild_tomato_into_network preserves flags & pity; disabling / deleting
//    network moves net:<id> balances to chosen destination guild
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tomato_network_merge_preserves_flags_and_moves_balances_on_disable_and_delete() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-tom-owner", OWNER_UID, true, true, true).await;
    let router = api::build_router(state);

    let scope_a = db::networks::guild_scope_key(GUILD_A);
    let scope_c = db::networks::guild_scope_key(GUILD_C);

    // Seed MEMBER_1_UID: opted_out in GUILD_A + basil_only in GUILD_C + different lootbox_pity & inventory.
    db::tomato::increment_stat(&pool, &scope_a, MEMBER_1_UID, TomatoStatField::Coins, 100)
        .await
        .unwrap();
    db::tomato::set_play_mode(
        &pool,
        &scope_a,
        GUILD_A,
        MEMBER_1_UID,
        TomatoPlayMode::OptedOut,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE tomato_stats SET lootbox_pity = 7, daily_streak = 4 WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(&scope_a)
    .bind(MEMBER_1_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    db::tomato::add_to_inventory(&pool, &scope_a, MEMBER_1_UID, "fresh_basil", 3)
        .await
        .unwrap();

    db::tomato::increment_stat(&pool, &scope_c, MEMBER_1_UID, TomatoStatField::Coins, 250)
        .await
        .unwrap();
    db::tomato::set_play_mode(
        &pool,
        &scope_c,
        GUILD_C,
        MEMBER_1_UID,
        TomatoPlayMode::BasilOnly,
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE tomato_stats SET lootbox_pity = 3, daily_streak = 9 WHERE scope_key = $1 AND user_id = $2",
    )
    .bind(&scope_c)
    .bind(MEMBER_1_UID as i64)
    .execute(&pool)
    .await
    .unwrap();
    db::tomato::add_to_inventory(&pool, &scope_c, MEMBER_1_UID, "fresh_basil", 2)
        .await
        .unwrap();

    // Seed MEMBER_2_UID: Full in GUILD_A, BasilOnly + pity=5 in GUILD_C.
    db::tomato::increment_stat(&pool, &scope_a, MEMBER_2_UID, TomatoStatField::Coins, 40)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, &scope_c, MEMBER_2_UID, TomatoStatField::Coins, 60)
        .await
        .unwrap();
    db::tomato::set_play_mode(
        &pool,
        &scope_c,
        GUILD_C,
        MEMBER_2_UID,
        TomatoPlayMode::BasilOnly,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE tomato_stats SET lootbox_pity = 5 WHERE scope_key = $1 AND user_id = $2")
        .bind(&scope_c)
        .bind(MEMBER_2_UID as i64)
        .execute(&pool)
        .await
        .unwrap();

    let net_id = body_json(
        send_json(
            &router,
            Method::POST,
            "/api/owner/networks",
            &owner_cookie,
            Some(serde_json::json!({
                "name": "Tomato Economy Net",
                "slug": "tomato-econ-net",
                "share_tomato_economy": true,
                "share_privacy_preferences": false,
                "share_givebutter_supporters": false
            })),
        )
        .await,
    )
    .await["id"]
        .as_i64()
        .unwrap();
    let net_scope = db::networks::network_scope_key(net_id);

    for gid in [GUILD_A, GUILD_C] {
        let resp = send_json(
            &router,
            Method::PUT,
            &format!("/api/owner/guilds/{gid}/network"),
            &owner_cookie,
            Some(serde_json::json!({
                "network_id": net_id,
                "merge_tomato_into_network": true
            })),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Verify merge preserved opted_out, basil_only, lootbox_pity, daily_streak, coins & inventory!
    let m1 = db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m1.coins, 350);
    assert!(m1.opted_out, "opted_out must be preserved on conflict");
    assert!(!m1.basil_only, "opted_out takes precedence over basil_only");
    assert_eq!(m1.lootbox_pity, 7);
    assert_eq!(m1.daily_streak, 9);
    assert_eq!(
        db::tomato::get_item_quantity(&pool, &net_scope, MEMBER_1_UID, "fresh_basil")
            .await
            .unwrap(),
        5
    );

    let m2 = db::tomato::get_stats(&pool, &net_scope, MEMBER_2_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(m2.coins, 100);
    assert!(!m2.opted_out);
    assert!(m2.basil_only, "basil_only must be preserved on conflict");
    assert_eq!(m2.lootbox_pity, 5);

    // Invalid destination guild (GUILD_B is not in this network) must return 400!
    let bad_dest = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Tomato Economy Net",
            "slug": "tomato-econ-net",
            "description": "",
            "share_tomato_economy": false,
            "share_privacy_preferences": false,
            "share_givebutter_supporters": false,
            "tomato_destination_guild_id": GUILD_B.to_string()
        })),
    )
    .await;
    assert_eq!(bad_dest.status(), StatusCode::BAD_REQUEST);

    // Disabling `share_tomato_economy` moves net:<id> balances & inventory to chosen destination (GUILD_C)!
    let disable_share = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Tomato Economy Net",
            "slug": "tomato-econ-net",
            "description": "",
            "share_tomato_economy": false,
            "share_privacy_preferences": false,
            "share_givebutter_supporters": false,
            "tomato_destination_guild_id": GUILD_C.to_string()
        })),
    )
    .await;
    assert_eq!(disable_share.status(), StatusCode::OK);

    assert!(
        db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_none(),
        "net:<id> scope must be empty after moving balances"
    );
    let c_m1 = db::tomato::get_stats(&pool, &scope_c, MEMBER_1_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c_m1.coins, 350);
    assert!(c_m1.opted_out);
    assert_eq!(c_m1.lootbox_pity, 7);
    assert_eq!(
        db::tomato::get_item_quantity(&pool, &scope_c, MEMBER_1_UID, "fresh_basil")
            .await
            .unwrap(),
        5
    );

    // Re-enable sharing, merge GUILD_C back into net:<id>, then DELETE network with destination GUILD_A!
    let re_enable = send_json(
        &router,
        Method::PUT,
        &format!("/api/owner/networks/{net_id}"),
        &owner_cookie,
        Some(serde_json::json!({
            "name": "Tomato Economy Net",
            "slug": "tomato-econ-net",
            "description": "",
            "share_tomato_economy": true,
            "share_privacy_preferences": false,
            "share_givebutter_supporters": false
        })),
    )
    .await;
    assert_eq!(re_enable.status(), StatusCode::OK);
    db::networks::merge_guild_tomato_into_network(&pool, GUILD_C, net_id)
        .await
        .unwrap();

    let del_net = send_json(
        &router,
        Method::DELETE,
        &format!("/api/owner/networks/{net_id}?tomato_destination_guild_id={GUILD_A}"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(del_net.status(), StatusCode::OK);

    assert!(
        db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_none()
    );
    let a_m1 = db::tomato::get_stats(&pool, &scope_a, MEMBER_1_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a_m1.coins, 350);
    assert!(a_m1.opted_out);
    assert_eq!(a_m1.lootbox_pity, 7);
    let a_m2 = db::tomato::get_stats(&pool, &scope_a, MEMBER_2_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a_m2.coins, 100);
    assert!(a_m2.basil_only);
}

// ---------------------------------------------------------------------------
// 8. Single-guild Admin DSR retains shared network/donor data (`retained_shared_network`)
//    + Bot-Owner `POST /api/owner/networks/{id}/privacy/erase/{uid}` preview & execution
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_guild_dsr_retains_shared_network_data_and_owner_network_erasure_removes_all() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-dsr-owner", OWNER_UID, true, true, true).await;
    let admin_a_cookie = grant_guild_admin(&state, "sess-dsr-admin-a", ADMIN_A_UID, GUILD_A).await;
    let admin_c_cookie = grant_guild_admin(&state, "sess-dsr-admin-c", ADMIN_C_UID, GUILD_C).await;
    let router = api::build_router(state);

    // Create a fully shared Community Network containing GUILD_A (Primary) and GUILD_C (Secondary).
    let net_id = body_json(
        send_json(
            &router,
            Method::POST,
            "/api/owner/networks",
            &owner_cookie,
            Some(serde_json::json!({
                "name": "Full Shared GDPR Net",
                "slug": "full-shared-gdpr",
                "share_tomato_economy": true,
                "share_privacy_preferences": true,
                "share_givebutter_supporters": true
            })),
        )
        .await,
    )
    .await["id"]
        .as_i64()
        .unwrap();
    let net_scope = db::networks::network_scope_key(net_id);

    for gid in [GUILD_A, GUILD_C] {
        assert_eq!(
            send_json(
                &router,
                Method::PUT,
                &format!("/api/owner/guilds/{gid}/network"),
                &owner_cookie,
                Some(serde_json::json!({
                    "network_id": net_id,
                    "merge_tomato_into_network": false
                })),
            )
            .await
            .status(),
            StatusCode::OK
        );
    }

    // Seed guild-local data in BOTH GUILD_A and GUILD_C, plus shared Tomato, privacy & Givebutter donor link.
    for gid in [GUILD_A, GUILD_C] {
        db::levels::set_user_xp(&pool, MEMBER_1_UID, gid, 400)
            .await
            .unwrap();
        db::profiles::upsert_profile(
            &pool,
            gid,
            MEMBER_1_UID,
            &UpsertMemberProfileInput {
                display_name: format!("Member in {gid}"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
    db::tomato::increment_stat(&pool, &net_scope, MEMBER_1_UID, TomatoStatField::Coins, 500)
        .await
        .unwrap();
    db::tomato::add_to_inventory(&pool, &net_scope, MEMBER_1_UID, "umbrella", 2)
        .await
        .unwrap();
    db::privacy::add_restriction(&pool, &net_scope, MEMBER_1_UID, "xp_tracking", Some("net"))
        .await
        .unwrap();
    db::privacy::grant_consent(&pool, &net_scope, MEMBER_1_UID, "profile_data", "member")
        .await
        .unwrap();
    db::donations::create_or_reactivate_admin_link(
        &pool,
        GUILD_A,
        MEMBER_1_UID,
        "shared-donor@example.com",
        OWNER_UID,
        true,
        HASH_SECRET,
    )
    .await
    .unwrap();

    // Admin C executes a single-guild erasure DSR on GUILD_C.
    let (dsr, _) = db::privacy::submit_dsr(
        &pool,
        GUILD_C,
        MEMBER_1_UID,
        Some("member1"),
        "erasure",
        Some("Erase me from Guild C"),
    )
    .await
    .unwrap();

    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!(
                "/api/guilds/{GUILD_C}/admin/privacy/dsrs/{}/verify-identity",
                dsr.id
            ),
            &admin_c_cookie,
            None,
        )
        .await
        .status(),
        StatusCode::OK
    );

    let erase_tok = common::request_test_step_up_token(
        &router,
        Some(GUILD_C),
        &admin_c_cookie,
        "privacy_erasure",
        &dsr.id.to_string(),
    )
    .await;
    let single_exec = send_json(
        &router,
        Method::POST,
        &format!(
            "/api/guilds/{GUILD_C}/admin/privacy/dsrs/{}/execute?confirm=true",
            dsr.id
        ),
        &admin_c_cookie,
        Some(serde_json::json!({ "step_up_token": erase_tok })),
    )
    .await;
    assert_eq!(single_exec.status(), StatusCode::OK);
    let single_json = body_json(single_exec).await;
    let summary = &single_json["summary"];
    assert_eq!(
        summary["total_retained_shared"].as_i64(),
        Some(5),
        "expected exact retained shared network count (tomato_stats + tomato_inventory + restriction + consent + donor_link), got: {summary}"
    );
    let steps = summary["steps"].as_array().unwrap();
    for expected_table in [
        "tomato_stats",
        "tomato_inventory",
        "processing_restrictions",
        "privacy_consents",
        "donor_member_links",
    ] {
        let step = steps
            .iter()
            .find(|s| s["category"] == expected_table)
            .unwrap_or_else(|| panic!("missing erasure step for {expected_table}"));
        assert_eq!(
            step["action"], "retained_shared_network",
            "{expected_table} must be retained_shared_network"
        );
        assert_eq!(
            step["action_label"], "Retained (shared network)",
            "{expected_table} must carry human-friendly retained action_label"
        );
        assert_eq!(
            step["row_count"].as_i64(),
            Some(1),
            "{expected_table} must report exact row_count = 1"
        );
    }

    // GUILD_C local rows ARE erased, while GUILD_A local rows AND all shared network/donor rows remain intact!
    assert!(
        db::levels::get_user(&pool, MEMBER_1_UID, GUILD_C)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::profiles::get_profile(&pool, GUILD_C, MEMBER_1_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::levels::get_user(&pool, MEMBER_1_UID, GUILD_A)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::privacy::is_restricted(&pool, &net_scope, MEMBER_1_UID, "xp_tracking")
            .await
            .unwrap()
    );
    assert!(
        db::donations::member_has_active_verified_link(&pool, GUILD_A, MEMBER_1_UID)
            .await
            .unwrap()
    );

    // Non-owner Admin A is blocked (403) from Bot-Owner network erasure.
    let non_owner = send_json(
        &router,
        Method::POST,
        &format!("/api/owner/networks/{net_id}/privacy/erase/{MEMBER_1_UID}?confirm=false"),
        &admin_a_cookie,
        None,
    )
    .await;
    assert_eq!(non_owner.status(), StatusCode::FORBIDDEN);

    // Bot Owner preview (`?confirm=false`) inspects everything without deleting!
    let preview = send_json(
        &router,
        Method::POST,
        &format!("/api/owner/networks/{net_id}/privacy/erase/{MEMBER_1_UID}?confirm=false"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview_json = body_json(preview).await;
    assert_eq!(preview_json["executed"], false);
    assert_eq!(preview_json["guild_count"], 2);
    assert_eq!(preview_json["summary"]["total_retained_shared"], 0);
    assert!(
        preview_json["summary"]["total_deleted"]
            .as_i64()
            .unwrap_or(0)
            >= 6
    );
    // Data still intact after preview.
    assert!(
        db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_some()
    );

    // Bot Owner execution (`?confirm=true`) erases ALL network guilds + shared Tomato, privacy & Givebutter data!
    let exec = send_json(
        &router,
        Method::POST,
        &format!("/api/owner/networks/{net_id}/privacy/erase/{MEMBER_1_UID}?confirm=true"),
        &owner_cookie,
        None,
    )
    .await;
    assert_eq!(exec.status(), StatusCode::OK);
    let exec_json = body_json(exec).await;
    assert_eq!(exec_json["executed"], true);
    assert_eq!(exec_json["summary"]["total_retained_shared"], 0);
    assert!(exec_json["summary"]["total_deleted"].as_i64().unwrap_or(0) >= 6);

    assert!(
        db::levels::get_user(&pool, MEMBER_1_UID, GUILD_A)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::profiles::get_profile(&pool, GUILD_A, MEMBER_1_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db::tomato::get_stats(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db::tomato::get_item_quantity(&pool, &net_scope, MEMBER_1_UID, "umbrella")
            .await
            .unwrap(),
        0
    );
    assert!(
        !db::privacy::is_restricted(&pool, &net_scope, MEMBER_1_UID, "xp_tracking")
            .await
            .unwrap()
    );
    assert!(
        db::privacy::list_active_consents(&pool, &net_scope, MEMBER_1_UID)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !db::donations::member_has_active_verified_link(&pool, GUILD_A, MEMBER_1_UID)
            .await
            .unwrap()
    );
}

// ---------------------------------------------------------------------------
// 9. Guild XP Reset tags source='reset' for clean 7d/30d windows + MAX_USER_XP no ledger drift
// ---------------------------------------------------------------------------

#[tokio::test]
async fn guild_xp_reset_tags_source_reset_for_clean_windows_and_max_xp_avoids_ledger_drift() {
    let pool = test_pool().await;
    seed_guilds(&pool).await;
    let state = AppState::new(
        pool.clone(),
        build_config(&[]),
        vec![],
        CancellationToken::new(),
    );
    let admin_a_cookie = grant_guild_admin(&state, "sess-xp-admin", ADMIN_A_UID, GUILD_A).await;
    let router = api::build_router(state);

    let now = Utc::now();
    // Seed pre-reset XP for MEMBER_1_UID (+500) and MEMBER_2_UID (+300).
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: GUILD_A,
            user_id: MEMBER_1_UID,
            source: XpSource::Message,
            amount: 500,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Pre-reset chat",
            idempotency_key: Some("pre-reset-1"),
            now,
        },
    )
    .await
    .unwrap();
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: GUILD_A,
            user_id: MEMBER_2_UID,
            source: XpSource::Message,
            amount: 300,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Pre-reset chat",
            idempotency_key: Some("pre-reset-2"),
            now,
        },
    )
    .await
    .unwrap();

    let before_7d = db::xp_ledger::get_leaderboard_window(
        &pool,
        GUILD_A,
        XpLeaderboardWindow::Days7,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(before_7d.len(), 2);
    assert_eq!(before_7d[0].period_xp, 500);

    // Execute two-step Guild XP Reset.
    let preview = db::xp_ledger::create_guild_reset_preview(&pool, GUILD_A, ADMIN_A_UID, now)
        .await
        .unwrap();
    let exec = db::xp_ledger::execute_guild_reset(
        &pool,
        GUILD_A,
        ADMIN_A_UID,
        &preview.confirmation_token,
        "New season",
        now + Duration::seconds(1),
    )
    .await
    .unwrap();
    assert_eq!(exec.users_reset, 2);
    assert_eq!(exec.total_xp_cleared, 800);

    // Reset entries are tagged `source = 'reset'` and filterable via `GET /api/xp/ledger?source=reset`.
    let ledger_resp = send_json(
        &router,
        Method::GET,
        &format!("/api/guilds/{GUILD_A}/xp/ledger?source=reset"),
        &admin_a_cookie,
        None,
    )
    .await;
    assert_eq!(ledger_resp.status(), StatusCode::OK);
    let ledger_json = body_json(ledger_resp).await;
    assert_eq!(ledger_json["total"], 2);
    assert_eq!(ledger_json["entries"][0]["source"], "reset");

    // Immediately after reset: 7d and 30d rolling leaderboards start cleanly at 0 (empty)!
    for window in [XpLeaderboardWindow::Days7, XpLeaderboardWindow::Days30] {
        let rows = db::xp_ledger::get_leaderboard_window(
            &pool,
            GUILD_A,
            window,
            10,
            0,
            now + Duration::seconds(2),
        )
        .await
        .unwrap();
        assert!(
            rows.is_empty(),
            "{window:?} leaderboard must be empty right after reset"
        );
    }

    // Post-reset XP starts cleanly at 0 from the reset watermark (+120 -> period_xp == 120, not -380 or 620!).
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: GUILD_A,
            user_id: MEMBER_1_UID,
            source: XpSource::Message,
            amount: 120,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Post-reset chat",
            idempotency_key: Some("post-reset-1"),
            now: now + Duration::seconds(5),
        },
    )
    .await
    .unwrap();

    for window in [XpLeaderboardWindow::Days7, XpLeaderboardWindow::Days30] {
        let rows = db::xp_ledger::get_leaderboard_window(
            &pool,
            GUILD_A,
            window,
            10,
            0,
            now + Duration::seconds(6),
        )
        .await
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].user_id as u64, MEMBER_1_UID);
        assert_eq!(rows[0].period_xp, 120);
        assert_eq!(rows[0].total_xp, 120);
    }

    // MAX_USER_XP cap must never cause ledger drift across award_passive_xp, award_system_xp, or award_message_xp!
    db::levels::set_user_xp(&pool, MEMBER_2_UID, GUILD_B, MAX_USER_XP - 15)
        .await
        .unwrap();
    let after_set = Utc::now() + Duration::seconds(1);

    let passive_capped = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: GUILD_B,
            user_id: MEMBER_2_UID,
            source: XpSource::Voice,
            amount: 50,
            daily_cap: 1000,
            cooldown_seconds: None,
            reason: "Near cap voice",
            idempotency_key: Some("cap-voice-1"),
            now: after_set,
        },
    )
    .await
    .unwrap();
    assert!(passive_capped.awarded);
    assert_eq!(passive_capped.xp_gained, 15);
    assert_eq!(passive_capped.total_xp, MAX_USER_XP);

    // At MAX_USER_XP, subsequent passive, system, and message awards must record 0 delta & 0 phantom rows!
    let at_cap_passive = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: GUILD_B,
            user_id: MEMBER_2_UID,
            source: XpSource::Reaction,
            amount: 25,
            daily_cap: 1000,
            cooldown_seconds: None,
            reason: "Over cap reaction",
            idempotency_key: Some("cap-react-1"),
            now: after_set + Duration::minutes(2),
        },
    )
    .await
    .unwrap();
    assert!(!at_cap_passive.awarded);
    assert_eq!(at_cap_passive.xp_gained, 0);

    let at_cap_system = db::xp_ledger::award_system_xp(
        &pool,
        GUILD_B,
        MEMBER_2_UID,
        100,
        "Over cap goose",
        Some("cap-sys-1"),
    )
    .await
    .unwrap();
    assert_eq!(at_cap_system.old_xp, MAX_USER_XP);
    assert_eq!(at_cap_system.new_xp, MAX_USER_XP);

    let at_cap_msg = db::levels::award_message_xp(
        &pool,
        MEMBER_2_UID,
        GUILD_B,
        40,
        after_set + Duration::minutes(5),
    )
    .await
    .unwrap();
    assert!(!at_cap_msg.awarded);
    assert_eq!(at_cap_msg.xp_gained, 0);

    let (b_entries, b_total) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_B, Some(MEMBER_2_UID), None, 20, 0)
            .await
            .unwrap();
    // 2 entries total: initial `set_user_xp` (MAX_USER_XP - 15) + clamped +15 passive award;
    // zero phantom rows from the 3 over-cap attempts, and exact ledger sum == MAX_USER_XP.
    assert_eq!(b_total, 2);
    let voice_row = b_entries
        .iter()
        .find(|e| e.source == "voice")
        .expect("expected clamped voice ledger row");
    assert_eq!(voice_row.amount, 15);
    assert_eq!(
        b_entries.iter().map(|e| e.amount).sum::<i64>(),
        MAX_USER_XP,
        "xp_ledger sum must match clamped users.xp with zero drift"
    );
}

// ---------------------------------------------------------------------------
// 10. Primary guild admin disabling approval_enabled / welcome_wagon_enabled
//     persists despite .env IDs + safe opt-in defaults for new secondary guilds
// ---------------------------------------------------------------------------

#[tokio::test]
async fn primary_guild_disabling_approval_and_welcome_wagon_persists_despite_env_ids_and_new_guild_defaults()
 {
    let pool = test_pool().await;
    seed_guilds(&pool).await;

    let config = build_config(&[
        ("APPROVAL_WAITING_ROOM_CHANNEL_ID", "700000000000001"),
        ("APPROVAL_UNAPPROVED_ROLE_ID", "700000000000002"),
        ("APPROVAL_MEMBER_ROLE_ID", "700000000000003"),
        ("WELCOME_WAGON_ROLE_ID", "700000000000004"),
        ("WELCOME_NEW_IN_TOWN_ROLE_ID", "700000000000005"),
    ]);
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());
    let admin_a_cookie = grant_guild_admin(&state, "sess-cfg-a", ADMIN_A_UID, GUILD_A).await;
    let router = api::build_router(state.clone());

    // 1. Primary guild inherits enabled=true from .env IDs + legacy-on defaults initially.
    let init_a = body_json(
        send_json(
            &router,
            Method::GET,
            &format!("/api/guilds/{GUILD_A}/config"),
            &admin_a_cookie,
            None,
        )
        .await,
    )
    .await;
    assert_eq!(init_a["approval_enabled"], true);
    assert_eq!(init_a["welcome_wagon_enabled"], true);
    assert_eq!(init_a["level_up_announcements"], true);
    assert_eq!(init_a["tomato_chat_drops_enabled"], true);
    assert_eq!(init_a["tomato_splatted_role_enabled"], true);

    // 2. New secondary guild (GUILD_B) defaults all noisy/privileged automations OFF!
    let gcfg_b = state.guild_config(GUILD_B).await;
    assert!(!gcfg_b.approval_enabled);
    assert!(!gcfg_b.welcome_wagon_enabled);
    assert!(!gcfg_b.level_up_announcements);
    assert!(!gcfg_b.tomato_chat_drops_enabled);
    assert!(!gcfg_b.tomato_splatted_role_enabled);
    assert!(
        !db::goose::get_settings(&pool, GUILD_B)
            .await
            .unwrap()
            .enabled
    );

    // 3. Primary guild admin explicitly disables approval_enabled & welcome_wagon_enabled -> MUST persist!
    let disable_resp = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/config"),
        &admin_a_cookie,
        Some(serde_json::json!({
            "welcome_graduation_threshold": 50,
            "pronoun_regex": r"\([^()]+/[^()]+\)",
            "approval_enabled": false,
            "welcome_wagon_enabled": false
        })),
    )
    .await;
    assert_eq!(disable_resp.status(), StatusCode::OK);
    let disable_json = body_json(disable_resp).await;
    assert_eq!(disable_json["approval_enabled"], false);
    assert_eq!(disable_json["welcome_wagon_enabled"], false);

    // Cold-cache reload must NOT snap back to true despite .env IDs still being present!
    state.invalidate_all_guild_configs();
    let reloaded_a = state.guild_config(GUILD_A).await;
    assert!(!reloaded_a.approval_enabled);
    assert!(!reloaded_a.welcome_wagon_enabled);
    assert_eq!(
        reloaded_a.approval_waiting_room_channel_id,
        Some(700_000_000_000_001)
    );
    assert_eq!(reloaded_a.welcome_wagon_role_id, Some(700_000_000_000_004));

    // Subsequent partial PUT omitting those flags preserves disabled state.
    let partial_resp = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/config"),
        &admin_a_cookie,
        Some(serde_json::json!({
            "welcome_graduation_threshold": 65,
            "pronoun_regex": r"\([^()]+/[^()]+\)"
        })),
    )
    .await;
    assert_eq!(partial_resp.status(), StatusCode::OK);
    let partial_json = body_json(partial_resp).await;
    assert_eq!(partial_json["approval_enabled"], false);
    assert_eq!(partial_json["welcome_wagon_enabled"], false);
    assert_eq!(partial_json["welcome_graduation_threshold"], 65);

    // Explicitly re-enabling returns both toggles to true.
    let re_enable_resp = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/config"),
        &admin_a_cookie,
        Some(serde_json::json!({
            "welcome_graduation_threshold": 65,
            "pronoun_regex": r"\([^()]+/[^()]+\)",
            "approval_enabled": true,
            "welcome_wagon_enabled": true
        })),
    )
    .await;
    assert_eq!(re_enable_resp.status(), StatusCode::OK);
    let re_enable_json = body_json(re_enable_resp).await;
    assert_eq!(re_enable_json["approval_enabled"], true);
    assert_eq!(re_enable_json["welcome_wagon_enabled"], true);
}
