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
use wlm_discord_bot::db::goose::{
    BOOMERANG_MAX_USES, GooseAmmoType, GooseChaosLevel, GooseError, GooseRandomActionType,
    GooseSpawnSource, UpdateGooseSettings, apply_new_member_bonus, attach_broadcast_targets,
    check_ammo_available, cleanup_expired_arsenal, clear_user_activity, compute_player_stats,
    consume_ammo, create_rampage, feed_goose, feed_goose_for_rampage, finalize_rampage,
    force_clear_stuck_rampage, get_active_rampage, get_rampage_webhook, get_settings,
    get_user_feed_cooldown_ready_unix, grant_ammo, increment_end_failure, list_player_arsenal,
    list_rampage_actions, list_rampage_history, list_recent_activity_candidates,
    record_activity_and_check_recharge, record_random_action, render_goose_gazette_markdown,
    upsert_settings,
};
use wlm_discord_bot::state::AppState;

const GUILD_ID: u64 = 888_000_000_000_000_001;
const OTHER_GUILD_ID: u64 = 888_000_000_000_000_999;
const ADMIN_ID: u64 = 888_000_000_000_000_101;
const MOD_ID: u64 = 888_000_000_000_000_102;
const USER_A: u64 = 888_000_000_000_000_201;
const USER_B: u64 = 888_000_000_000_000_202;
const USER_C: u64 = 888_000_000_000_000_203;
const CHANNEL_ID: u64 = 888_000_000_000_000_501;

