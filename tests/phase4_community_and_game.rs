mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::levels::format_with_commas;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::settings::SamExclusionTarget;
use wlm_discord_bot::db::tomato::{ITEM_TOMATO_UMBRELLA, ItemTransferResult, TomatoStatField};
use wlm_discord_bot::state::AppState;

use common::test_pool;

fn build_local_admin_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".to_string(), "1501306370723414068".to_string());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".to_string(),
        "true".to_string(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

#[tokio::test]
async fn migration_0009_xp_exclusions_level_settings_and_celebration_channel() {
    let pool = test_pool().await;
    let gid = 1501306370723414068u64;

    // XP exclusions add/remove preserve independent sets
    let added_ch =
        db::settings::mutate_xp_exclusion(&pool, gid, SamExclusionTarget::Channel, 555_001, true)
            .await
            .expect("add xp channel");
    assert!(added_ch.changed);
    assert_eq!(added_ch.channels, vec![555_001]);

    let added_cat =
        db::settings::mutate_xp_exclusion(&pool, gid, SamExclusionTarget::Category, 777_001, true)
            .await
            .expect("add xp category");
    assert!(added_cat.changed);
    assert_eq!(added_cat.channels, vec![555_001]);
    assert_eq!(added_cat.categories, vec![777_001]);

    let removed_ch =
        db::settings::mutate_xp_exclusion(&pool, gid, SamExclusionTarget::Channel, 555_001, false)
            .await
            .expect("remove xp channel");
    assert!(removed_ch.changed);
    assert!(removed_ch.channels.is_empty());
    assert_eq!(removed_ch.categories, vec![777_001]);

    // Level-up settings update preserves XP exclusions
    let updated_lvl = db::settings::update_level_up_settings(&pool, gid, false, Some(888_002))
        .await
        .expect("update level settings");
    assert!(!updated_lvl.level_up_announcements);
    assert_eq!(updated_lvl.level_up_channel_id, Some(888_002));
    assert!(updated_lvl.excluded_xp_categories().contains(&777_001));

    // Config API round-trip for welcome_celebration_channel_id and xp_excluded_*
    let state = build_local_admin_state(pool);
    let app = api::build_router(state);
    let req = Request::builder()
        .method(Method::PUT)
        .uri("/api/config")
        .header("x-requested-with", "fetch")
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{
                "welcome_graduation_threshold": 45,
                "welcome_celebration_channel_id": "222333444555666777",
                "pronoun_regex": "\\(([^)]+)\\)",
                "level_up_announcements": true,
                "xp_excluded_channel_ids": ["999111222333444555"]
            }"#,
        ))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body = axum::body::to_bytes(res.into_body(), 1 << 20)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["welcome_celebration_channel_id"], "222333444555666777");
    assert_eq!(
        json["xp_excluded_channel_ids"],
        serde_json::json!(["999111222333444555"])
    );
}

#[tokio::test]
async fn level_role_rewards_crud_range_and_xp_rank_gaps() {
    let pool = test_pool().await;
    let gid = 1501306370723414068u64;

    db::levels::upsert_level_role_reward(&pool, gid, 5, 111_005, 100)
        .await
        .expect("upsert lv5");
    db::levels::upsert_level_role_reward(&pool, gid, 10, 111_010, 250)
        .await
        .expect("upsert lv10");
    db::levels::upsert_level_role_reward(&pool, gid, 15, 111_015, 0)
        .await
        .expect("upsert lv15");

    let all = db::levels::list_level_role_rewards(&pool, gid)
        .await
        .expect("list rewards");
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].level, 5);
    assert_eq!(all[1].bonus_coins, 250);

    // Leveling from 4 -> 10 crosses both Lv 5 and Lv 10 (not Lv 15)
    let crossed = db::levels::get_level_rewards_in_range(&pool, gid, 4, 10)
        .await
        .expect("range rewards");
    assert_eq!(crossed.len(), 2);
    assert_eq!(crossed[0].role_id, 111_005);
    assert_eq!(crossed[1].role_id, 111_010);

    assert!(
        db::levels::delete_level_role_reward(&pool, gid, 10)
            .await
            .expect("delete lv10")
    );
    assert!(
        !db::levels::delete_level_role_reward(&pool, gid, 10)
            .await
            .expect("delete missing")
    );

    // XP rank gap computation
    db::levels::set_user_xp(&pool, 101, gid, 5_000)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, 102, gid, 3_200)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, 103, gid, 3_000)
        .await
        .unwrap();

    assert_eq!(
        db::levels::get_xp_gap_to_next_rank(&pool, 101, gid)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        db::levels::get_xp_gap_to_next_rank(&pool, 102, gid)
            .await
            .unwrap(),
        Some((1, 1_800))
    );
    assert_eq!(
        db::levels::get_xp_gap_to_next_rank(&pool, 103, gid)
            .await
            .unwrap(),
        Some((2, 200))
    );
}

