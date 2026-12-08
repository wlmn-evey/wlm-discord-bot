mod common;

use chrono::{Duration, Utc};
use common::test_pool;
use wlm_discord_bot::bot::all_commands;
use wlm_discord_bot::db;
use wlm_discord_bot::db::tomato::{
    BASIL_BUFF_BONUS_COINS, BASIL_BUFF_MAX_CHARGES, BASIL_SENDER_COINS, BASIL_TARGET_COINS,
    BASIL_WIPE_BONUS_COINS, BasilGarnishResult, CAPRESE_CHEF_COINS, CAPRESE_SALAD_COINS,
    ITEM_FRESH_BASIL, TomatoPlayMode, TomatoStatField,
};

#[tokio::test]
async fn play_modes_basil_only_and_activity_drops_work() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = db::networks::guild_scope_key(guild_id);
    let uid = 51_001;

    let m = db::tomato::set_play_mode(&pool, &scope, guild_id, uid, TomatoPlayMode::BasilOnly)
        .await
        .unwrap();
    assert_eq!(m, TomatoPlayMode::BasilOnly);

    let stats = db::tomato::get_stats(&pool, &scope, uid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.play_mode(), TomatoPlayMode::BasilOnly);
    assert!(stats.basil_only);
    assert!(!stats.opted_out);

    // Basil-only users still earn activity message milestones and report `basil_only = true`.
    let prog = db::tomato::record_activity_message(&pool, &scope, uid, 1)
        .await
        .unwrap();
    assert!(prog.basil_only);
    assert_eq!(prog.message_count, 1);

    // Opting out pauses activity tracking and clears basil_only.
    db::tomato::set_play_mode(&pool, &scope, guild_id, uid, TomatoPlayMode::OptedOut)
        .await
        .unwrap();
    let paused = db::tomato::record_activity_message(&pool, &scope, uid, 1)
        .await
        .unwrap();
    assert!(!paused.reached_milestone);
    assert_eq!(paused.message_count, 1);

    // `toggle_opt_out` returns cleanly to Full mode.
    let still_out = db::tomato::toggle_opt_out(&pool, &scope, guild_id, uid)
        .await
        .unwrap();
    assert!(!still_out);
    let restored = db::tomato::get_stats(&pool, &scope, uid)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.play_mode(), TomatoPlayMode::Full);
}

#[tokio::test]
async fn basil_garnish_buff_stacking_and_consumption_on_hit_and_dodge() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = db::networks::guild_scope_key(guild_id);
    let alice = 52_001;
    let bob = 52_002;

    // Starter pack grants 2 Fresh Basil; daily claim grants +1 Fresh Basil (= 3 total).
    assert!(
        db::tomato::claim_starter_tomatoes(&pool, &scope, alice)
            .await
            .unwrap()
    );
    db::tomato::process_daily_claim(&pool, &scope, alice, 100, Utc::now())
        .await
        .unwrap();
    assert_eq!(
        db::tomato::get_item_quantity(&pool, &scope, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        3
    );

    let now = Utc::now();
    // Self-garnish is rejected without consuming basil.
    assert_eq!(
        db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, alice, now)
            .await
            .unwrap(),
        BasilGarnishResult::NoBasil
    );
    assert_eq!(
        db::tomato::get_item_quantity(&pool, &scope, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        3
    );

    // Garnish Bob 3 times -> charges climb 1..=3, 4th with extra basil stays capped at 3.
    db::tomato::add_to_inventory(&pool, &scope, alice, ITEM_FRESH_BASIL, 1)
        .await
        .unwrap();
    for expected_charges in 1..=BASIL_BUFF_MAX_CHARGES {
        let res = db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, bob, now)
            .await
            .unwrap();
        assert!(matches!(
            res,
            BasilGarnishResult::Garnished {
                target_buff_charges,
                buff_capped: false,
                target_coins_added,
                sender_coins_added,
                wiped_splat: false,
                ..
            } if target_buff_charges == expected_charges
                && target_coins_added == BASIL_TARGET_COINS
                && sender_coins_added == BASIL_SENDER_COINS
        ));
    }
    let capped = db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, bob, now)
        .await
        .unwrap();
    assert!(matches!(
        capped,
        BasilGarnishResult::Garnished {
            sender_remaining: 0,
            target_buff_charges: BASIL_BUFF_MAX_CHARGES,
            buff_capped: true,
            wiped_splat: false,
            ..
        }
    ));
    // Now Alice is out of Fresh Basil.
    assert_eq!(
        db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, bob, now)
            .await
            .unwrap(),
        BasilGarnishResult::NoBasil
    );

    // Bob uses 1 charge on a landed throw (+10c bonus -> 15 + 10 = 25c)
    let hit = db::tomato::record_throw_hit(&pool, &scope, bob, alice, 15, true)
        .await
        .unwrap();
    assert_eq!(hit.basil_bonus_coins, BASIL_BUFF_BONUS_COINS);
    assert_eq!(hit.total_coins_earned, 15 + BASIL_BUFF_BONUS_COINS);

    // Bob uses 1 charge on a dodge (+10c bonus -> 10 + 10 = 20c)
    let dodge = db::tomato::record_throw_dodge(&pool, &scope, alice, bob, 10)
        .await
        .unwrap();
    assert_eq!(dodge.basil_bonus_coins, BASIL_BUFF_BONUS_COINS);
    assert_eq!(dodge.total_coins_earned, 10 + BASIL_BUFF_BONUS_COINS);

    let bob_stats = db::tomato::get_stats(&pool, &scope, bob)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bob_stats.basil_buff_charges, 1);
    assert_eq!(bob_stats.basil_received, 4);

    let alice_stats = db::tomato::get_stats(&pool, &scope, alice)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice_stats.basil_given, 4);
}

