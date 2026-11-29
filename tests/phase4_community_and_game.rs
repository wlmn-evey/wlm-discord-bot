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

fn build_local_admin_state(pool: sqlx::SqlitePool) -> AppState {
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
    let sender = 2001u64;
    let recipient = 2002u64;

    db::tomato::add_to_inventory(&pool, sender, "Spicy Tomato", 3)
        .await
        .unwrap();
    db::tomato::add_to_inventory(&pool, sender, ITEM_TOMATO_UMBRELLA, 2)
        .await
        .unwrap();
    db::tomato::add_to_inventory(&pool, recipient, ITEM_TOMATO_UMBRELLA, 2)
        .await
        .unwrap();

    // Transfer 2 Spicy Tomatoes cleanly
    let ok = db::tomato::transfer_item(&pool, sender, recipient, "Spicy Tomato", 2, None)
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
    let oob = db::tomato::transfer_item(&pool, sender, recipient, "Spicy Tomato", 5, None)
        .await
        .unwrap();
    assert_eq!(
        oob,
        ItemTransferResult::InsufficientItems { sender_owned: 1 }
    );

    // Umbrella cap (max 3) rejects sending 2 umbrellas to recipient holding 2
    let capped =
        db::tomato::transfer_item(&pool, sender, recipient, ITEM_TOMATO_UMBRELLA, 2, Some(3))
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
    let ok_umb =
        db::tomato::transfer_item(&pool, sender, recipient, ITEM_TOMATO_UMBRELLA, 1, Some(3))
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

    // Record perfect catches with different reaction times (lower ms is better!)
    db::tomato::record_perfect_catch(&pool, 9001, 3001, "Regular Tomato", 950)
        .await
        .unwrap();
    db::tomato::record_perfect_catch(&pool, 9001, 3002, "Spicy Tomato", 320)
        .await
        .unwrap();
    // Unranked player (no perfect catch)
    db::tomato::claim_starter_tomatoes(&pool, 3003)
        .await
        .unwrap();

    let count = db::tomato::count_leaderboard_players(&pool, TomatoStatField::FastestReflex)
        .await
        .unwrap();
    assert_eq!(count, 2);

    let board = db::tomato::get_leaderboard_page(&pool, TomatoStatField::FastestReflex, 10, 0)
        .await
        .unwrap();
    assert_eq!(board.len(), 2);
    assert_eq!(board[0].user_id, 3002);
    assert_eq!(board[0].fastest_dodge_ms, Some(320));
    assert_eq!(board[1].user_id, 3001);

    assert_eq!(
        db::tomato::get_user_rank(&pool, 3002, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        db::tomato::get_user_rank(&pool, 3001, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        Some(2)
    );
    assert_eq!(
        db::tomato::get_user_rank(&pool, 3003, TomatoStatField::FastestReflex)
            .await
            .unwrap(),
        None
    );

    // DuelsWon leaderboard
    db::tomato::increment_stat(&pool, 3001, TomatoStatField::DuelsWon, 4)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, 3002, TomatoStatField::DuelsWon, 1)
        .await
        .unwrap();
    let duel_board = db::tomato::get_leaderboard_page(&pool, TomatoStatField::DuelsWon, 10, 0)
        .await
        .unwrap();
    assert_eq!(duel_board[0].user_id, 3001);
    assert_eq!(duel_board[0].duels_won, 4);

    // Activity snapshots expose updated_at
    db::activity::increment_message_count(&pool, 3001)
        .await
        .unwrap();
    let snaps = db::activity::get_all_activity_snapshots(&pool)
        .await
        .unwrap();
    let s = snaps.get(&3001).expect("activity snapshot");
    assert_eq!(s.message_count, 1);
    assert!(s.updated_at.is_some());
    assert_eq!(format_with_commas(1_250_000), "1,250,000");
}
