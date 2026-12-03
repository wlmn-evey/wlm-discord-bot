mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::tomato::TomatoStatField;
use wlm_discord_bot::state::AppState;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};

const GUILD_A: u64 = 111_000_000_000_001;
const GUILD_B: u64 = 222_000_000_000_002;
const GUILD_C: u64 = 333_000_000_000_003;
const OWNER_UID: u64 = 900_000_000_000_001;
const ADMIN_A_UID: u64 = 900_000_000_000_002;
const ADMIN_B_UID: u64 = 900_000_000_000_003;
const MEMBER_UID: u64 = 900_000_000_000_099;

fn build_multi_guild_config(allowed: Option<&str>) -> AppConfig {
    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), GUILD_A.to_string());
    env.insert("BOT_OWNER_IDS".into(), OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "multi-guild-test-secret-with-more-than-32-characters-for-tests".into(),
    );
    env.insert(
        "DONATION_CLAIM_HASH_SECRET".into(),
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
    );
    if let Some(list) = allowed {
        env.insert("ALLOWED_GUILD_IDS".into(), list.to_string());
    }
    AppConfig::from_map(&env)
}

async fn seed_three_guilds(pool: &sqlx::PgPool) {
    db::guilds::upsert_guild(pool, GUILD_A, "Primary WLM Server", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Isolated Partner Server", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(pool, GUILD_C, "Sister Network Server", None, true)
        .await
        .unwrap();
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("invalid JSON ({e}): {}", String::from_utf8_lossy(&bytes)))
}

#[tokio::test]
async fn cross_tenant_rbac_and_bot_owner_boundaries_are_enforced() {
    let pool = test_pool().await;
    seed_three_guilds(&pool).await;

    let config = build_multi_guild_config(None);
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());

    // Admin A has Admin access ONLY on GUILD_A (not GUILD_B, not Bot Owner).
    let admin_a_sess = "sess-multi-admin-a";
    let admin_a_cookie =
        create_signed_session_cookie(&state, admin_a_sess, ADMIN_A_UID, false, false, false).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &db::sessions::hash_session_token(admin_a_sess),
        GUILD_A,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();

    // Owner session
    let owner_sess = "sess-multi-owner";
    let owner_cookie =
        create_signed_session_cookie(&state, owner_sess, OWNER_UID, true, true, true).await;

    let router = api::build_router(state.clone());

    // 1. Admin A CAN read and update GUILD_A config (including newly DB-persisted onboarding/staff fields)
    let get_a = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_A}/config"))
                .header(header::COOKIE, &admin_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_a.status(), StatusCode::OK);

    let put_a = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(format!("/api/guilds/{GUILD_A}/config"))
                .header(header::COOKIE, &admin_a_cookie)
                .header("X-Requested-With", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "approval_enabled": true,
                        "approval_waiting_room_channel_id": "500000000000001",
                        "approval_unapproved_role_id": "500000000000002",
                        "approval_member_role_id": "500000000000003",
                        "welcome_wagon_enabled": true,
                        "welcome_wagon_role_id": "500000000000004",
                        "welcome_new_in_town_role_id": "500000000000005",
                        "flag_moderator_role_ids": ["500000000000006"],
                        "welcome_graduation_threshold": 42,
                        "pronoun_regex": "\\([^()]+/[^()]+\\)",
                        "level_up_announcements": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_a.status(), StatusCode::OK);
    let cfg_a = body_json(put_a).await;
    assert_eq!(cfg_a["approval_enabled"], true);
    assert_eq!(cfg_a["approval_waiting_room_channel_id"], "500000000000001");
    assert_eq!(cfg_a["welcome_wagon_enabled"], true);
    assert_eq!(cfg_a["welcome_graduation_threshold"], 42);
    assert_eq!(
        cfg_a["flag_moderator_role_ids"],
        serde_json::json!(["500000000000006"])
    );

    // Confirm GUILD_B remains untouched and opt-in disabled.
    let gcfg_b = state.guild_config(GUILD_B).await;
    assert!(!gcfg_b.approval_enabled);
    assert!(!gcfg_b.welcome_wagon_enabled);
    assert!(gcfg_b.approval_waiting_room_channel_id.is_none());

    // 2. Admin A is BLOCKED (403) from GUILD_B endpoints
    let get_b_as_a = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_B}/config"))
                .header(header::COOKIE, &admin_a_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_b_as_a.status(), StatusCode::FORBIDDEN);

    // 3. Non-owner Admin A is BLOCKED (403) from Bot Owner routes & full DB backup
    for (method, path) in [
        (Method::GET, "/api/owner/guilds"),
        (Method::POST, "/api/owner/backup"),
        (Method::POST, "/api/admin/backup"),
    ] {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header(header::COOKIE, &admin_a_cookie)
                    .header("X-Requested-With", "fetch")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "non-owner admin must be blocked from {path}"
        );
    }

    // 4. Bot Owner CAN access /api/owner/guilds and /api/owner/backup
    let owner_guilds = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/owner/guilds")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_guilds.status(), StatusCode::OK);
    let owner_json = body_json(owner_guilds).await;
    assert_eq!(owner_json["guilds"].as_array().unwrap().len(), 3);

    let owner_backup = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/owner/backup")
                .header(header::COOKIE, &owner_cookie)
                .header("X-Requested-With", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_backup.status(), StatusCode::OK);
}

