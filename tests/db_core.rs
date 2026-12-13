mod common;

use std::collections::BTreeSet;

use chrono::{Duration, Utc};

use wlm_discord_bot::db;
use wlm_discord_bot::db::tomato::{
    CoinTransferResult, DailyClaimResult, LootboxPurchaseResult, TomatoStatField,
};

use common::test_pool;

#[tokio::test]
async fn backup_cleanup_removes_only_old_snapshot_files() {
    let dir = common::TempPathGuard(
        std::env::temp_dir().join(format!("wlm-prune-backup-{}", rand::random::<u64>())),
    );
    let staging = dir.path().join(".wlm-backups-tmp");
    std::fs::create_dir_all(&staging).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(172_800);
    for name in [
        "wlm-backup-old.json",
        ".wlm-backup-old.json.tmp.3.abc",
        "keep.txt",
    ] {
        std::fs::File::create(staging.join(name))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    std::fs::File::create(staging.join("wlm-backup-new.json")).unwrap();
    db::prune_abandoned_backups(dir.path().to_str().unwrap())
        .await
        .unwrap();
    assert!(!staging.join("wlm-backup-old.json").exists());
    assert!(!staging.join(".wlm-backup-old.json.tmp.3.abc").exists());
    assert!(staging.join("wlm-backup-new.json").exists());
    assert!(staging.join("keep.txt").exists());
}

#[tokio::test]
async fn cancelling_a_backup_removes_the_partial_snapshot() {
    let pool = test_pool().await;
    let dir = common::TempPathGuard(
        std::env::temp_dir().join(format!("wlm-cancel-backup-{}", rand::random::<u64>())),
    );
    std::fs::create_dir(dir.path()).unwrap();
    let dest = dir.path().join("backup.json");
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE guilds IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let task = tokio::spawn({
        let pool = pool.clone();
        async move { db::create_online_backup(&pool, &dest).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while std::fs::read_dir(dir.path()).unwrap().next().is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    blocker.rollback().await.unwrap();
}

#[tokio::test]
async fn activity_counter_persists_increments() {
    let pool = test_pool().await;
    let guild_id = 100u64;

    assert_eq!(
        db::activity::get_message_count(&pool, guild_id, 42)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        db::activity::increment_message_count(&pool, guild_id, 42)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        db::activity::increment_message_count(&pool, guild_id, 42)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        db::activity::get_message_count(&pool, guild_id, 42)
            .await
            .unwrap(),
        2
    );

    let all = db::activity::get_all_message_counts(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(all.get(&42), Some(&2));
}

#[tokio::test]
async fn graduation_queue_persists_until_explicitly_removed() {
    let pool = test_pool().await;
    let guild_id = 100u64;

    assert!(
        db::graduations::enqueue_graduation(&pool, guild_id, 1001, Some(9001))
            .await
            .unwrap()
    );
    assert!(
        !db::graduations::enqueue_graduation(&pool, guild_id, 1001, Some(9001))
            .await
            .unwrap()
    );
    assert!(
        db::graduations::enqueue_graduation(&pool, guild_id, 1002, None)
            .await
            .unwrap()
    );

    let pending = db::graduations::list_pending_graduations(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].user_id, 1001);
    assert_eq!(pending[0].requested_by, Some(9001));

    // Listing does not delete; explicit removal removes only the completed entry.
    db::graduations::remove_from_queue(&pool, guild_id, 1001)
        .await
        .unwrap();
    let remaining = db::graduations::list_pending_graduations(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].user_id, 1002);
}

#[tokio::test]
async fn tomato_starter_daily_lootbox_and_inventory_are_atomic_and_persistent() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let uid = 777;

    assert!(
        db::tomato::claim_starter_tomatoes(&pool, scope, uid)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::claim_starter_tomatoes(&pool, scope, uid)
            .await
            .unwrap()
    );

    let stats = db::tomato::get_or_create_stats(&pool, scope, uid)
        .await
        .unwrap();
    assert!(stats.claimed_starter);
    assert_eq!(stats.coins, db::tomato::STARTER_COINS);

    let inv = db::tomato::get_inventory(&pool, scope, uid).await.unwrap();
    assert_eq!(inv.len(), 2);
    assert_eq!(inv[0].item_name, "Fresh Basil");
    assert_eq!(inv[0].quantity, 2);
    assert_eq!(inv[1].item_name, "Regular Tomato");
    assert_eq!(inv[1].quantity, 5);

    let now = Utc::now();
    assert_eq!(
        db::tomato::process_daily_claim(&pool, scope, uid, 120, now)
            .await
            .unwrap(),
        DailyClaimResult::Claimed {
            reward: 120,
            streak_bonus: 0,
            new_balance: 170,
            streak: 1,
            best_streak: 1,
            weekly_bonus_item: None,
        }
    );

    let cooldown =
        db::tomato::process_daily_claim(&pool, scope, uid, 120, now + Duration::hours(2))
            .await
            .unwrap();
    assert!(matches!(
        cooldown,
        DailyClaimResult::OnCooldown { hours: 20, .. }
    ));

    assert_eq!(
        db::tomato::purchase_lootbox(&pool, scope, uid, 150, "Golden Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::Purchased { new_balance: 20 }
    );
    assert_eq!(
        db::tomato::purchase_lootbox(&pool, scope, uid, 100, "Rotten Tomato")
            .await
            .unwrap(),
        LootboxPurchaseResult::InsufficientFunds {
            current_balance: 20
        }
    );
    // Rejects non-positive cost
    assert!(
        db::tomato::purchase_lootbox(&pool, scope, uid, -10, "Golden Tomato")
            .await
            .is_err()
    );

    assert!(
        db::tomato::remove_from_inventory(&pool, scope, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::remove_from_inventory(&pool, scope, uid, "Golden Tomato", 1)
            .await
            .unwrap()
    );

    db::tomato::increment_stat(&pool, scope, uid, TomatoStatField::TomatoesThrown, 3)
        .await
        .unwrap();
    let board = db::tomato::get_leaderboard(&pool, scope, TomatoStatField::TomatoesThrown, 10)
        .await
        .unwrap();
    assert_eq!(board.len(), 1);
    assert_eq!(board[0].tomatoes_thrown, 3);
}

#[tokio::test]
async fn tomato_coin_transfer_rejects_negative_self_and_overdraft() {
    let pool = test_pool().await;
    let scope = "guild:100";
    db::tomato::increment_stat(&pool, scope, 10, TomatoStatField::Coins, 100)
        .await
        .unwrap();

    // Negative or self transfers are rejected without altering balances
    assert!(matches!(
        db::tomato::transfer_coins(&pool, scope, 10, 20, -50)
            .await
            .unwrap(),
        CoinTransferResult::InsufficientFunds {
            sender_balance: 100
        }
    ));
    assert!(matches!(
        db::tomato::transfer_coins(&pool, scope, 10, 10, 10)
            .await
            .unwrap(),
        CoinTransferResult::InsufficientFunds {
            sender_balance: 100
        }
    ));

    assert_eq!(
        db::tomato::transfer_coins(&pool, scope, 10, 20, 40)
            .await
            .unwrap(),
        CoinTransferResult::Transferred {
            sender_balance: 60,
            recipient_balance: 40,
        }
    );
    assert_eq!(
        db::tomato::transfer_coins(&pool, scope, 10, 20, 99)
            .await
            .unwrap(),
        CoinTransferResult::InsufficientFunds { sender_balance: 60 }
    );

    let summary = db::tomato::get_economy_summary(&pool, scope).await.unwrap();
    assert_eq!(summary.total_players, 2);
    assert_eq!(summary.total_coins, 100);
}

#[tokio::test]
async fn tomato_activity_milestones_persist_in_database() {
    let pool = test_pool().await;
    let scope = "guild:100";
    let uid = 888;

    let first = db::tomato::record_activity_message(&pool, scope, uid, 2)
        .await
        .unwrap();
    assert_eq!(first.message_count, 1);
    assert!(!first.reached_milestone);

    let second = db::tomato::record_activity_message(&pool, scope, uid, 2)
        .await
        .unwrap();
    assert_eq!(second.message_count, 2);
    assert!(!second.reached_milestone);

    let third = db::tomato::record_activity_message(&pool, scope, uid, 5)
        .await
        .unwrap();
    assert_eq!(third.message_count, 3);
    assert!(third.reached_milestone);

    let stats = db::tomato::get_or_create_stats(&pool, scope, uid)
        .await
        .unwrap();
    assert_eq!(stats.next_milestone, Some(8));
}

#[tokio::test]
async fn levels_xp_cooldown_leveling_notes_and_readonly_rank() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289;
    let now = Utc::now();

    // Unranked user returns None and does NOT insert a row
    assert_eq!(
        db::levels::get_user_rank(&pool, 999, guild_id)
            .await
            .unwrap(),
        None
    );
    assert!(
        db::levels::get_user(&pool, 999, guild_id)
            .await
            .unwrap()
            .is_none()
    );

    let first = db::levels::award_message_xp(&pool, 101, guild_id, 100, now)
        .await
        .unwrap();
    assert!(first.awarded);
    assert!(!first.leveled_up());
    assert_eq!(first.new_level, 1);

    let throttled =
        db::levels::award_message_xp(&pool, 101, guild_id, 100, now + Duration::seconds(20))
            .await
            .unwrap();
    assert!(!throttled.awarded);
    assert_eq!(throttled.total_xp, 100);

    let leveled =
        db::levels::award_message_xp(&pool, 101, guild_id, 60, now + Duration::seconds(65))
            .await
            .unwrap();
    assert!(leveled.awarded);
    assert!(leveled.leveled_up());
    assert_eq!(leveled.new_level, 2);

    db::levels::award_message_xp(&pool, 102, guild_id, 50, now)
        .await
        .unwrap();
    assert_eq!(
        db::levels::get_user_rank(&pool, 101, guild_id)
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        db::levels::get_user_rank(&pool, 102, guild_id)
            .await
            .unwrap(),
        Some(2)
    );

    db::levels::set_user_approved(&pool, 101, guild_id, true)
        .await
        .unwrap();
    db::levels::append_user_note(&pool, 101, guild_id, "mod_evey", "Super helpful in #help")
        .await
        .unwrap();
    let profile = db::levels::get_user(&pool, 101, guild_id)
        .await
        .unwrap()
        .unwrap();
    assert!(profile.is_approved);
    assert!(profile.notes.contains("Super helpful in #help"));
}

#[tokio::test]
async fn onboarding_history_restores_new_in_town_after_ungraduated_pronoun_revert() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289;
    let newbie = 5001;
    let veteran = 5002;
    let staff = 9001;

    // Brand new member -> no onboarding history yet
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, newbie)
            .await
            .unwrap(),
        None
    );

    // Approved initially, then reverted while STILL holding New In Town
    db::moderation::record_action(&pool, guild_id, "approve", Some(newbie), None, staff, "ok")
        .await
        .unwrap();
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, newbie)
            .await
            .unwrap(),
        Some(true)
    );
    db::moderation::record_action(
        &pool,
        guild_id,
        "pronoun_revert",
        Some(newbie),
        None,
        staff,
        "Reverted to Unapproved: nickname missing pronouns [had_new_in_town]",
    )
    .await
    .unwrap();
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, newbie)
            .await
            .unwrap(),
        Some(false),
        "ungraduated member reverted for pronouns must get New In Town restored"
    );

    // Graduated veteran reverted WITHOUT [had_new_in_town] stays a veteran
    db::moderation::record_action(&pool, guild_id, "approve", Some(veteran), None, staff, "ok")
        .await
        .unwrap();
    db::moderation::record_action(
        &pool,
        guild_id,
        "graduate",
        Some(veteran),
        None,
        staff,
        "grad",
    )
    .await
    .unwrap();
    db::moderation::record_action(
        &pool,
        guild_id,
        "pronoun_revert",
        Some(veteran),
        None,
        staff,
        "Reverted to Unapproved: nickname missing pronouns",
    )
    .await
    .unwrap();
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, veteran)
            .await
            .unwrap(),
        Some(true),
        "graduated veteran must NOT be re-enrolled in New In Town"
    );

    // Explicit /ungraduate clears veteran flag until re-graduated
    db::moderation::record_action(
        &pool,
        guild_id,
        "ungraduate",
        Some(veteran),
        None,
        staff,
        "undo",
    )
    .await
    .unwrap();
    assert_eq!(
        db::moderation::has_prior_onboarding_history(&pool, guild_id, veteran)
            .await
            .unwrap(),
        Some(false)
    );
}