#[tokio::test]
async fn caprese_combo_rush_payouts_and_leaderboards_work() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = db::networks::guild_scope_key(guild_id);
    let alice = 53_001;
    let bob = 53_002;
    let sam = 53_003;

    // Give Alice 1 Fresh Basil Buff charge so Kitchen Rush consumes it for +10c!
    db::tomato::add_to_inventory(&pool, &scope, sam, ITEM_FRESH_BASIL, 1)
        .await
        .unwrap();
    db::tomato::record_basil_garnish(&pool, &scope, guild_id, sam, alice, Utc::now())
        .await
        .unwrap();

    // Splat-to-Caprese Combo: Alice + Sam + duplicate Alice (and target Bob excluded from chefs)
    let combo =
        db::tomato::record_caprese_combo(&pool, &scope, guild_id, &[alice, sam, alice, bob], bob)
            .await
            .unwrap();
    assert_eq!(combo.chef_ids, vec![alice, sam]);
    assert_eq!(combo.chef_coins_each, CAPRESE_CHEF_COINS);
    assert_eq!(combo.salad_coins, CAPRESE_SALAD_COINS);

    let bob_after_combo = db::tomato::get_stats(&pool, &scope, bob)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bob_after_combo.coins, CAPRESE_SALAD_COINS);
    assert_eq!(bob_after_combo.caprese_plated, 0);

    // Kitchen Rush with 0 plates pays nothing.
    let zero_rush =
        db::tomato::record_caprese_rush_payouts(&pool, &scope, &[(alice, 1)], 0, Some(alice))
            .await
            .unwrap();
    assert!(zero_rush.is_empty());

    // Solo Kitchen Rush with 3 plates pays base coins but does NOT award co-op MVP Fresh Basil.
    let solo_rush =
        db::tomato::record_caprese_rush_payouts(&pool, &scope, &[(bob, 3)], 3, Some(bob))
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
        &scope,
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
        db::tomato::get_item_quantity(&pool, &scope, alice, ITEM_FRESH_BASIL)
            .await
            .unwrap(),
        1
    );

    // Leaderboards for CapresePlated & BasilGiven rank properly (alice: 5, bob: 3, sam: 3)
    let cap_board =
        db::tomato::get_leaderboard_page(&pool, &scope, TomatoStatField::CapresePlated, 10, 0)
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
        db::tomato::get_user_rank(&pool, &scope, sam, TomatoStatField::BasilGiven)
            .await
            .unwrap(),
        Some(1)
    );
}