#[tokio::test]
async fn community_network_sharing_vs_standalone_guild_isolation() {
    let pool = test_pool().await;
    seed_three_guilds(&pool).await;

    let config = build_multi_guild_config(None);
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());

    let owner_cookie =
        create_signed_session_cookie(&state, "sess-net-owner", OWNER_UID, true, true, true).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-net-member", MEMBER_UID, true).await;
    let router = api::build_router(state.clone());

    // Before networking: seed separate Tomato coins in GUILD_A (200), GUILD_B (50), GUILD_C (150)
    let scope_a = db::networks::resolve_tomato_scope_key(&pool, GUILD_A)
        .await
        .unwrap();
    let scope_b = db::networks::resolve_tomato_scope_key(&pool, GUILD_B)
        .await
        .unwrap();
    let scope_c = db::networks::resolve_tomato_scope_key(&pool, GUILD_C)
        .await
        .unwrap();
    assert_eq!(scope_a, format!("guild:{GUILD_A}"));
    assert_eq!(scope_b, format!("guild:{GUILD_B}"));
    assert_eq!(scope_c, format!("guild:{GUILD_C}"));

    db::tomato::increment_stat(&pool, &scope_a, MEMBER_UID, TomatoStatField::Coins, 200)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, &scope_b, MEMBER_UID, TomatoStatField::Coins, 50)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, &scope_c, MEMBER_UID, TomatoStatField::Coins, 150)
        .await
        .unwrap();

    // Isolated Guild B cannot access Givebutter donations (403 donations_not_enabled_for_guild)
    let donate_b = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/donations/status?guild_id={GUILD_B}"))
                .header(header::COOKIE, &member_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(donate_b.status(), StatusCode::FORBIDDEN);
    let donate_b_json = body_json(donate_b).await;
    assert_eq!(donate_b_json["code"], "donations_not_enabled_for_guild");

    // Bot Owner creates a Community Network sharing Tomato, Privacy, and Givebutter Supporters
    let create_net = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/owner/networks")
                .header(header::COOKIE, &owner_cookie)
                .header("X-Requested-With", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "WLM Sister Network",
                        "slug": "wlm-sister",
                        "description": "Shared community servers",
                        "share_tomato_economy": true,
                        "share_privacy_preferences": true,
                        "share_givebutter_supporters": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_net.status(), StatusCode::CREATED);
    let net_json = body_json(create_net).await;
    let net_id = net_json["id"].as_i64().unwrap();

    // Assign GUILD_A and GUILD_C to the network with Tomato wallet merging enabled
    for gid in [GUILD_A, GUILD_C] {
        let assign = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::PUT)
                    .uri(format!("/api/owner/guilds/{gid}/network"))
                    .header(header::COOKIE, &owner_cookie)
                    .header("X-Requested-With", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "network_id": net_id,
                            "merge_tomato_into_network": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(assign.status(), StatusCode::OK);
    }

    // GUILD_A and GUILD_C now share `net:<net_id>` with merged balance 200 + 150 = 350!
    let net_scope_a = db::networks::resolve_tomato_scope_key(&pool, GUILD_A)
        .await
        .unwrap();
    let net_scope_c = db::networks::resolve_tomato_scope_key(&pool, GUILD_C)
        .await
        .unwrap();
    assert_eq!(net_scope_a, format!("net:{net_id}"));
    assert_eq!(net_scope_c, net_scope_a);

    let merged_stats = db::tomato::get_stats(&pool, &net_scope_a, MEMBER_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(merged_stats.coins, 350);

    // Standalone GUILD_B stays completely isolated at 50 coins
    let isolated_stats = db::tomato::get_stats(&pool, &scope_b, MEMBER_UID)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(isolated_stats.coins, 50);

    // Privacy opt-out added in GUILD_A automatically applies in networked GUILD_C, NOT isolated GUILD_B
    let priv_scope_a = db::networks::resolve_privacy_scope_key(&pool, GUILD_A)
        .await
        .unwrap();
    let priv_scope_b = db::networks::resolve_privacy_scope_key(&pool, GUILD_B)
        .await
        .unwrap();
    let priv_scope_c = db::networks::resolve_privacy_scope_key(&pool, GUILD_C)
        .await
        .unwrap();
    assert_eq!(priv_scope_a, priv_scope_c);
    assert_ne!(priv_scope_a, priv_scope_b);

    db::privacy::add_restriction(
        &pool,
        &priv_scope_a,
        MEMBER_UID,
        "xp_tracking",
        Some("member"),
    )
    .await
    .unwrap();
    assert!(
        db::privacy::is_restricted(&pool, &priv_scope_c, MEMBER_UID, "xp_tracking")
            .await
            .unwrap()
    );
    assert!(
        !db::privacy::is_restricted(&pool, &priv_scope_b, MEMBER_UID, "xp_tracking")
            .await
            .unwrap()
    );

    // Networked GUILD_C IS now eligible for Givebutter Supporter portal
    let donate_c = router
        .oneshot(
            Request::builder()
                .uri(format!("/api/member/donations/status?guild_id={GUILD_C}"))
                .header(header::COOKIE, &member_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(donate_c.status(), StatusCode::OK);
}

#[tokio::test]
async fn guild_scoped_gdpr_export_and_erasure_never_leak_or_delete_other_guilds() {
    let pool = test_pool().await;
    seed_three_guilds(&pool).await;

    let config = build_multi_guild_config(None);
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());

    // Admin B has Admin access ONLY on GUILD_B
    let admin_b_sess = "sess-gdpr-admin-b";
    let admin_b_cookie =
        create_signed_session_cookie(&state, admin_b_sess, ADMIN_B_UID, false, false, false).await;
    db::sessions::upsert_session_guild_access(
        &pool,
        &db::sessions::hash_session_token(admin_b_sess),
        GUILD_B,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();

    // Seed MEMBER_UID in BOTH Guild A and Guild B
    db::levels::set_user_xp(&pool, MEMBER_UID, GUILD_A, 500)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, MEMBER_UID, GUILD_B, 300)
        .await
        .unwrap();
    db::activity::increment_message_count(&pool, GUILD_A, MEMBER_UID)
        .await
        .unwrap();
    db::activity::increment_message_count(&pool, GUILD_B, MEMBER_UID)
        .await
        .unwrap();
    db::tomato::increment_stat(
        &pool,
        &format!("guild:{GUILD_A}"),
        MEMBER_UID,
        TomatoStatField::Coins,
        777,
    )
    .await
    .unwrap();
    db::tomato::increment_stat(
        &pool,
        &format!("guild:{GUILD_B}"),
        MEMBER_UID,
        TomatoStatField::Coins,
        222,
    )
    .await
    .unwrap();

    // Submit an erasure DSR under GUILD_B and verify it via Guild B's admin route
    let (dsr_row, _created) = db::privacy::submit_dsr(
        &pool,
        GUILD_B,
        MEMBER_UID,
        Some("member_b"),
        "erasure",
        Some("Delete my Guild B data only"),
    )
    .await
    .unwrap();
    let dsr_id = dsr_row.id;

    let router = api::build_router(state);

    let verify_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{dsr_id}/verify-identity"
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("X-Requested-With", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(verify_resp.status(), StatusCode::OK);

    // 1. Admin B exports MEMBER_UID under GUILD_B — must contain GUILD_B data and ZERO GUILD_A data
    let export_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{dsr_id}/export?format=json"
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_resp.status(), StatusCode::OK);
    let export_json = body_json(export_resp).await;
    let profiles = export_json["sections"]["levels_and_approval"]
        .as_array()
        .unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0]["guild_id"], GUILD_B.to_string());
    assert_eq!(profiles[0]["xp"], 300);

    // 2. Admin B executes erasure for MEMBER_UID under GUILD_B
    let erase_resp = router
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/guilds/{GUILD_B}/admin/privacy/dsrs/{dsr_id}/execute?confirm=true"
                ))
                .header(header::COOKIE, &admin_b_cookie)
                .header("X-Requested-With", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(erase_resp.status(), StatusCode::OK);

    // GUILD_B records are erased...
    assert!(
        db::levels::get_user(&pool, MEMBER_UID, GUILD_B)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        db::activity::get_message_count(&pool, GUILD_B, MEMBER_UID)
            .await
            .unwrap(),
        0
    );
    assert!(
        db::tomato::get_stats(&pool, &format!("guild:{GUILD_B}"), MEMBER_UID)
            .await
            .unwrap()
            .is_none()
    );

    // ...while GUILD_A records remain 100% intact!
    let a_profile = db::levels::get_user(&pool, MEMBER_UID, GUILD_A)
        .await
        .unwrap()
        .expect("GUILD_A profile must survive GUILD_B erasure");
    assert_eq!(a_profile.xp, 500);
    assert_eq!(
        db::activity::get_message_count(&pool, GUILD_A, MEMBER_UID)
            .await
            .unwrap(),
        1
    );
    let a_tomato = db::tomato::get_stats(&pool, &format!("guild:{GUILD_A}"), MEMBER_UID)
        .await
        .unwrap()
        .expect("GUILD_A tomato wallet must survive GUILD_B erasure");
    assert_eq!(a_tomato.coins, 777);
}