#[tokio::test]
async fn backup_table_lists_partition_all_schema_tables_without_overlap() {
    let pool = test_pool().await;

    let mut included = BTreeSet::new();
    for &table in db::BACKUP_TABLES {
        assert!(
            included.insert(table.to_string()),
            "duplicate table in BACKUP_TABLES: {table}"
        );
    }

    let mut excluded = BTreeSet::new();
    for &table in db::BACKUP_EXCLUDED_TABLES {
        assert!(
            excluded.insert(table.to_string()),
            "duplicate table in BACKUP_EXCLUDED_TABLES: {table}"
        );
    }

    let overlap: Vec<&String> = included.intersection(&excluded).collect();
    assert!(
        overlap.is_empty(),
        "BACKUP_TABLES and BACKUP_EXCLUDED_TABLES must not overlap: {overlap:?}"
    );

    let db_tables: BTreeSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT tablename FROM pg_tables \
         WHERE schemaname = current_schema() AND tablename <> '_sqlx_migrations'",
    )
    .fetch_all(&pool)
    .await
    .expect("query pg_tables in current_schema()")
    .into_iter()
    .collect();

    let combined: BTreeSet<String> = included.union(&excluded).cloned().collect();

    let missing_from_lists: Vec<&String> = db_tables.difference(&combined).collect();
    let stale_in_lists: Vec<&String> = combined.difference(&db_tables).collect();
    assert!(
        missing_from_lists.is_empty() && stale_in_lists.is_empty(),
        "BACKUP_TABLES ∪ BACKUP_EXCLUDED_TABLES must match pg_tables exactly \
         (unclassified tables: {missing_from_lists:?}; stale entries: {stale_in_lists:?})"
    );

    // Ensure sensitive token/secret tables stay excluded and newly added persistent tables are backed up.
    for sensitive in [
        "sessions",
        "session_guild_access",
        "session_guild_revocations",
        "goose_rampage_webhooks",
        "donation_claim_challenges",
        "xp_guild_reset_tokens",
        "step_up_confirmation_tokens",
    ] {
        assert!(
            excluded.contains(sensitive),
            "expected `{sensitive}` in BACKUP_EXCLUDED_TABLES"
        );
        assert!(
            !included.contains(sensitive),
            "`{sensitive}` must never be included in BACKUP_TABLES"
        );
    }

    for persistent in [
        "level_coin_rewards_claimed",
        "qa_deleted_forum_messages",
        "goose_activity",
    ] {
        assert!(
            included.contains(persistent),
            "expected `{persistent}` in BACKUP_TABLES"
        );
    }

    // Smoke-test that create_online_backup succeeds and exports the exact BACKUP_TABLES set.
    let backup_path = std::env::temp_dir().join(format!(
        "wlm-backup-partition-{}-{:x}.json",
        std::process::id(),
        rand::random::<u32>()
    ));
    db::create_online_backup(&pool, &backup_path)
        .await
        .expect("create_online_backup should export all BACKUP_TABLES cleanly");
    let raw = std::fs::read_to_string(&backup_path).expect("read backup json");
    let _ = std::fs::remove_file(&backup_path);
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse backup json");
    let exported: BTreeSet<String> = parsed["tables"]
        .as_object()
        .expect("tables object in backup json")
        .keys()
        .cloned()
        .collect();
    assert_eq!(exported, included);
}