#[tokio::test]
async fn splatted_status_basil_wipe_hero_bonus_expiry_and_role_setting_work() {
    let pool = test_pool().await;
    let guild_id = 100u64;
    let scope = db::networks::guild_scope_key(guild_id);
    let alice = 54_001;
    let bob = 54_002;
    let sam = 54_003;
    let now = Utc::now();
    let future_iso = (now + Duration::minutes(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let past_iso = (now - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let now_iso = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();

    // Mark Bob actively splatted and Sam expired-splatted
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope, guild_id, bob, &future_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope, guild_id, sam, &past_iso)
            .await
            .unwrap()
    );

    let active = db::tomato::list_active_splatted_users(&pool, guild_id, &now_iso)
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].0, bob);

    let expired = db::tomato::list_expired_splatted_users(&pool, guild_id, &now_iso)
        .await
        .unwrap();
    assert_eq!(expired, vec![sam]);

    // `clear_expired_user_splatted` refuses to clear Bob's active future splat, but clears Sam's.
    assert!(
        !db::tomato::has_expired_splat(&pool, guild_id, bob, &now_iso)
            .await
            .unwrap()
    );
    assert!(
        !db::tomato::clear_expired_user_splatted(&pool, guild_id, bob, &now_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::has_expired_splat(&pool, guild_id, sam, &now_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::clear_expired_user_splatted(&pool, guild_id, sam, &now_iso)
            .await
            .unwrap()
    );

    // Expired-but-unswept splat still sets `had_splat_record: true` without awarding hero bonus.
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope, guild_id, sam, &past_iso)
            .await
            .unwrap()
    );
    db::tomato::add_to_inventory(&pool, &scope, alice, ITEM_FRESH_BASIL, 2)
        .await
        .unwrap();
    let stale_wipe = db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, sam, now)
        .await
        .unwrap();
    assert!(matches!(
        stale_wipe,
        BasilGarnishResult::Garnished {
            wiped_splat: false,
            had_splat_record: true,
            sender_coins_added,
            ..
        } if sender_coins_added == BASIL_SENDER_COINS
    ));

    // Retry-pending sentinel appears in expired list (so sweeper retries) but NOT active list.
    db::tomato::mark_splatted_retry_pending(&pool, guild_id, sam)
        .await
        .unwrap();
    assert!(
        db::tomato::list_active_splatted_users(&pool, guild_id, &now_iso)
            .await
            .unwrap()
            .iter()
            .all(|(uid, _)| *uid != sam)
    );
    assert!(
        db::tomato::list_expired_splatted_users(&pool, guild_id, &now_iso)
            .await
            .unwrap()
            .contains(&sam)
    );
    assert!(
        db::tomato::clear_user_splatted(&pool, guild_id, sam)
            .await
            .unwrap()
    );

    // Alice wipes Bob with Fresh Basil -> wiped_splat = true, +5c hero bonus (10c total to Alice)
    let wipe = db::tomato::record_basil_garnish(&pool, &scope, guild_id, alice, bob, now)
        .await
        .unwrap();
    assert!(matches!(
        wipe,
        BasilGarnishResult::Garnished {
            wiped_splat: true,
            had_splat_record: true,
            sender_coins_added,
            target_coins_added,
            ..
        } if sender_coins_added == BASIL_SENDER_COINS + BASIL_WIPE_BONUS_COINS
            && target_coins_added == BASIL_TARGET_COINS
    ));

    let bob_after = db::tomato::get_stats(&pool, &scope, bob)
        .await
        .unwrap()
        .unwrap();
    assert!(bob_after.active_splatted_until_unix(now).is_none());
    assert!(
        db::tomato::get_user_splatted_until(&pool, guild_id, bob)
            .await
            .unwrap()
            .is_none()
    );

    // Switching to BasilOnly while splatted clears splatted_until AND blocks new splats.
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope, guild_id, bob, &future_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::get_user_splatted_until(&pool, guild_id, bob)
            .await
            .unwrap()
            .is_some()
    );
    db::tomato::set_play_mode(&pool, &scope, guild_id, bob, TomatoPlayMode::BasilOnly)
        .await
        .unwrap();
    let bob_cozy = db::tomato::get_stats(&pool, &scope, bob)
        .await
        .unwrap()
        .unwrap();
    assert!(bob_cozy.splatted_until.is_none());
    assert!(
        db::tomato::get_user_splatted_until(&pool, guild_id, bob)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !db::tomato::mark_user_splatted(&pool, &scope, guild_id, bob, &future_iso)
            .await
            .unwrap()
    );

    // Guild settings persist and clear `tomato_splatted_role_id`
    db::settings::set_tomato_splatted_role_id(&pool, 888, Some(999_123), false)
        .await
        .unwrap();
    let gs = db::settings::get_guild_settings(&pool, 888)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gs.tomato_splatted_role_id, Some(999_123));
    assert!(!gs.is_field_cleared("tomato_splatted_role_id"));

    db::settings::set_tomato_splatted_role_id(&pool, 888, None, true)
        .await
        .unwrap();
    let gs_disabled = db::settings::get_guild_settings(&pool, 888)
        .await
        .unwrap()
        .unwrap();
    assert!(gs_disabled.tomato_splatted_role_id.is_none());
    assert!(gs_disabled.is_field_cleared("tomato_splatted_role_id"));
}

