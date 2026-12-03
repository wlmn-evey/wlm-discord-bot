mod common;

use chrono::{Duration, Utc};

use wlm_discord_bot::db;
use wlm_discord_bot::db::levels::{MAX_USER_XP, level_for_total_xp};
use wlm_discord_bot::db::settings::{SamExclusionTarget, UpdateGuildSettings};
use wlm_discord_bot::db::tomato::{
    DailyClaimResult, GOLDEN_PITY_THRESHOLD, ITEM_TOMATO_UMBRELLA, LootboxRollResult,
    ShopPurchaseResult, TomatoStatField,
};

use common::test_pool;

#[tokio::test]
async fn tomato_daily_streaks_grace_window_and_weekly_bonus_box() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let uid = 10_001;
    let t0 = Utc::now();

    // Claim 7 days in a row (every 24h) -> streak climbs 1..=7, streak bonus +0..+60,
    // and day 7 grants a free pity-aware bonus tomato!
    for day in 0..7i64 {
        let now = t0 + Duration::hours(day * 24);
        let res = db::tomato::process_daily_claim_with_bonus(&pool, scope, uid, 100, now, 0.96)
            .await
            .unwrap();
        match res {
            DailyClaimResult::Claimed {
                reward,
                streak_bonus,
                streak,
                best_streak,
                weekly_bonus_item,
                ..
            } => {
                assert_eq!(streak, day + 1);
                assert_eq!(best_streak, day + 1);
                assert_eq!(streak_bonus, day * 10);
                assert_eq!(reward, 100 + day * 10);
                if day == 6 {
                    assert_eq!(weekly_bonus_item, Some("Golden Tomato"));
                } else {
                    assert_eq!(weekly_bonus_item, None);
                }
            }
            other => panic!("expected Claimed on day {day}, got {other:?}"),
        }
    }

    assert_eq!(
        db::tomato::get_item_quantity(&pool, scope, uid, "Golden Tomato")
            .await
            .unwrap(),
        1
    );

    // Waiting 47 hours preserves the streak (<= 48h grace)
    let kept = db::tomato::process_daily_claim_with_bonus(
        &pool,
        scope,
        uid,
        100,
        t0 + Duration::hours(6 * 24 + 47),
        0.10,
    )
    .await
    .unwrap();
    assert!(matches!(
        kept,
        DailyClaimResult::Claimed {
            streak: 8,
            best_streak: 8,
            streak_bonus: 70,
            ..
        }
    ));

    // Waiting 49 hours resets current streak to 1 while keeping best_streak = 8
    let reset = db::tomato::process_daily_claim_with_bonus(
        &pool,
        scope,
        uid,
        100,
        t0 + Duration::hours(6 * 24 + 47 + 49),
        0.10,
    )
    .await
    .unwrap();
    assert!(matches!(
        reset,
        DailyClaimResult::Claimed {
            streak: 1,
            best_streak: 8,
            streak_bonus: 0,
            ..
        }
    ));
}

#[tokio::test]
async fn tomato_lootbox_pity_guarantees_golden_on_fifteenth_box_and_resets() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let uid = 10_002;
    db::tomato::increment_stat(&pool, scope, uid, TomatoStatField::Coins, 2_000)
        .await
        .unwrap();

    // 14 straight low rolls (0.10 = Regular) bring pity to 14
    let rolls_14 = vec![0.10; (GOLDEN_PITY_THRESHOLD - 1) as usize];
    let first = db::tomato::purchase_lootboxes_with_pity(&pool, scope, uid, 100, &rolls_14)
        .await
        .unwrap();
    assert_eq!(
        first,
        LootboxRollResult::Purchased {
            items: vec![("Regular Tomato", GOLDEN_PITY_THRESHOLD - 1)],
            new_balance: 600,
            new_pity: GOLDEN_PITY_THRESHOLD - 1,
        }
    );

    // 15th box MUST be Golden Tomato even with a 0.01 roll, and pity resets to 0!
    let fifteenth = db::tomato::purchase_lootboxes_with_pity(&pool, scope, uid, 100, &[0.01])
        .await
        .unwrap();
    assert_eq!(
        fifteenth,
        LootboxRollResult::Purchased {
            items: vec![("Golden Tomato", 1)],
            new_balance: 500,
            new_pity: 0,
        }
    );
}