#[tokio::test]
async fn tomato_item_gifting_enforces_inventory_and_umbrella_cap() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let sender = 2001u64;
    let recipient = 2002u64;

    db::tomato::add_to_inventory(&pool, scope, sender, "Spicy Tomato", 3)
        .await
        .unwrap();
    db::tomato::add_to_inventory(&pool, scope, sender, ITEM_TOMATO_UMBRELLA, 2)
        .await
        .unwrap();
    db::tomato::add_to_inventory(&pool, scope, recipient, ITEM_TOMATO_UMBRELLA, 2)
        .await
        .unwrap();

    // Transfer 2 Spicy Tomatoes cleanly
    let ok = db::tomato::transfer_item(&pool, scope, sender, recipient, "Spicy Tomato", 2, None)
        .await
        .unwrap();
    assert_eq!(
        ok,
        ItemTransferResult::Transferred {
            sender_remaining: 1,
            recipient_quantity: 2,
        }
    );

    // Overdraft rejected cleanly
    let oob = db::tomato::transfer_item(&pool, scope, sender, recipient, "Spicy Tomato", 5, None)
        .await
        .unwrap();
    assert_eq!(
        oob,
        ItemTransferResult::InsufficientItems { sender_owned: 1 }
    );

    // Umbrella cap (max 3) rejects sending 2 umbrellas to recipient holding 2
    let capped = db::tomato::transfer_item(
        &pool,
        scope,
        sender,
        recipient,
        ITEM_TOMATO_UMBRELLA,
        2,
        Some(3),
    )
    .await
    .unwrap();
    assert_eq!(
        capped,
        ItemTransferResult::RecipientCapReached {
            recipient_owned: 2,
            max_owned: 3,
        }
    );

    // Sending 1 umbrella succeeds (2 + 1 == 3)
    let ok_umb = db::tomato::transfer_item(
        &pool,
        scope,
        sender,
        recipient,
        ITEM_TOMATO_UMBRELLA,
        1,
        Some(3),
    )
    .await
    .unwrap();
    assert_eq!(
        ok_umb,
        ItemTransferResult::Transferred {
            sender_remaining: 1,
            recipient_quantity: 3,
        }
    );
}