fn resolved_guild_config_from_app(
    guild_id: u64,
    cfg: &wlm_discord_bot::config::AppConfig,
) -> wlm_discord_bot::db::guilds::ResolvedGuildConfig {
    let scope_key = db::networks::guild_scope_key(guild_id);
    wlm_discord_bot::db::guilds::ResolvedGuildConfig {
        guild_id,
        guild_name: None,
        icon_hash: None,
        is_active: true,
        is_primary: true,
        setup_completed_at: None,
        network_id: None,
        network_slug: None,
        network_name: None,
        tomato_scope_key: scope_key.clone(),
        privacy_scope_key: scope_key,
        share_tomato_economy: false,
        share_privacy_preferences: false,
        share_givebutter_supporters: true,
        bot_nickname: None,
        approval_enabled: false,
        approval_waiting_room_channel_id: cfg.approval_waiting_room_channel_id,
        approval_unapproved_role_id: cfg.approval_unapproved_role_id,
        approval_member_role_id: cfg.approval_member_role_id,
        pronoun_regex: cfg.pronoun_regex.clone(),
        pronoun_format_hint: None,
        welcome_wagon_enabled: false,
        welcome_wagon_role_id: cfg.welcome_wagon_role_id,
        welcome_new_in_town_role_id: cfg.welcome_new_in_town_role_id,
        welcome_wagon_report_channel_id: cfg.welcome_wagon_report_channel_id,
        welcome_celebration_channel_id: None,
        welcome_graduation_threshold: cfg.welcome_graduation_threshold,
        flag_moderator_role_ids: cfg.flag_moderator_role_ids.clone(),
        flag_notify_user_ids: cfg.flag_notify_user_ids.clone(),
        mod_log_channel_id: cfg.mod_log_channel_id,
        flag_alert_channel_id: cfg.flag_alert_channel_id,
        level_up_channel_id: None,
        level_up_announcements: true,
        level_up_overflow_only: false,
        sam_excluded_channel_ids: std::collections::HashSet::new(),
        sam_excluded_category_ids: std::collections::HashSet::new(),
        sam_report_channel_id: None,
        sam_digest_cadence: "off".to_string(),
        xp_excluded_channel_ids: std::collections::HashSet::new(),
        xp_excluded_category_ids: std::collections::HashSet::new(),
        tomato_splatted_role_id: None,
        tomato_splatted_role_enabled: true,
        tomato_splatted_role_disabled: false,
        tomato_chat_drops_enabled: true,
        busy_mode: "balanced".to_string(),
        busy_exempt_channel_ids: std::collections::HashSet::new(),
        busy_exempt_category_ids: std::collections::HashSet::new(),
        ..Default::default()
    }
}