#[tokio::test]
async fn tomato_shop_enforces_umbrella_cap_and_insufficient_funds() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let uid = 10_003;
    db::tomato::increment_stat(&pool, scope, uid, TomatoStatField::Coins, 400)
        .await
        .unwrap();

    for expected_qty in 1..=3 {
        let res = db::tomato::purchase_shop_item(
            &pool,
            scope,
            uid,
            120,
            ITEM_TOMATO_UMBRELLA,
            1,
            Some(3),
        )
        .await
        .unwrap();
        assert_eq!(
            res,
            ShopPurchaseResult::Purchased {
                new_balance: 400 - expected_qty * 120,
                new_quantity: expected_qty,
            }
        );
    }

    // 4th umbrella hits max_owned cap before charging coins
    let capped =
        db::tomato::purchase_shop_item(&pool, scope, uid, 120, ITEM_TOMATO_UMBRELLA, 1, Some(3))
            .await
            .unwrap();
    assert_eq!(
        capped,
        ShopPurchaseResult::InventoryCapReached {
            current_quantity: 3,
            max_quantity: 3,
        }
    );

    // Remaining balance is 40 -> buying a 150-coin Mystery Tomato fails cleanly
    let broke = db::tomato::purchase_shop_item(&pool, scope, uid, 150, "Mystery Tomato", 1, None)
        .await
        .unwrap();
    assert_eq!(
        broke,
        ShopPurchaseResult::InsufficientFunds {
            current_balance: 40
        }
    );
}

