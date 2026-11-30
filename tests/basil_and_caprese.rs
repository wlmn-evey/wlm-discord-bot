use chrono::Utc;
use wlm_discord_bot::bot::all_commands;
use wlm_discord_bot::db;
use wlm_discord_bot::db::tomato::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_SENDER_COINS, BASIL_TARGET_COINS,
    BasilGarnishResult, CAPRESE_CHEF_COINS, CAPRESE_SALAD_COINS, ITEM_FRESH_BASIL, TomatoPlayMode,
    TomatoStatField,
};

async fn test_pool() -> sqlx::SqlitePool {
    db::init_pool("sqlite::memory:")
        .await
        .expect("init sqlite memory pool")
}

#[tokio::test]
async fn play_modes_basil_only_and_activity_drops_work() {
    let pool = test_pool().await;
    let uid = 51_001;

    let m = db::tomato::set_play_mode(&pool, uid, TomatoPlayMode::BasilOnly)
        .await
        .unwrap();
    assert_eq!(m, TomatoPlayMode::BasilOnly);

    let stats = db::tomato::get_stats(&pool, uid).await.unwrap().unwrap();
    assert_eq!(stats.play_mode(), TomatoPlayMode::BasilOnly);
    assert!(stats.basil_only);
    assert!(!stats.opted_out);

    // Basil-only users still earn activity message milestones and report `basil_only = true`.
    let prog = db::tomato::record_activity_message(&pool, uid, 1)
        .await
        .unwrap();
    assert!(prog.basil_only);
    assert_eq!(prog.message_count, 1);

    // Opting out pauses activity tracking and clears basil_only.
    db::tomato::set_play_mode(&pool, uid, TomatoPlayMode::OptedOut)
        .await
        .unwrap();
    let paused = db::tomato::record_activity_message(&pool, uid, 1)
        .await
        .unwrap();
    assert!(!paused.reached_milestone);
    assert_eq!(paused.message_count, 1);

    // `toggle_opt_out` returns cleanly to Full mode.
    let still_out = db::tomato::toggle_opt_out(&pool, uid).await.unwrap();
    assert!(!still_out);
    let restored = db::tomato::get_stats(&pool, uid).await.unwrap().unwrap();
    assert_eq!(restored.play_mode(), TomatoPlayMode::Full);
}