#[tokio::test]
async fn allowed_guild_ids_and_guild_scoped_session_revocation() {
    let pool = test_pool().await;
    seed_three_guilds(&pool).await;

    let config = build_multi_guild_config(Some(&GUILD_A.to_string()));
    let state = AppState::new(pool.clone(), config, vec![], CancellationToken::new());
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-allowlist-owner", OWNER_UID, true, true, true)
            .await;

    let router = api::build_router(state.clone());

    // GUILD_B is not in ALLOWED_GUILD_IDS -> 403 guild_not_allowed
    let blocked = router
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{GUILD_B}/overview"))
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    let blocked_json = body_json(blocked).await;
    assert_eq!(blocked_json["code"], "guild_not_allowed");

    // Guild-scoped session revocation removes GUILD_B staff access without kicking user out of GUILD_A
    let multi_sess = "sess-dual-staff";
    let _cookie =
        create_signed_session_cookie(&state, multi_sess, ADMIN_A_UID, false, false, false).await;
    let hashed = db::sessions::hash_session_token(multi_sess);
    db::sessions::upsert_session_guild_access(&pool, &hashed, GUILD_A, true, true, false, true)
        .await
        .unwrap();
    db::sessions::upsert_session_guild_access(&pool, &hashed, GUILD_B, true, true, false, true)
        .await
        .unwrap();

    db::sessions::revoke_guild_user_sessions(&pool, GUILD_B, false, ADMIN_A_UID)
        .await
        .unwrap();

    // Session row is still active and still has GUILD_A grant, while GUILD_B grant is gone!
    assert!(
        db::sessions::get_active_session(&pool, multi_sess)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::sessions::get_session_guild_access(&pool, &hashed, GUILD_A)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        db::sessions::get_session_guild_access(&pool, &hashed, GUILD_B)
            .await
            .unwrap()
            .is_none()
    );
}
