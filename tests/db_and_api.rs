use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::sam::UpsertSamReport;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::tomato::{DailyClaimResult, LootboxPurchaseResult, TomatoStatField};
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::AppState;

async fn test_pool() -> sqlx::SqlitePool {
    db::init_pool("sqlite::memory:")
        .await
        .expect("in-memory sqlite pool should initialize")
}

#[tokio::test]
async fn activity_counter_persists_increments() {
    let pool = test_pool().await;

    assert_eq!(db::activity::get_message_count(&pool, 42).await.unwrap(), 0);
    assert_eq!(
        db::activity::increment_message_count(&pool, 42)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        db::activity::increment_message_count(&pool, 42)
            .await
            .unwrap(),
        2
    );
    assert_eq!(db::activity::get_message_count(&pool, 42).await.unwrap(), 2);

    let all = db::activity::get_all_message_counts(&pool).await.unwrap();
    assert_eq!(all.get(&42), Some(&2));
}

#[tokio::test]
async fn graduation_queue_enqueues_deduplicates_and_drains() {
    let pool = test_pool().await;

    assert!(
        db::graduations::enqueue_graduation(&pool, 1001)
            .await
            .unwrap()
    );
    assert!(
        !db::graduations::enqueue_graduation(&pool, 1001)
            .await
            .unwrap()
    );
    assert!(
        db::graduations::enqueue_graduation(&pool, 1002)
            .await
            .unwrap()
    );

    let drained = db::graduations::drain_graduation_queue(&pool)
        .await
        .unwrap();
    assert_eq!(drained, vec![1001, 1002]);

    let drained_again = db::graduations::drain_graduation_queue(&pool)
        .await
        .unwrap();
    assert!(drained_again.is_empty());
}