async fn test_state() -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "goose-test-session-secret-0123456789abcdef".into(),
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
async fn goose_rampage_lifecycle_uniqueness_feeding_cooldown_escalation_and_gazette() {
    let pool = test_pool().await;
    let mut settings = get_settings(&pool, GUILD_ID).await.unwrap();
    assert!(
        !settings.enabled,
        "new guilds must default Goose to opt-in disabled"
    );
    settings.enabled = true;
    let t0 = Utc::now();

    // First spawn succeeds; second concurrent spawn for same guild is rejected atomically.
    let rampage = create_rampage(
        &pool,
        GUILD_ID,
        "Sir Bartholomew the Magnificent",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CHANNEL_ID),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();

    let dup = create_rampage(
        &pool,
        GUILD_ID,
        "Dame Prudence the Unhinged",
        USER_B,
        GooseSpawnSource::Basil,
        Some(CHANNEL_ID),
        &settings,
        t0,
        0.5,
    )
    .await;
    assert!(matches!(dup, Err(GooseError::AlreadyActive(_))));

    // Attach temporary webhook and confirm it is stored.
    attach_broadcast_targets(
        &pool,
        rampage.id,
        CHANNEL_ID,
        Some(CHANNEL_ID + 1),
        Some((999_111, "secret-webhook-token".to_string())),
    )
    .await
    .unwrap();
    assert!(
        get_rampage_webhook(&pool, rampage.id)
            .await
            .unwrap()
            .is_some()
    );

    // First feeding succeeds (+15m) and immediately enforces per-user cooldown.
    let f1 = feed_goose(&pool, GUILD_ID, USER_A, Some(CHANNEL_ID), &settings, t0)
        .await
        .unwrap();
    assert_eq!(f1.total_feedings, 1);
    assert_eq!(f1.extension_minutes, 15);
    assert_eq!(f1.chaos_level, GooseChaosLevel::Normal);
    assert!(!f1.escalated);

    let cd = feed_goose(
        &pool,
        GUILD_ID,
        USER_A,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::seconds(30),
    )
    .await;
    assert!(matches!(cd, Err(GooseError::Cooldown { .. })));

    // Two more feedings push chaos to Energized (3 feeds).
    let f2 = feed_goose(
        &pool,
        GUILD_ID,
        USER_B,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::seconds(60),
    )
    .await
    .unwrap();
    assert_eq!(f2.total_feedings, 2);
    assert!(!f2.escalated);

    let f3 = feed_goose(
        &pool,
        GUILD_ID,
        USER_C,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::seconds(120),
    )
    .await
    .unwrap();
    assert_eq!(f3.total_feedings, 3);
    assert_eq!(f3.chaos_level, GooseChaosLevel::Energized);
    assert!(f3.escalated);

    // USER_A feeds again after cooldown expires -> becomes Champion Feeder (2 feeds).
    let f4 = feed_goose(
        &pool,
        GUILD_ID,
        USER_A,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::seconds(310),
    )
    .await
    .unwrap();
    assert_eq!(f4.total_feedings, 4);

    // Record splats, gift, blessing, honk actions -> USER_B is splatted twice (Nemesis).
    let t_act = t0 + Duration::minutes(10);
    record_random_action(
        &pool,
        GUILD_ID,
        rampage.id,
        GooseRandomActionType::Splat,
        Some(USER_B),
        Some(CHANNEL_ID),
        serde_json::json!({"splatted_role_applied": true}),
        &settings,
        t_act,
        0.5,
    )
    .await
    .unwrap();
    record_random_action(
        &pool,
        GUILD_ID,
        rampage.id,
        GooseRandomActionType::Splat,
        Some(USER_B),
        Some(CHANNEL_ID),
        serde_json::json!({"splatted_role_applied": true}),
        &settings,
        t_act + Duration::minutes(5),
        0.5,
    )
    .await
    .unwrap();
    record_random_action(
        &pool,
        GUILD_ID,
        rampage.id,
        GooseRandomActionType::Gift,
        Some(USER_C),
        Some(CHANNEL_ID),
        serde_json::json!({"ammo_type": "honkinator", "quantity": 2}),
        &settings,
        t_act + Duration::minutes(10),
        0.5,
    )
    .await
    .unwrap();
    record_random_action(
        &pool,
        GUILD_ID,
        rampage.id,
        GooseRandomActionType::Blessing,
        Some(USER_A),
        Some(CHANNEL_ID),
        serde_json::json!({"xp_awarded": 15}),
        &settings,
        t_act + Duration::minutes(15),
        0.5,
    )
    .await
    .unwrap();
    record_random_action(
        &pool,
        GUILD_ID,
        rampage.id,
        GooseRandomActionType::Honk,
        None,
        Some(CHANNEL_ID),
        serde_json::json!({}),
        &settings,
        t_act + Duration::minutes(20),
        0.5,
    )
    .await
    .unwrap();

    // Finalize rampage and validate Gazette + webhook deletion + player stats.
    let (gazette, deleted_wh) =
        finalize_rampage(&pool, GUILD_ID, "expired", t0 + Duration::minutes(130))
            .await
            .unwrap();
    assert!(deleted_wh.is_some());
    assert!(
        get_rampage_webhook(&pool, rampage.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(get_active_rampage(&pool, GUILD_ID).await.unwrap().is_none());

    assert_eq!(gazette.total_splatted, 2);
    assert_eq!(gazette.total_gifts_dropped, 1);
    assert_eq!(gazette.total_blessings_given, 1);
    assert_eq!(gazette.total_honks, 1);
    assert_eq!(gazette.nemesis.as_ref().unwrap().member_id, USER_B);
    assert_eq!(gazette.nemesis.as_ref().unwrap().count, 2);
    assert_eq!(gazette.champion.as_ref().unwrap().member_id, USER_A);
    assert_eq!(gazette.champion.as_ref().unwrap().count, 2);
    assert_eq!(gazette.goose_crew_member_ids.len(), 3);

    let md = render_goose_gazette_markdown(&gazette);
    assert!(md.contains("Sir Bartholomew the Magnificent"));
    assert!(md.contains("Goose Nemesis"));
    assert!(md.contains("Champion Feeder"));

    let stats_a = compute_player_stats(&pool, GUILD_ID, USER_A).await.unwrap();
    assert_eq!(stats_a.total_feedings, 2);
    assert_eq!(stats_a.total_blessings_received, 1);
    assert_eq!(stats_a.times_as_champion, 1);
    assert_eq!(stats_a.rampages_witnessed, 1);

    let stats_b = compute_player_stats(&pool, GUILD_ID, USER_B).await.unwrap();
    assert_eq!(stats_b.total_times_splatted, 2);
    assert_eq!(stats_b.times_as_nemesis, 1);
}

#[tokio::test]
async fn goose_activity_recharge_new_member_bonus_and_recovery_clear_work() {
    let pool = test_pool().await;
    let settings = upsert_settings(
        &pool,
        GUILD_ID,
        &UpdateGooseSettings {
            enabled: Some(true),
            channel_id: Some(Some(CHANNEL_ID)),
            spawn_chance: Some(0.05),
            base_duration_minutes: Some(120),
            max_duration_minutes: Some(150),
            feed_cooldown_seconds: None,
            action_interval_min_minutes: None,
            action_interval_max_minutes: None,
            ammo_expiry_hours: None,
            footprints_enabled: None,
            new_member_bonus_enabled: Some(true),
        },
    )
    .await
    .unwrap();

    let t0 = Utc::now();
    let rampage = create_rampage(
        &pool,
        GUILD_ID,
        "Captain Cornelius the Audacious",
        USER_A,
        GooseSpawnSource::Caprese,
        Some(CHANNEL_ID),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();

    // 4 unique chatters do NOT trigger recharge yet; 5th triggers +10m recharge!
    for i in 1..=4u64 {
        let res = record_activity_and_check_recharge(&pool, GUILD_ID, 500 + i, &settings, t0)
            .await
            .unwrap();
        assert!(!res.recharged);
    }
    let res5 = record_activity_and_check_recharge(&pool, GUILD_ID, 505, &settings, t0)
        .await
        .unwrap();
    assert!(res5.recharged);
    assert_eq!(res5.added_minutes, 10);

    // 6th chatter does NOT immediately double-fire recharge, and all recent chatters remain valid candidates!
    let res6 = record_activity_and_check_recharge(&pool, GUILD_ID, 506, &settings, t0)
        .await
        .unwrap();
    assert!(!res6.recharged);
    let candidates = list_recent_activity_candidates(&pool, GUILD_ID, rampage.id, t0)
        .await
        .unwrap();
    assert_eq!(candidates.len(), 6);

    // New member join adds +30m, capped at max_duration_minutes (150m total -> only +20m left above 130m).
    let bonus = apply_new_member_bonus(&pool, GUILD_ID, 900_001, &settings, t0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bonus.added_minutes, 20);

    // Failure counter & stuck rampage recovery clear.
    let f1 = increment_end_failure(&pool, rampage.id).await.unwrap();
    assert_eq!(f1, 1);
    attach_broadcast_targets(
        &pool,
        rampage.id,
        CHANNEL_ID,
        None,
        Some((777, "tok".into())),
    )
    .await
    .unwrap();
    let cleared_wh =
        force_clear_stuck_rampage(&pool, GUILD_ID, rampage.id, t0 + Duration::hours(3))
            .await
            .unwrap();
    assert!(cleared_wh.is_some());
    assert!(get_active_rampage(&pool, GUILD_ID).await.unwrap().is_none());
}

#[tokio::test]
async fn goose_arsenal_boomerang_uses_expiry_and_cleanup_are_atomic() {
    let pool = test_pool().await;
    let t0 = Utc::now();

    // Grant 1 Boomerang Tomato (3 uses) and 1 Splat Grenade.
    grant_ammo(
        &pool,
        GUILD_ID,
        USER_A,
        GooseAmmoType::BoomerangTomato,
        1,
        None,
        72,
        t0,
    )
    .await
    .unwrap();
    grant_ammo(
        &pool,
        GUILD_ID,
        USER_A,
        GooseAmmoType::SplatGrenade,
        1,
        None,
        72,
        t0,
    )
    .await
    .unwrap();

    let items = list_player_arsenal(&pool, GUILD_ID, USER_A, t0)
        .await
        .unwrap();
    assert_eq!(items.len(), 2);

    // Boomerang cycle: 3 -> 2 -> 1 -> consumed (qty 0, remaining_uses None).
    let u1 = consume_ammo(&pool, GUILD_ID, USER_A, GooseAmmoType::BoomerangTomato, t0)
        .await
        .unwrap();
    assert_eq!(u1.remaining_quantity, 1);
    assert_eq!(u1.remaining_uses, Some(BOOMERANG_MAX_USES - 1));

    let u2 = consume_ammo(&pool, GUILD_ID, USER_A, GooseAmmoType::BoomerangTomato, t0)
        .await
        .unwrap();
    assert_eq!(u2.remaining_quantity, 1);
    assert_eq!(u2.remaining_uses, Some(1));

    let u3 = consume_ammo(&pool, GUILD_ID, USER_A, GooseAmmoType::BoomerangTomato, t0)
        .await
        .unwrap();
    assert_eq!(u3.remaining_quantity, 0);
    assert_eq!(u3.remaining_uses, None);

    // 4th attempt returns NoAmmo.
    let u4 = consume_ammo(&pool, GUILD_ID, USER_A, GooseAmmoType::BoomerangTomato, t0).await;
    assert!(matches!(u4, Err(GooseError::NoAmmo(_))));

    // Splat grenade after expiry fails with AmmoExpired and is deleted by cleanup sweep.
    let expired_check = consume_ammo(
        &pool,
        GUILD_ID,
        USER_A,
        GooseAmmoType::SplatGrenade,
        t0 + Duration::hours(73),
    )
    .await;
    assert!(matches!(expired_check, Err(GooseError::AmmoExpired(_))));

    let removed = cleanup_expired_arsenal(&pool, t0 + Duration::hours(73))
        .await
        .unwrap();
    assert_eq!(removed, 2);
}

#[tokio::test]
async fn goose_privacy_export_erasure_retention_and_backup_exclude_webhook_tokens() {
    let pool = test_pool().await;
    let mut settings = get_settings(&pool, GUILD_ID).await.unwrap();
    settings.enabled = true;
    let t0 = Utc::now();

    let rampage = create_rampage(
        &pool,
        GUILD_ID,
        "Lady Beatrice the Chaos",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CHANNEL_ID),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();
    attach_broadcast_targets(
        &pool,
        rampage.id,
        CHANNEL_ID,
        None,
        Some((555_666, "super-secret-webhook-token-never-backup".into())),
    )
    .await
    .unwrap();

    feed_goose(&pool, GUILD_ID, USER_A, Some(CHANNEL_ID), &settings, t0)
        .await
        .unwrap();
    grant_ammo(
        &pool,
        GUILD_ID,
        USER_A,
        GooseAmmoType::Honkinator,
        2,
        Some(rampage.id),
        72,
        t0,
    )
    .await
    .unwrap();

    // Online backup includes Goose tables and MUST NOT include webhook tokens!
    let backup_path =
        std::env::temp_dir().join(format!("wlm_goose_backup_{}.json", rand::random::<u32>()));
    db::create_online_backup(&pool, &backup_path).await.unwrap();
    let raw_backup = tokio::fs::read_to_string(&backup_path).await.unwrap();
    let _ = tokio::fs::remove_file(&backup_path).await;
    assert!(raw_backup.contains("goose_rampages"));
    assert!(raw_backup.contains("goose_arsenal"));
    assert!(!raw_backup.contains("goose_rampage_webhooks"));
    assert!(!raw_backup.contains("super-secret-webhook-token-never-backup"));

    // GDPR Export includes goose_arsenal & goose_events.
    let export = db::privacy::export_member_data(&pool, USER_A)
        .await
        .unwrap();
    assert_eq!(
        export.sections["goose_arsenal"].as_array().unwrap().len(),
        1
    );
    assert_eq!(export.sections["goose_events"].as_array().unwrap().len(), 1);

    // GDPR Erasure hard-deletes goose_arsenal and anonymizes goose_rampages & goose_actions.
    let preview = db::privacy::preview_member_erasure(&pool, USER_A)
        .await
        .unwrap();
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "goose_arsenal" && s.row_count == 1)
    );
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "goose_rampages" && s.row_count == 1)
    );
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "goose_actions" && s.row_count == 1)
    );

    let erased = db::privacy::execute_member_erasure(&pool, USER_A)
        .await
        .unwrap();
    assert!(
        erased
            .steps
            .iter()
            .any(|s| s.category == "goose_arsenal" && s.row_count == 1)
    );
    assert!(
        list_player_arsenal(&pool, GUILD_ID, USER_A, t0)
            .await
            .unwrap()
            .is_empty()
    );

    let (history, _) = list_rampage_history(&pool, GUILD_ID, 10, 0).await.unwrap();
    assert_eq!(history[0].harvester_id, 0);
    let (actions, _) = list_rampage_actions(&pool, GUILD_ID, rampage.id, 10, 0)
        .await
        .unwrap();
    assert!(actions[0].actor_id.is_none());
}