#[tokio::test]
async fn tomato_fastest_reflex_and_duel_wins_leaderboards() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = "guild:100";

    // Record perfect catches with different reaction times (lower ms is better!)
    db::tomato::record_perfect_catch(&pool, scope, 9001, 3001, "Regular Tomato", 950)
        .await
        .unwrap();
    db::tomato::record_perfect_catch(&pool, scope, 9001, 3002, "Spicy Tomato", 320)
        .await
        .unwrap();
    // Unranked player (no perfect catch)
    db::tomato::claim_starter_tomatoes(&pool, scope, 3003)
        .await
        .unwrap();

    let count = db::tomato::count_leaderboard_players(&pool, scope, TomatoStatField::FastestReflex)
        .await
        .unwrap();
    assert_eq!(count, 2);

    let board =
        db::tomato::get_leaderboard_page(&pool, scope, TomatoStatField::FastestReflex, 10, 0)
            .await
            .unwrap();
    assert_eq!(board.len(), 2);
    assert_eq!(board[0].user_id, 3002);
    assert_eq!(board[0].fastest_dodge_ms, Some(320));
    assert_eq!(board[1].user_id, 3001);

    assert_eq!(
        db::tomato::get_user_rank(&pool, scope, 3002, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        db::tomato::get_user_rank(&pool, scope, 3001, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        Some(2)
    );
    assert_eq!(
        db::tomato::get_user_rank(&pool, scope, 3003, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        None
    );

    // DuelsWon leaderboard
    db::tomato::increment_stat(&pool, scope, 3001, TomatoStatField::DuelsWon, 4)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, scope, 3002, TomatoStatField::DuelsWon, 1)
        .await
        .unwrap();
    let duel_board =
        db::tomato::get_leaderboard_page(&pool, scope, TomatoStatField::DuelsWon, 10, 0)
            .await
            .unwrap();
    assert_eq!(duel_board[0].user_id, 3001);
    assert_eq!(duel_board[0].duels_won, 4);

    // Activity snapshots expose updated_at
    db::activity::increment_message_count(&pool, guild_id, 3001)
        .await
        .unwrap();
    let snaps = db::activity::get_all_activity_snapshots(&pool, guild_id)
        .await
        .unwrap();
    let s = snaps.get(&3001).expect("activity snapshot");
    assert_eq!(s.message_count, 1);
    assert!(s.updated_at.is_some());
    assert_eq!(format_with_commas(1_250_000), "1,250,000");
}

#[tokio::test]
async fn levels_and_welcome_wagon_hardening_guards() {
    let pool = test_pool().await;
    let gid = 1501306370723414068u64;
    let uid = 91_001u64;

    // 1. Level milestone bonus_coins can only be claimed once per (guild_id, user_id, level)
    let first = db::levels::claim_level_bonus_coins(&pool, gid, uid, 5, 250)
        .await
        .unwrap();
    assert!(first);
    let second = db::levels::claim_level_bonus_coins(&pool, gid, uid, 5, 250)
        .await
        .unwrap();
    assert!(!second);
    let stats = db::tomato::get_stats(&pool, &format!("guild:{gid}"), uid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.coins, 250);

    // 2. Non-positive xp_gain returns awarded: false and does not mutate XP
    let neg = db::levels::award_message_xp(&pool, uid, gid, 0, chrono::Utc::now())
        .await
        .unwrap();
    assert!(!neg.awarded);
    let neg2 = db::levels::award_message_xp(&pool, uid, gid, -10, chrono::Utc::now())
        .await
        .unwrap();
    assert!(!neg2.awarded);

    // 3. Leaderboard clamping & extreme level curve bounds never panic/overflow
    let lb = db::levels::get_xp_leaderboard(&pool, gid, -5, -100)
        .await
        .unwrap();
    assert!(lb.is_empty());
    let _ = db::levels::cumulative_xp_for_level(i64::MAX);
    let _ = db::levels::xp_needed_for_next_level(i64::MAX);

    // 4. Welcome Wagon offline graduate/ungraduate reject unverified queueing (503)
    //    and graduation history respects ModLogsQuery filters
    let mut state = build_local_admin_state(pool.clone());
    state.config.welcome_wagon_role_id = Some(999_888_777_666_555_443);
    state.config.welcome_new_in_town_role_id = Some(999_888_777_666_555_444);
    let app = api::build_router(state);

    let grad_offline = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/welcome-wagon/graduate/123456789012345678")
                .header("x-requested-with", "fetch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"reason":"offline test"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(grad_offline.status(), StatusCode::SERVICE_UNAVAILABLE);

    let ungrad_offline = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/welcome-wagon/ungraduate/123456789012345678")
                .header("x-requested-with", "fetch")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"reason":"offline test"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ungrad_offline.status(), StatusCode::SERVICE_UNAVAILABLE);

    db::moderation::record_action(
        &pool,
        gid,
        "graduate",
        Some(uid),
        None,
        555,
        "Alpha graduation milestone",
    )
    .await
    .unwrap();
    db::moderation::record_action(
        &pool,
        gid,
        "graduate",
        Some(uid + 1),
        None,
        555,
        "Beta graduation milestone",
    )
    .await
    .unwrap();

    let hist_resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/welcome-wagon/history?q=Alpha")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hist_resp.status(), StatusCode::OK);
    let hist_bytes = axum::body::to_bytes(hist_resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let hist_json: serde_json::Value = serde_json::from_slice(&hist_bytes).unwrap();
    assert_eq!(hist_json["total_count"], 1);
    assert_eq!(hist_json["logs"].as_array().unwrap().len(), 1);
}