#[test]
fn cosmetic_splatted_role_validator_enforces_safety_and_hierarchy() {
    use serenity::model::permissions::Permissions;
    use std::cmp::Reverse;
    use std::collections::HashMap;
    use wlm_discord_bot::bot::tomato_game::{
        is_reserved_splatted_role, validate_cosmetic_splatted_role_attrs,
    };
    use wlm_discord_bot::config::AppConfig;

    let guild_id = 1_000_000_000_000_000_001u64;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), "101".into());
    env.insert("APPROVAL_UNAPPROVED_ROLE_ID".into(), "102".into());
    env.insert("WELCOME_WAGON_ROLE_ID".into(), "103".into());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "104".into());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), "105,106".into());
    let cfg = resolved_guild_config_from_app(guild_id, &AppConfig::from_map(&env));

    let bot_top = Some((10i16, Reverse(200u64)));
    let cosmetic_role_id = 500u64;

    // Regular cosmetic role below the bot with zero (or harmless) permissions passes.
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            cosmetic_role_id,
            false,
            Permissions::empty(),
            1,
            bot_top,
            &cfg,
        )
        .is_ok()
    );
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            cosmetic_role_id,
            false,
            Permissions::ADD_REACTIONS,
            9,
            bot_top,
            &cfg,
        )
        .is_ok()
    );

    // @everyone and managed integration roles are rejected.
    assert!(is_reserved_splatted_role(guild_id, guild_id, &cfg));
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            guild_id,
            false,
            Permissions::empty(),
            0,
            bot_top,
            &cfg,
        )
        .is_err()
    );
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            cosmetic_role_id,
            true,
            Permissions::empty(),
            1,
            bot_top,
            &cfg,
        )
        .is_err()
    );

    // Reserved staff and onboarding roles are rejected.
    for reserved_id in [101u64, 102, 103, 104, 105, 106] {
        assert!(is_reserved_splatted_role(guild_id, reserved_id, &cfg));
        assert!(
            validate_cosmetic_splatted_role_attrs(
                guild_id,
                reserved_id,
                false,
                Permissions::empty(),
                1,
                bot_top,
                &cfg,
            )
            .is_err(),
            "reserved role {reserved_id} should be rejected"
        );
    }

    // Any privileged / moderation / management permission is rejected.
    for perm in [
        Permissions::ADMINISTRATOR,
        Permissions::MANAGE_GUILD,
        Permissions::MANAGE_ROLES,
        Permissions::MANAGE_CHANNELS,
        Permissions::KICK_MEMBERS,
        Permissions::BAN_MEMBERS,
        Permissions::MODERATE_MEMBERS,
        Permissions::MANAGE_MESSAGES,
        Permissions::MENTION_EVERYONE,
        Permissions::VIEW_AUDIT_LOG,
        Permissions::MANAGE_NICKNAMES,
    ] {
        assert!(
            validate_cosmetic_splatted_role_attrs(
                guild_id,
                cosmetic_role_id,
                false,
                perm,
                1,
                bot_top,
                &cfg,
            )
            .is_err(),
            "dangerous permission {perm:?} should be rejected"
        );
    }

    // Missing bot rank (cache not ready) or hierarchy equal/above bot is rejected.
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            cosmetic_role_id,
            false,
            Permissions::empty(),
            1,
            None,
            &cfg,
        )
        .is_err()
    );
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            cosmetic_role_id,
            false,
            Permissions::empty(),
            11,
            bot_top,
            &cfg,
        )
        .is_err()
    );
    // Equal position: smaller role ID sits higher in Discord's tie-breaker.
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            199,
            false,
            Permissions::empty(),
            10,
            bot_top,
            &cfg,
        )
        .is_err()
    );
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            200,
            false,
            Permissions::empty(),
            10,
            bot_top,
            &cfg,
        )
        .is_err()
    );
    assert!(
        validate_cosmetic_splatted_role_attrs(
            guild_id,
            201,
            false,
            Permissions::empty(),
            10,
            bot_top,
            &cfg,
        )
        .is_ok()
    );
}