#[tokio::test]
async fn tomato_starter_daily_lootbox_and_inventory_are_atomic_and_persistent() {
    let pool = test_pool().await;
    let uid = 777;

    // Starter pack can only be claimed once
    assert!(
        db::tomato::claim_starter_tomatoes(&pool, uid)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::claim_starter_tomatoes(&pool, uid)
            .await
            .unwrap()
    );

    let stats = db::tomato::get_or_create_stats(&pool, uid).await.unwrap();
    assert!(stats.claimed_starter);

    let inv = db::tomato::get_inventory(&pool, uid).await.unwrap();
    assert_eq!(inv.len(), 1);
    assert_eq!(inv[0].item_name, "Regular Tomato");
    assert_eq!(inv[0].quantity, 5);

    // Daily claim grants coins and enforces 22-hour cooldown
    let now = Utc::now();
    assert_eq!(
        db::tomato::process_daily_claim(&pool, uid, 120, now)
            .await
            .unwrap(),
        DailyClaimResult::Claimed {
            reward: 120,
            new_balance: 120
        }
    );

    let cooldown = db::tomato::process_daily_claim(&pool, uid, 120, now + Duration::hours(2))
        .await
        .unwrap();
    assert!(matches!(
        cooldown,
        DailyClaimResult::OnCooldown { hours: 20, .. }
    ));

    // Lootbox purchase deducts atomically and prevents overdraft
    assert_eq!(
        db::tomato::purchase_lootbox(&pool, uid, 100, "Golden Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::Purchased { new_balance: 20 }
    );
    assert_eq!(
        db::tomato::purchase_lootbox(&pool, uid, 100, "Rotten Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::InsufficientFunds {
            current_balance: 20
        }
    );

    // Verify stats & inventory removal
    assert!(
        db::tomato::remove_from_inventory(&pool, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::remove_from_inventory(&pool, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );

    db::tomato::increment_stat(&pool, uid, TomatoStatField::TomatoesThrown, 3)
        .await
        .unwrap();
    let board = db::tomato::get_leaderboard(&pool, TomatoStatField::TomatoesThrown, 10)
        .await
        .unwrap();
    assert_eq!(board.len(), 1);
    assert_eq!(board[0].tomatoes_thrown, 3);
}

#[tokio::test]
async fn tomato_activity_milestones_persist_in_database() {
    let pool = test_pool().await;
    let uid = 888;

    let first = db::tomato::record_activity_message(&pool, uid, 2)
        .await
        .unwrap();
    assert_eq!(first.message_count, 1);
    assert!(!first.reached_milestone);

    let second = db::tomato::record_activity_message(&pool, uid, 2)
        .await
        .unwrap();
    assert_eq!(second.message_count, 2);
    assert!(!second.reached_milestone);

    let third = db::tomato::record_activity_message(&pool, uid, 5)
        .await
        .unwrap();
    assert_eq!(third.message_count, 3);
    assert!(third.reached_milestone);

    let stats = db::tomato::get_or_create_stats(&pool, uid).await.unwrap();
    assert_eq!(stats.next_milestone, Some(8));
}

#[tokio::test]
async fn warnings_sam_reports_and_guild_settings_persist() {
    let pool = test_pool().await;
    let guild_id = 100;
    let channel_id = 200;

    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "heated debate",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    db::warnings::add_channel_warning(
        &pool,
        guild_id,
        channel_id,
        300,
        "tos violation",
        FlagType::Red,
    )
    .await
    .unwrap();

    let count = db::warnings::count_channel_warnings_since(
        &pool,
        guild_id,
        channel_id,
        Utc::now() - Duration::days(14),
    )
    .await
    .unwrap();
    assert_eq!(count, 2);
    assert_eq!(
        db::warnings::count_active_flags(&pool, guild_id)
            .await
            .unwrap(),
        2
    );

    db::sam::upsert_report(
        &pool,
        &UpsertSamReport {
            channel_id,
            guild_id,
            channel_name: "general-chat".into(),
            category_name: "Community".into(),
            has_topic: true,
            has_pinned_messages: true,
            naming_convention_ok: true,
            permissions_ok: true,
            last_message_at: Some(Utc::now().to_rfc3339()),
            message_count_14d: 85,
            is_underutilized: false,
            moderation_actions_14d: 2,
            health_score: 80,
            updated_at: Utc::now().to_rfc3339(),
        },
    )
    .await
    .unwrap();

    let reports = db::sam::list_reports(&pool, guild_id).await.unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].health_score, 80);

    let updated = db::settings::upsert_guild_settings(
        &pool,
        guild_id,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(75),
            welcome_wagon_report_channel_id: Some(999),
            pronoun_regex: Some(r"\(.+/.+\)".into()),
            gsheet_spreadsheet_id: None,
            gsheet_worksheet_name: Some("Channel Scores".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.welcome_graduation_threshold, Some(75));
}

#[tokio::test]
async fn api_status_reports_missing_config_gracefully() {
    let pool = test_pool().await;
    let config = AppConfig::from_map(&HashMap::new());
    let missing = config.validate();
    let state = AppState::new(pool, config, missing.clone(), CancellationToken::new());
    let router = api::build_router(state);

    let response = router
        .oneshot(
            Request::builder()
                .uri("/api/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["logged_in"], false);
    assert_eq!(
        json["missing_config"].as_array().unwrap().len(),
        missing.len()
    );
}

#[tokio::test]
async fn protected_routes_reject_unauthenticated_requests_and_accept_local_dev_bypass() {
    let pool = test_pool().await;

    // 1. Default config enforces authentication -> 401 Unauthorized
    let strict_config = AppConfig::from_map(&HashMap::new());
    let strict_state = AppState::new(
        pool.clone(),
        strict_config,
        vec![],
        CancellationToken::new(),
    );
    let strict_router = api::build_router(strict_state);

    for path in [
        "/api/overview",
        "/api/sam/reports",
        "/api/config",
        "/api/auth/me",
    ] {
        let resp = strict_router
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "expected 401 on {path}"
        );
    }

    // 2. Explicit local dev bypass on 127.0.0.1 allows config GET & PUT + SAM + overview
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), "111222333".into());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
        "true".into(),
    );
    let local_config = AppConfig::from_map(&env);
    let local_state = AppState::new(pool, local_config, vec![], CancellationToken::new());
    let local_router = api::build_router(local_state);

    let overview = local_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(overview.status(), StatusCode::OK);

    let put_cfg = local_router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 60,
                        "welcome_wagon_report_channel_id": "555666777",
                        "pronoun_regex": r"\(.+/.+\)",
                        "gsheet_spreadsheet_id": "sheet-abc",
                        "gsheet_worksheet_name": "Scores"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_cfg.status(), StatusCode::OK);
    let cfg_body = put_cfg.into_body().collect().await.unwrap().to_bytes();
    let cfg_json: serde_json::Value = serde_json::from_slice(&cfg_body).unwrap();
    assert_eq!(cfg_json["welcome_graduation_threshold"], 60);
    assert_eq!(cfg_json["welcome_wagon_report_channel_id"], "555666777");

    // 3. Bypass is NEVER honored when bound to 0.0.0.0
    env.insert("API_BIND_ADDR".into(), "0.0.0.0:8080".into());
    let public_config = AppConfig::from_map(&env);
    let public_pool = test_pool().await;
    let public_state = AppState::new(public_pool, public_config, vec![], CancellationToken::new());
    let public_router = api::build_router(public_state);

    let public_resp = public_router
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(public_resp.status(), StatusCode::UNAUTHORIZED);
}