#[tokio::test]
async fn basil_garnish_buff_stacking_and_consumption_on_hit_and_dodge() {
    let pool = test_pool().await;
    let alice = 52_001;
    let bob = 52_002;

    // Starter pack grants 2 Fresh Basil; daily claim grants +1 Fresh Basil (= 3 total).
    assert!(
        db::tomato::claim_starter_tomatoes(&pool, alice)
            .await
            .unwrap()
    );
    db::tomato::process_daily_claim(&pool, alice, 100, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        db::tomato::get_item_quantity(&pool, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        3
    );

    // Self-garnish is rejected without consuming basil.
    assert_eq!(
        db::tomato::record_basil_garnish(&pool, alice, alice)
            .await
            .unwrap(),
        BasilGarnishResult::NoBasil
    );
    assert_eq!(
        db::tomato::get_item_quantity(&pool, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        3
    );

    // Garnish Bob 3 times -> charges climb 1..=3, 4th with extra basil stays capped at 3.
    db::tomato::add_to_inventory(&pool, alice, ITEM_FRESH_BASIL, 1)
        .await
        .unwrap();
    for expected_charges in 1..=BASIL_BUFF_MAX_CHARGES {
        let res = db::tomato::record_basil_garnish(&pool, alice, bob)
            .await
            .unwrap();
        assert!(matches!(
            res,
            BasilGarnishResult::Garnished {
                target_buff_charges,
                buff_capped: false,
                target_coins_added,
                sender_coins_added,
                ..
            } if target_buff_charges == expected_charges
                && target_coins_added == BASIL_TARGET_COINS
                && sender_coins_added == BASIL_SENDER_COINS
        ));
    }
    let capped = db::tomato::record_basil_garnish(&pool, alice, bob)
        .await
        .unwrap();
    assert!(matches!(
        capped,
        BasilGarnishResult::Garnished {
            sender_remaining: 0,
            target_buff_charges: BASIL_BUFF_MAX_CHARGES,
            buff_capped: true,
            ..
        }
    ));
    // Now Alice is out of Fresh Basil.
    assert_eq!(
        db::tomato::record_basil_garnish(&pool, alice, bob)
            .await
            .unwrap(),
        BasilGarnishResult::NoBasil
    );

    // Bob uses 1 charge on a landed throw (+10c bonus -> 15 + 10 = 25c)
    let hit = db::tomato::record_throw_hit(&pool, bob, alice, 15, true)
        .await
        .unwrap();
    assert_eq!(hit.basil_bonus_coins, BASIL_BUFF_BONUS_COINS);
    assert_eq!(hit.total_coins_earned, 15 + BASIL_BUFF_BONUS_COINS);

    // Bob uses 1 charge on a dodge (+10c bonus -> 10 + 10 = 20c)
    let dodge = db::tomato::record_throw_dodge(&pool, alice, bob, 10)
        .await
        .unwrap();
    assert_eq!(dodge.basil_bonus_coins, BASIL_BUFF_BONUS_COINS);
    assert_eq!(dodge.total_coins_earned, 10 + BASIL_BUFF_BONUS_COINS);

    let bob_stats = db::tomato::get_stats(&pool, bob).await.unwrap().unwrap();
    assert_eq!(bob_stats.basil_buff_charges, 1);
    assert_eq!(bob_stats.basil_received, 4);

    let alice_stats = db::tomato::get_stats(&pool, alice).await.unwrap().unwrap();
    assert_eq!(alice_stats.basil_given, 4);
}

#[tokio::test]
async fn caprese_combo_rush_payouts_and_leaderboards_work() {
    let pool = test_pool().await;
    let alice = 53_001;
    let bob = 53_002;
    let sam = 53_003;

    // Give Alice 1 Fresh Basil Buff charge so Kitchen Rush consumes it for +10c!
    db::tomato::add_to_inventory(&pool, sam, ITEM_FRESH_BASIL, 1)
        .await
        .unwrap();
    db::tomato::record_basil_garnish(&pool, sam, alice)
        .await
        .unwrap();

    // Splat-to-Caprese Combo: Alice + Sam + duplicate Alice (and target Bob excluded from chefs)
    let combo = db::tomato::record_caprese_combo(&pool, &[alice, sam, alice, bob], bob)
        .await
        .unwrap();
    assert_eq!(combo.chef_ids, vec![alice, sam]);
    assert_eq!(combo.chef_coins_each, CAPRESE_CHEF_COINS);
    assert_eq!(combo.salad_coins, CAPRESE_SALAD_COINS);

    let bob_after_combo = db::tomato::get_stats(&pool, bob).await.unwrap().unwrap();
    assert_eq!(bob_after_combo.coins, CAPRESE_SALAD_COINS);
    assert_eq!(bob_after_combo.caprese_plated, 0);

    // Kitchen Rush with 0 plates pays nothing.
    let zero_rush = db::tomato::record_caprese_rush_payouts(&pool, &[(alice, 1)], 0, Some(alice))
        .await
        .unwrap();
    assert!(zero_rush.is_empty());

    // Solo Kitchen Rush with 3 plates pays base coins but does NOT award co-op MVP Fresh Basil.
    let solo_rush = db::tomato::record_caprese_rush_payouts(&pool, &[(bob, 3)], 3, Some(bob))
        .await
        .unwrap();
    assert_eq!(solo_rush.len(), 1);
    assert_eq!(solo_rush[0].base_coins, 24);
    assert_eq!(solo_rush[0].teamwork_coins, 0);
    assert!(!solo_rush[0].got_mvp_basil);

    // Team Kitchen Rush with 4 plates across 2 chefs (+ 0-plate freeloader ignored + dup deduped):
    // Alice helped on 4 plates -> 32c + 10c teamwork + 10c Basil Buff + MVP Fresh Basil!
    // Sam helped on 2 plates -> 16c + 10c teamwork!
    let rush = db::tomato::record_caprese_rush_payouts(
        &pool,
        &[(alice, 4), (alice, 2), (sam, 2), (99_999, 0)],
        4,
        Some(alice),
    )
    .await
    .unwrap();
    assert_eq!(rush.len(), 2);
    assert_eq!(rush[0].user_id, alice);
    assert_eq!(rush[0].base_coins, 32);
    assert_eq!(rush[0].teamwork_coins, 10);
    assert_eq!(rush[0].basil_bonus_coins, BASIL_BUFF_BONUS_COINS);
    assert_eq!(rush[0].total_coins, 32 + 10 + BASIL_BUFF_BONUS_COINS);
    assert!(rush[0].got_mvp_basil);

    assert_eq!(rush[1].user_id, sam);
    assert_eq!(rush[1].base_coins, 16);
    assert_eq!(rush[1].basil_bonus_coins, 0);
    assert_eq!(rush[1].total_coins, 16 + 10);
    assert!(!rush[1].got_mvp_basil);

    assert_eq!(
        db::tomato::get_item_quantity(&pool, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        1
    );

    // Leaderboards for CapresePlated & BasilGiven rank properly (alice: 5, bob: 3, sam: 3)
    let cap_board = db::tomato::get_leaderboard_page(&pool, TomatoStatField::CapresePlated, 10, 0)
        .await
        .unwrap();
    assert_eq!(cap_board.len(), 3);
    assert_eq!(cap_board[0].user_id, alice as i64);
    assert_eq!(cap_board[0].caprese_plated, 5); // 1 combo + 4 rush
    assert_eq!(cap_board[1].user_id, bob as i64);
    assert_eq!(cap_board[1].caprese_plated, 3); // 3 solo rush
    assert_eq!(cap_board[2].user_id, sam as i64);
    assert_eq!(cap_board[2].caprese_plated, 3); // 1 combo + 2 rush

    assert_eq!(
        db::tomato::get_user_rank(&pool, sam, TomatoStatField::BasilGiven)
            .await
            .unwrap(),
        Some(1)
    );
}

#[test]
fn command_registry_includes_basil_and_caprese_within_discord_limits() {
    let cmds = all_commands();
    let names: Vec<&str> = cmds.iter().map(|c| &*c.name).collect();
    assert!(names.contains(&"basil"), "missing /basil command");
    assert!(names.contains(&"caprese"), "missing /caprese command");
    assert!(names.contains(&"tomato-optout"));
    assert!(cmds.len() <= 100);
}