#[test]
fn splatted_role_priority_overrides_cosmetic_roles_without_outranking_staff() {
    use poise::serenity_prelude::Permissions;
    use std::collections::HashMap;
    use wlm_discord_bot::bot::tomato_game::{
        GuildRoleRankInfo, compute_target_splatted_role_position,
    };
    use wlm_discord_bot::config::AppConfig;

    let guild_id = 9_999_000_000_000_000_001u64;
    let splatted_id = 500u64;
    let mut env = HashMap::new();
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), "101".into());
    env.insert("APPROVAL_UNAPPROVED_ROLE_ID".into(), "102".into());
    env.insert("WELCOME_WAGON_ROLE_ID".into(), "103".into());
    env.insert("WELCOME_NEW_IN_TOWN_ROLE_ID".into(), "104".into());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), "105".into());
    let cfg = resolved_guild_config_from_app(guild_id, &AppConfig::from_map(&env));

    let role = |id: u64, position: i16, permissions: Permissions, color: u32| GuildRoleRankInfo {
        id,
        position,
        permissions,
        color,
    };

    // 1. Typical layout: staff above bot (15), cosmetic & @Member roles below bot -> moves to 14.
    let typical_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(splatted_id, 1, Permissions::empty(), 0xEF4444),
        role(101, 5, Permissions::empty(), 0x22C55E), // @Member (colored)
        role(301, 10, Permissions::empty(), 0x3B82F6), // @Color: Blue
        role(302, 14, Permissions::empty(), 0xF59E0B), // @Level 50 Gold
        role(200, 15, Permissions::MANAGE_ROLES, 0),  // @WLM Bot
        role(103, 16, Permissions::empty(), 0x10B981), // @Welcome Wagon
        role(105, 18, Permissions::MODERATE_MEMBERS, 0x8B5CF6), // @Moderator
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &typical_roles,
            &cfg,
            false,
        ),
        Some(14)
    );
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &typical_roles,
            &cfg,
            true,
        ),
        Some(14)
    );

    // 2. Bot positioned ABOVE staff roles: must stay strictly below Welcome Wagon (12) & Moderator (15),
    //    while still overriding Level 50 (10), Booster (9), and @Member (5) -> moves to 11.
    let bot_above_staff_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(splatted_id, 1, Permissions::empty(), 0xEF4444),
        role(101, 5, Permissions::empty(), 0x22C55E), // @Member
        role(301, 9, Permissions::empty(), 0xF47FFF), // @Nitro Booster
        role(302, 10, Permissions::empty(), 0xF59E0B), // @Level 50 Gold
        role(103, 12, Permissions::empty(), 0x10B981), // @Welcome Wagon (staff ceiling)
        role(105, 15, Permissions::MODERATE_MEMBERS, 0x8B5CF6), // @Moderator (staff ceiling)
        role(200, 18, Permissions::ADMINISTRATOR, 0), // @WLM Bot
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(18),
            &bot_above_staff_roles,
            &cfg,
            false,
        ),
        Some(11)
    );

    // 3. Non-hierarchy helper permissions (e.g. MANAGE_EVENTS, MOVE_MEMBERS) do not trap Splatted at bottom.
    let helper_perm_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(splatted_id, 1, Permissions::empty(), 0xEF4444),
        role(
            401,
            2,
            Permissions::MANAGE_EVENTS | Permissions::MOVE_MEMBERS,
            0,
        ),
        role(302, 10, Permissions::empty(), 0xF59E0B),
        role(200, 15, Permissions::MANAGE_ROLES, 0),
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &helper_perm_roles,
            &cfg,
            false,
        ),
        Some(11)
    );

    // 4. Already above all colored cosmetic roles (only an uncolored ping role sits higher):
    //    `only_if_shadowed_by_colored = true` skips moving; `false` (fresh create) lifts to top.
    let uncolored_above_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(301, 8, Permissions::empty(), 0x3B82F6), // @Color: Blue
        role(splatted_id, 12, Permissions::empty(), 0xEF4444),
        role(305, 14, Permissions::empty(), 0), // @Ping: Announcements (uncolored)
        role(200, 15, Permissions::MANAGE_ROLES, 0), // @WLM Bot
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &uncolored_above_roles,
            &cfg,
            true,
        ),
        None
    );
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &uncolored_above_roles,
            &cfg,
            false,
        ),
        Some(14)
    );

    // 5. Already at top safe slot -> returns None (no redundant API call).
    let already_top_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(301, 8, Permissions::empty(), 0x3B82F6),
        role(splatted_id, 14, Permissions::empty(), 0xEF4444),
        role(200, 15, Permissions::MANAGE_ROLES, 0),
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(15),
            &already_top_roles,
            &cfg,
            false,
        ),
        None
    );

    // 6. Equal position tie-break at pos 1 (older colored role ID 100 beats newer splatted ID 500) -> moves to 2.
    let tied_pos_one = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(100, 1, Permissions::empty(), 0x3B82F6),
        role(splatted_id, 1, Permissions::empty(), 0xEF4444),
        role(200, 5, Permissions::MANAGE_ROLES, 0),
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(5),
            &tied_pos_one,
            &cfg,
            true,
        ),
        Some(2)
    );

    // 7. No room below bot (bot at pos 1) or missing bot rank -> never targets pos 0.
    let cramped_roles = vec![
        role(guild_id, 0, Permissions::empty(), 0),
        role(splatted_id, 1, Permissions::empty(), 0xEF4444),
        role(200, 1, Permissions::MANAGE_ROLES, 0),
    ];
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            Some(1),
            &cramped_roles,
            &cfg,
            false,
        ),
        None
    );
    assert_eq!(
        compute_target_splatted_role_position(
            guild_id,
            splatted_id,
            None,
            &typical_roles,
            &cfg,
            false,
        ),
        None
    );
}