#[tokio::test]
async fn tomato_combat_outcomes_hot_hand_catch_umbrella_pinata_duel_and_optout() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = "guild:100";
    let alice = 20_001;
    let bob = 20_002;

    // 3 consecutive hits by Alice trigger hot-hand streak bonus (+5 on 3rd hit)
    let h1 = db::tomato::record_throw_hit(&pool, scope, alice, bob, 15, true)
        .await
        .unwrap();
    assert_eq!(
        (h1.hit_streak, h1.streak_bonus_coins, h1.total_coins_earned),
        (1, 0, 15)
    );
    let h2 = db::tomato::record_throw_hit(&pool, scope, alice, bob, 15, true)
        .await
        .unwrap();
    assert_eq!(
        (h2.hit_streak, h2.streak_bonus_coins, h2.total_coins_earned),
        (2, 0, 15)
    );
    let h3 = db::tomato::record_throw_hit(&pool, scope, alice, bob, 15, true)
        .await
        .unwrap();
    assert_eq!(
        (h3.hit_streak, h3.streak_bonus_coins, h3.total_coins_earned),
        (3, 5, 20)
    );

    // Bob performs a Perfect Catch (zero coin inflation, 1:1 tomato transfer, PB tracked, breaks Alice's hit streak)
    let coins_before = db::tomato::get_economy_summary(&pool, scope)
        .await
        .unwrap()
        .total_coins;
    let catch1 = db::tomato::record_perfect_catch(&pool, scope, alice, bob, "Spicy Tomato", 950)
        .await
        .unwrap();
    assert!(catch1.is_new_pb);
    assert_eq!(catch1.dodge_streak, 1);
    assert_eq!(
        db::tomato::get_item_quantity(&pool, scope, bob, "Spicy Tomato")
            .await
            .unwrap(),
        1
    );
    let coins_after = db::tomato::get_economy_summary(&pool, scope)
        .await
        .unwrap()
        .total_coins;
    assert_eq!(coins_before, coins_after);

    // Faster PB (620ms) updates fastest_dodge_ms; slower (1200ms) does not
    let catch2 = db::tomato::record_perfect_catch(&pool, scope, alice, bob, "Regular Tomato", 620)
        .await
        .unwrap();
    assert!(catch2.is_new_pb);
    let catch3 = db::tomato::record_perfect_catch(&pool, scope, alice, bob, "Regular Tomato", 1200)
        .await
        .unwrap();
    assert!(!catch3.is_new_pb);

    let bob_stats = db::tomato::get_or_create_stats(&pool, scope, bob)
        .await
        .unwrap();
    assert_eq!(bob_stats.fastest_dodge_ms, Some(620));
    assert_eq!(bob_stats.perfect_catches, 3);
    assert_eq!(bob_stats.best_dodge_streak, 3);

    let alice_stats = db::tomato::get_or_create_stats(&pool, scope, alice)
        .await
        .unwrap();
    assert_eq!(alice_stats.current_hit_streak, 0);
    assert_eq!(alice_stats.best_hit_streak, 3);

    // Umbrella auto-block consumes 1 umbrella and prevents hit
    db::tomato::add_to_inventory(&pool, scope, bob, ITEM_TOMATO_UMBRELLA, 1)
        .await
        .unwrap();
    assert!(
        db::tomato::record_umbrella_block(&pool, scope, alice, bob)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::record_umbrella_block(&pool, scope, alice, bob)
            .await
            .unwrap()
    );

    // Mystery pinata gives both players coins; boomerang hits thrower
    db::tomato::record_mystery_pinata(&pool, scope, alice, bob, 25)
        .await
        .unwrap();
    db::tomato::record_boomerang(&pool, scope, alice)
        .await
        .unwrap();
    let alice_after_boom = db::tomato::get_or_create_stats(&pool, scope, alice)
        .await
        .unwrap();
    assert_eq!(alice_after_boom.times_hit, 1);

    // Duel settlement caps payout at loser's available balance (never goes negative)
    // Bob currently has 25 coins (from pinata); wagering 100 pays 25.
    let duel = db::tomato::record_duel_result(&pool, scope, alice, bob, 100)
        .await
        .unwrap();
    assert_eq!(duel.paid_amount, 25);
    let alice_final = db::tomato::get_or_create_stats(&pool, scope, alice)
        .await
        .unwrap();
    let bob_final = db::tomato::get_or_create_stats(&pool, scope, bob)
        .await
        .unwrap();
    assert_eq!(bob_final.coins, 0);
    assert_eq!(alice_final.coins, duel.winner_balance);
    assert_eq!(alice_final.duels_won, 1);
    assert_eq!(bob_final.duels_lost, 1);

    // Rank helper works for new fields
    assert_eq!(
        db::tomato::get_user_rank(&pool, scope, bob, TomatoStatField::PerfectCatches)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        db::tomato::get_user_rank(&pool, scope, alice, TomatoStatField::BestHitStreak)
            .await
            .unwrap(),
        Some(1)
    );

    // Toggle opt-out flips cleanly both ways, and opted-out users skip passive message drops
    assert!(
        db::tomato::toggle_opt_out(&pool, scope, guild_id, bob)
            .await
            .unwrap()
    );
    let bob_before_msg = db::tomato::get_or_create_stats(&pool, scope, bob)
        .await
        .unwrap()
        .message_count;
    let prog = db::tomato::record_activity_message(&pool, scope, bob, 1)
        .await
        .unwrap();
    assert!(!prog.reached_milestone);
    assert_eq!(prog.message_count, bob_before_msg);
    assert!(
        !db::tomato::toggle_opt_out(&pool, scope, guild_id, bob)
            .await
            .unwrap()
    );

    // Duel escrow prevents freerolls: atomic debit of both, rollback if one lacks coins, refund & settle
    let c_id = 30_001;
    let o_id = 30_002;
    db::tomato::increment_stat(&pool, scope, c_id, TomatoStatField::Coins, 200)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, scope, o_id, TomatoStatField::Coins, 100)
        .await
        .unwrap();

    // Insufficient opponent funds rolls back challenger debit cleanly
    assert!(
        !db::tomato::escrow_duel_wager(&pool, scope, c_id, o_id, 150)
            .await
            .unwrap()
    );
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, c_id)
            .await
            .unwrap()
            .coins,
        200
    );

    // Valid escrow deducts both, refund restores exact balances
    assert!(
        db::tomato::escrow_duel_wager(&pool, scope, c_id, o_id, 100)
            .await
            .unwrap()
    );
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, c_id)
            .await
            .unwrap()
            .coins,
        100
    );
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, o_id)
            .await
            .unwrap()
            .coins,
        0
    );
    db::tomato::refund_duel_wager(&pool, scope, c_id, o_id, 100)
        .await
        .unwrap();
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, c_id)
            .await
            .unwrap()
            .coins,
        200
    );
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, o_id)
            .await
            .unwrap()
            .coins,
        100
    );

    // Escrow + settle awards 2x pot to winner and updates W-L
    assert!(
        db::tomato::escrow_duel_wager(&pool, scope, c_id, o_id, 100)
            .await
            .unwrap()
    );
    let settled = db::tomato::settle_escrowed_duel(&pool, scope, c_id, o_id, 100)
        .await
        .unwrap();
    assert_eq!(settled.paid_amount, 100);
    assert_eq!(settled.winner_balance, 300);
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, c_id)
            .await
            .unwrap()
            .duels_won,
        1
    );

    // Friendly wager=0 duel does not pad ranked W-L record
    let friendly = db::tomato::settle_escrowed_duel(&pool, scope, c_id, o_id, 0)
        .await
        .unwrap();
    assert_eq!(friendly.paid_amount, 0);
    assert_eq!(
        db::tomato::get_or_create_stats(&pool, scope, c_id)
            .await
            .unwrap()
            .duels_won,
        1
    );

    // Effective daily streak returns 0 after 48h grace expires
    let now = Utc::now();
    db::tomato::process_daily_claim(&pool, scope, c_id, 100, now)
        .await
        .unwrap();
    let fresh_stats = db::tomato::get_or_create_stats(&pool, scope, c_id)
        .await
        .unwrap();
    assert_eq!(
        fresh_stats.effective_daily_streak(now + Duration::hours(12)),
        1
    );
    assert_eq!(
        fresh_stats.effective_daily_streak(now + Duration::hours(50)),
        0
    );
}