#[tokio::test]
async fn goose_staff_dashboard_api_rbac_force_spawn_history_detail_arsenal_and_force_end() {
    let state = test_state().await;
    let app = build_router(state.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "admin-goose-1", ADMIN_ID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-goose-1", MOD_ID, false, true, false).await;

    // Non-admin staff can read active/settings/history, but cannot update settings or force-spawn.
    let (st, _) = send_req(
        &app,
        Method::GET,
        "/api/goose/active",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_req(
        &app,
        Method::PUT,
        "/api/goose/settings",
        Some(&mod_cookie),
        Some(serde_json::json!({ "spawn_chance": 0.1 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-spawn",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Force-end when idle returns 404.
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-end",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Admin updates settings cleanly.
    let (st, body) = send_req(
        &app,
        Method::PUT,
        "/api/goose/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({
            "enabled": true,
            "channel_id": CHANNEL_ID.to_string(),
            "spawn_chance": 0.05,
            "base_duration_minutes": 90,
            "max_duration_minutes": 240,
            "footprints_enabled": true,
            "new_member_bonus_enabled": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let cfg: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cfg["base_duration_minutes"], 90);
    assert_eq!(cfg["channel_id"], CHANNEL_ID.to_string());

    // Admin force-spawns a goose -> 201 Created; second force-spawn -> 409 Conflict.
    let (st, body) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-spawn",
        Some(&admin_cookie),
        Some(serde_json::json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{body}");
    let spawned: Value = serde_json::from_str(&body).unwrap();
    let rampage_id = spawned["rampage"]["id"].as_i64().unwrap();

    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-spawn",
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Seed a feeding + ammo item, then verify detail & arsenal endpoints.
    let settings = get_settings(&state.pool, GUILD_ID).await.unwrap();
    feed_goose(
        &state.pool,
        GUILD_ID,
        USER_A,
        Some(CHANNEL_ID),
        &settings,
        Utc::now(),
    )
    .await
    .unwrap();
    grant_ammo(
        &state.pool,
        GUILD_ID,
        USER_A,
        GooseAmmoType::StealthTomato,
        2,
        Some(rampage_id),
        72,
        Utc::now(),
    )
    .await
    .unwrap();

    // Cross-guild isolation: a rampage in OTHER_GUILD_ID returns 404 when queried via GUILD_ID.
    let other_settings = get_settings(&state.pool, OTHER_GUILD_ID).await.unwrap();
    let other_r = create_rampage(
        &state.pool,
        OTHER_GUILD_ID,
        "Baron Rupert the Suspicious",
        USER_C,
        GooseSpawnSource::AdminForce,
        None,
        &other_settings,
        Utc::now(),
        0.5,
    )
    .await
    .unwrap();
    let (st, _) = send_req(
        &app,
        Method::GET,
        &format!("/api/goose/history/{}", other_r.id),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Detail endpoint for our rampage succeeds with action log.
    let (st, body) = send_req(
        &app,
        Method::GET,
        &format!("/api/goose/history/{rampage_id}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let detail: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(detail["total_actions"], 1);
    assert_eq!(detail["actions"][0]["action_type"], "feed");

    // Arsenal endpoint returns member's items + lifetime Goose stats.
    let (st, body) = send_req(
        &app,
        Method::GET,
        &format!("/api/goose/arsenal/{USER_A}"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let arsenal: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(arsenal["items"].as_array().unwrap().len(), 1);
    assert_eq!(arsenal["items"][0]["ammo_type"], "stealth_tomato");
    assert_eq!(arsenal["stats"]["total_feedings"], 1);

    // Admin force-ends the active rampage -> 200 OK & active becomes null.
    let (st, body) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-end",
        Some(&admin_cookie),
        Some(serde_json::json!({ "post_gazette": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let ended: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        ended["gazette"]["champion"]["member_id"],
        USER_A.to_string()
    );

    let (st, body) = send_req(
        &app,
        Method::GET,
        "/api/goose/active",
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    let after: Value = serde_json::from_str(&body).unwrap();
    assert!(after["active"].is_null());
}

#[tokio::test]
async fn goose_hardening_recharge_dedup_scoping_atomic_settings_and_api_validation() {
    let state = test_state().await;
    let pool = state.pool.clone();
    let app = build_router(state.clone());

    // 1. Concurrent partial settings updates do not overwrite each other
    let (res_a, res_b) = tokio::join!(
        upsert_settings(
            &pool,
            GUILD_ID,
            &UpdateGooseSettings {
                enabled: Some(true),
                channel_id: None,
                spawn_chance: Some(0.12),
                base_duration_minutes: None,
                max_duration_minutes: None,
                feed_cooldown_seconds: None,
                action_interval_min_minutes: None,
                action_interval_max_minutes: None,
                ammo_expiry_hours: None,
                footprints_enabled: None,
                new_member_bonus_enabled: None,
            },
        ),
        upsert_settings(
            &pool,
            GUILD_ID,
            &UpdateGooseSettings {
                enabled: None,
                channel_id: None,
                spawn_chance: None,
                base_duration_minutes: None,
                max_duration_minutes: None,
                feed_cooldown_seconds: None,
                action_interval_min_minutes: None,
                action_interval_max_minutes: None,
                ammo_expiry_hours: None,
                footprints_enabled: Some(false),
                new_member_bonus_enabled: None,
            },
        ),
    );
    res_a.unwrap();
    res_b.unwrap();
    let merged = get_settings(&pool, GUILD_ID).await.unwrap();
    assert!((merged.spawn_chance - 0.12).abs() < 1e-6);
    assert!(!merged.footprints_enabled);

    // 2. Infinite activity recharge fix: same 5 users within 15m cannot double-recharge
    let t0 = Utc::now();
    let rampage = create_rampage(
        &pool,
        GUILD_ID,
        "Baron Rupert the Unreasonable",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CHANNEL_ID),
        &merged,
        t0,
        0.5,
    )
    .await
    .unwrap();

    for i in 1..=4u64 {
        assert!(
            !record_activity_and_check_recharge(&pool, GUILD_ID, 700 + i, &merged, t0)
                .await
                .unwrap()
                .recharged
        );
    }
    assert!(
        record_activity_and_check_recharge(&pool, GUILD_ID, 705, &merged, t0)
            .await
            .unwrap()
            .recharged
    );
    // Same 5 users chatting 2 minutes later MUST NOT re-trigger recharge
    for i in 1..=5u64 {
        assert!(
            !record_activity_and_check_recharge(
                &pool,
                GUILD_ID,
                700 + i,
                &merged,
                t0 + Duration::minutes(2),
            )
            .await
            .unwrap()
            .recharged
        );
    }
    // After 16 minutes of quiet (> 15m window), the same 5 users CAN trigger a fresh recharge
    let t_later = t0 + Duration::minutes(18);
    for i in 1..=4u64 {
        assert!(
            !record_activity_and_check_recharge(&pool, GUILD_ID, 700 + i, &merged, t_later)
                .await
                .unwrap()
                .recharged
        );
    }
    assert!(
        record_activity_and_check_recharge(&pool, GUILD_ID, 705, &merged, t_later)
            .await
            .unwrap()
            .recharged
    );

    // 3. New member bonus deduplicated per (rampage_id, member_id)
    assert!(
        apply_new_member_bonus(&pool, GUILD_ID, 999_001, &merged, t_later)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        apply_new_member_bonus(
            &pool,
            GUILD_ID,
            999_001,
            &merged,
            t_later + Duration::seconds(10),
        )
        .await
        .unwrap()
        .is_none()
    );

    // 4. Cross-guild force_clear_stuck_rampage does not touch another guild's rampage
    assert!(
        force_clear_stuck_rampage(&pool, OTHER_GUILD_ID, rampage.id, t_later)
            .await
            .unwrap()
            .is_none()
    );
    assert!(get_active_rampage(&pool, GUILD_ID).await.unwrap().is_some());

    // 5. Basil-Only non-offensive ammo pool only grants non-offensive ammo
    for _ in 0..10 {
        let (ammo, _, _) = db::goose::grant_random_ammo_from_pool(
            &pool,
            GUILD_ID,
            USER_B,
            &GooseAmmoType::NON_OFFENSIVE,
            Some(rampage.id),
            72,
            t_later,
        )
        .await
        .unwrap();
        assert!(!ammo.is_splat_offensive());
    }

    // 6. Malformed JSON on force-end & force-spawn returns 400 (never silently defaults!)
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-goose-hard", ADMIN_ID, true, true, true).await;
    let bad_end = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/goose/force-end")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{malformed-json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_end.status(), StatusCode::BAD_REQUEST);
    // Rampage MUST still be active after malformed force-end
    assert!(get_active_rampage(&pool, GUILD_ID).await.unwrap().is_some());

    // End cleanly, then verify malformed force-spawn -> 400 and offline channel_override -> 503
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-end",
        Some(&admin_cookie),
        Some(serde_json::json!({ "post_gazette": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let bad_spawn = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/goose/force-spawn")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{bad-json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_spawn.status(), StatusCode::BAD_REQUEST);

    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-spawn",
        Some(&admin_cookie),
        Some(serde_json::json!({ "channel_id": CHANNEL_ID.to_string() })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn goose_feed_button_guard_prechecks_candidates_cleanup_and_paused_spawn() {
    let state = test_state().await;
    let pool = state.pool.clone();
    let app = build_router(state.clone());
    let mut settings = get_settings(&pool, GUILD_ID).await.unwrap();
    settings.enabled = true;
    let t0 = Utc::now();

    // 1. Create rampage #1, verify feed_goose_for_rampage accepts matching ID and rejects stale IDs.
    let r1 = create_rampage(
        &pool,
        GUILD_ID,
        "Lady Tabitha the Chaotic",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CHANNEL_ID),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();

    let wrong = feed_goose_for_rampage(
        &pool,
        GUILD_ID,
        r1.id + 999,
        USER_A,
        Some(CHANNEL_ID),
        &settings,
        t0,
    )
    .await;
    assert!(matches!(wrong, Err(GooseError::NotFound(_))));

    // No cooldown before first feed.
    assert!(
        get_user_feed_cooldown_ready_unix(&pool, r1.id, USER_A, settings.feed_cooldown_seconds, t0)
            .await
            .unwrap()
            .is_none()
    );

    let ok = feed_goose_for_rampage(
        &pool,
        GUILD_ID,
        r1.id,
        USER_A,
        Some(CHANNEL_ID),
        &settings,
        t0,
    )
    .await
    .unwrap();
    assert_eq!(ok.rampage_id, r1.id);
    assert_eq!(ok.total_feedings, 1);

    // Cooldown pre-check returns Some(ready_unix) during cooldown and None once elapsed.
    assert!(
        get_user_feed_cooldown_ready_unix(
            &pool,
            r1.id,
            USER_A,
            settings.feed_cooldown_seconds,
            t0 + Duration::seconds(10),
        )
        .await
        .unwrap()
        .is_some()
    );
    assert!(
        get_user_feed_cooldown_ready_unix(
            &pool,
            r1.id,
            USER_A,
            settings.feed_cooldown_seconds,
            t0 + Duration::seconds(settings.feed_cooldown_seconds + 5),
        )
        .await
        .unwrap()
        .is_none()
    );

    // 2. Feeders are always merged into activity candidates even when another chatter exists,
    //    and clear_user_activity removes departed/banned members immediately.
    record_activity_and_check_recharge(&pool, GUILD_ID, USER_B, &settings, t0)
        .await
        .unwrap();
    let candidates = list_recent_activity_candidates(&pool, GUILD_ID, r1.id, t0)
        .await
        .unwrap();
    assert!(candidates.contains(&USER_A), "feeder should be included");
    assert!(candidates.contains(&USER_B), "chatter should be included");

    let cleared = clear_user_activity(&pool, GUILD_ID, USER_B).await.unwrap();
    assert_eq!(cleared, 1);
    let after_clear = list_recent_activity_candidates(&pool, GUILD_ID, r1.id, t0)
        .await
        .unwrap();
    assert!(after_clear.contains(&USER_A));
    assert!(!after_clear.contains(&USER_B));

    // Finalize r1 and spawn r2; stale button from r1 is atomically rejected against r2.
    finalize_rampage(&pool, GUILD_ID, "force_ended", t0 + Duration::minutes(5))
        .await
        .unwrap();
    let r2 = create_rampage(
        &pool,
        GUILD_ID,
        "Lord Mortimer the Flamboyant",
        USER_B,
        GooseSpawnSource::Basil,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::minutes(6),
        0.5,
    )
    .await
    .unwrap();
    let stale_against_r2 = feed_goose_for_rampage(
        &pool,
        GUILD_ID,
        r1.id,
        USER_C,
        Some(CHANNEL_ID),
        &settings,
        t0 + Duration::minutes(7),
    )
    .await;
    assert!(matches!(stale_against_r2, Err(GooseError::NotFound(_))));
    assert_ne!(r1.id, r2.id);

    finalize_rampage(&pool, GUILD_ID, "force_ended", t0 + Duration::minutes(8))
        .await
        .unwrap();

    // 3. Read-only ammo pre-check distinguishes missing, valid, and expired ammo cleanly.
    assert!(matches!(
        check_ammo_available(&pool, GUILD_ID, USER_C, GooseAmmoType::SplatGrenade, t0).await,
        Err(GooseError::NoAmmo(_))
    ));
    grant_ammo(
        &pool,
        GUILD_ID,
        USER_C,
        GooseAmmoType::SplatGrenade,
        1,
        None,
        24,
        t0,
    )
    .await
    .unwrap();
    assert!(
        check_ammo_available(&pool, GUILD_ID, USER_C, GooseAmmoType::SplatGrenade, t0)
            .await
            .is_ok()
    );
    assert!(matches!(
        check_ammo_available(
            &pool,
            GUILD_ID,
            USER_C,
            GooseAmmoType::SplatGrenade,
            t0 + Duration::hours(25),
        )
        .await,
        Err(GooseError::AmmoExpired(_))
    ));

    // 4. Force-spawn via API is blocked while Goose Chaos Events are paused (`enabled = false`).
    let admin_cookie =
        create_signed_session_cookie(&state, "admin-goose-paused", ADMIN_ID, true, true, true)
            .await;
    let (st, body) = send_req(
        &app,
        Method::PUT,
        "/api/goose/settings",
        Some(&admin_cookie),
        Some(serde_json::json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    let (st, body) = send_req(
        &app,
        Method::POST,
        "/api/goose/force-spawn",
        Some(&admin_cookie),
        Some(serde_json::json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(get_active_rampage(&pool, GUILD_ID).await.unwrap().is_none());
}