#[test]
fn command_registry_includes_basil_and_caprese_within_discord_limits() {
    let cmds = all_commands();
    let names: Vec<&str> = cmds.iter().map(|c| &*c.name).collect();
    assert!(names.contains(&"basil"), "missing /basil command");
    assert!(names.contains(&"splatted"), "missing /splatted command");
    assert!(names.contains(&"caprese"), "missing /caprese command");
    assert!(names.contains(&"tomato-optout"));
    assert!(cmds.len() <= 100);
}

#[tokio::test]
async fn is_reserved_splatted_role_protects_supporter_role() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode, header};
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;

    let pool = test_pool().await;
    let guild_id = 111_222u64;
    let supporter_role_id = 777_888_999u64;
    let cosmetic_role_id = 555_666u64;
    let mut env = std::collections::HashMap::new();
    env.insert("GUILD_ID".to_string(), guild_id.to_string());
    env.insert(
        "SUPPORTER_ROLE_ID".to_string(),
        supporter_role_id.to_string(),
    );
    env.insert(
        "SESSION_SECRET".to_string(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".to_string(),
    );
    let cfg = wlm_discord_bot::config::AppConfig::from_map(&env);
    let mut gcfg = resolved_guild_config_from_app(guild_id, &cfg);
    gcfg.tomato_splatted_role_id = Some(cosmetic_role_id);

    // Symmetrically, Supporter role validation protects the configured Splatted role.
    assert!(wlm_discord_bot::bot::donations::is_reserved_supporter_role(
        guild_id,
        cosmetic_role_id,
        &gcfg,
        None,
    ));
    assert!(
        !wlm_discord_bot::bot::donations::is_reserved_supporter_role(
            guild_id,
            supporter_role_id,
            &gcfg,
            None,
        )
    );

    // And PUT /api/config rejects selecting the configured Supporter role as the Splatted role.
    let state = wlm_discord_bot::state::AppState::new(pool, cfg, vec![], CancellationToken::new());
    let admin_cookie =
        common::create_signed_session_cookie(&state, "sess-sup-splat", 5001, true, true, true)
            .await;
    let router = wlm_discord_bot::api::build_router(state);

    let reject_supporter = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 50,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": supporter_role_id.to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reject_supporter.status(), StatusCode::BAD_REQUEST);

    // A non-reserved cosmetic role passes reserved-role validation and reaches the offline guard (503).
    let allow_cosmetic = router
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 50,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": cosmetic_role_id.to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allow_cosmetic.status(), StatusCode::SERVICE_UNAVAILABLE);
}