#[tokio::test]
async fn channel_lock_snapshots_prevent_double_lock_and_restore_exact_overwrites() {
    let pool = test_pool().await;
    let gid = 88_001;
    let cid = 88_002;
    let entries = [
        db::channel_locks::NewChannelLockEntry {
            role_id: gid,
            had_overwrite: true,
            prev_allow: 0,
            prev_deny: 2048,
        },
        db::channel_locks::NewChannelLockEntry {
            role_id: 88_999,
            had_overwrite: true,
            prev_allow: 2048,
            prev_deny: 0,
        },
    ];

    assert!(
        db::channel_locks::save_lock_snapshots(&pool, gid, cid, 9001, &entries)
            .await
            .unwrap()
    );
    // Second lock attempt refuses without overwriting original snapshot
    assert!(
        !db::channel_locks::save_lock_snapshots(&pool, gid, cid, 9002, &[])
            .await
            .unwrap()
    );

    let loaded = db::channel_locks::get_lock_snapshots(&pool, gid, cid)
        .await
        .unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0].prev_deny, 2048);
    assert_eq!(loaded[1].prev_allow, 2048);

    db::channel_locks::delete_lock_snapshots(&pool, gid, cid)
        .await
        .unwrap();
    assert!(
        db::channel_locks::get_lock_snapshots(&pool, gid, cid)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn levels_admin_xp_adjustments_clamp_and_recalculate_levels() {
    let pool = test_pool().await;
    let guild_id = 55_001;
    let uid = 55_002;

    let set1 = db::levels::set_user_xp(&pool, uid, guild_id, 500)
        .await
        .unwrap();
    assert_eq!(set1.old_xp, 0);
    assert_eq!(set1.new_xp, 500);
    assert_eq!(set1.new_level, level_for_total_xp(500));

    let sub = db::levels::adjust_user_xp(&pool, uid, guild_id, -9_999)
        .await
        .unwrap();
    assert_eq!(sub.new_xp, 0);
    assert_eq!(sub.new_level, 1);

    let clamped = db::levels::set_user_xp(&pool, uid, guild_id, i64::MAX)
        .await
        .unwrap();
    assert_eq!(clamped.new_xp, MAX_USER_XP);
    assert_eq!(clamped.new_level, level_for_total_xp(MAX_USER_XP));
}

#[tokio::test]
async fn sam_exclusion_mutation_preserves_other_guild_settings_and_cleared_fields() {
    let pool = test_pool().await;
    let guild_id = 77_001;

    db::settings::upsert_guild_settings(
        &pool,
        guild_id,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(42),
            mod_log_channel_id: Some(900_001),
            level_up_announcements: false,
            cleared_fields: vec!["flag_alert_channel_id".to_string()],
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let add_ch = db::settings::mutate_sam_exclusion(
        &pool,
        guild_id,
        SamExclusionTarget::Channel,
        888_111,
        true,
    )
    .await
    .unwrap();
    assert!(add_ch.changed);
    assert_eq!(add_ch.channels, vec![888_111]);

    // Adding the same channel twice is a no-op
    let dup = db::settings::mutate_sam_exclusion(
        &pool,
        guild_id,
        SamExclusionTarget::Channel,
        888_111,
        true,
    )
    .await
    .unwrap();
    assert!(!dup.changed);

    let add_cat = db::settings::mutate_sam_exclusion(
        &pool,
        guild_id,
        SamExclusionTarget::Category,
        777_222,
        true,
    )
    .await
    .unwrap();
    assert!(add_cat.changed);

    let row = db::settings::get_guild_settings(&pool, guild_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.welcome_graduation_threshold, Some(42));
    assert_eq!(row.mod_log_channel_id, Some(900_001));
    assert!(!row.level_up_announcements);
    assert!(row.is_field_cleared("flag_alert_channel_id"));
    assert!(row.excluded_sam_channels().contains(&888_111));
    assert!(row.excluded_sam_categories().contains(&777_222));

    let rem_ch = db::settings::mutate_sam_exclusion(
        &pool,
        guild_id,
        SamExclusionTarget::Channel,
        888_111,
        false,
    )
    .await
    .unwrap();
    assert!(rem_ch.changed);
    assert!(rem_ch.channels.is_empty());
    assert_eq!(rem_ch.categories, vec![777_222]);
}

#[tokio::test]
async fn tomato_hardening_coin_check_clamp_reflex_guard_and_deadlock_free_transfers() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let u1 = 61_001u64;
    let u2 = 61_002u64;

    // 1. Coin clamping against MAX_TOMATO_COINS
    db::tomato::increment_stat(
        &pool,
        scope,
        u1,
        TomatoStatField::Coins,
        db::tomato::MAX_TOMATO_COINS + 500_000,
    )
    .await
    .unwrap();
    let capped = db::tomato::get_stats(&pool, scope, u1)
        .await
        .unwrap()
        .unwrap()
        .coins;
    assert_eq!(capped, db::tomato::MAX_TOMATO_COINS);

    // 2. CHECK (coins >= 0) constraint rejects negative balances at DB level
    assert!(
        sqlx::query("UPDATE tomato_stats SET coins = -5 WHERE scope_key = $1 AND user_id = $2")
            .bind(scope)
            .bind(u1 as i64)
            .execute(&pool)
            .await
            .is_err()
    );

    // 3. FastestReflex guard ignores delta <= 0 so fastest_dodge_ms cannot be corrupted to 0
    db::tomato::record_perfect_catch(&pool, scope, u2, u1, "Regular Tomato", 450)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, scope, u1, TomatoStatField::FastestReflex, 0)
        .await
        .unwrap();
    let stats_u1 = db::tomato::get_stats(&pool, scope, u1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats_u1.fastest_dodge_ms, Some(450));

    // 4. Reverse-order concurrent transfers succeed cleanly without 40P01 deadlocks and conserve coins
    let a = 62_001u64;
    let b = 62_002u64;
    db::tomato::increment_stat(&pool, scope, a, TomatoStatField::Coins, 1_000)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, scope, b, TomatoStatField::Coins, 1_000)
        .await
        .unwrap();
    for _ in 0..10 {
        let (r1, r2) = tokio::join!(
            db::tomato::transfer_coins(&pool, scope, a, b, 25),
            db::tomato::transfer_coins(&pool, scope, b, a, 25),
        );
        r1.unwrap();
        r2.unwrap();
    }
    let a_bal = db::tomato::get_stats(&pool, scope, a)
        .await
        .unwrap()
        .unwrap()
        .coins;
    let b_bal = db::tomato::get_stats(&pool, scope, b)
        .await
        .unwrap()
        .unwrap()
        .coins;
    assert_eq!(a_bal + b_bal, 2_000);
}
