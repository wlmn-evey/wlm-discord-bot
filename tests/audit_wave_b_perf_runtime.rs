mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use dashmap::DashMap;
use tokio_util::sync::CancellationToken;

use wlm_discord_bot::api::auth::StaffCapabilities;
use wlm_discord_bot::bot::busy::{ACTIVITY_WINDOW, record_activity_sample};
use wlm_discord_bot::bot::levels::exclusions::{
    THREAD_PARENT_CACHE_MAX_ENTRIES, THREAD_PARENT_CACHE_TTL, cleanup_thread_parent_cache_channels,
    insert_thread_parent_cache_entry_at, thread_parent_cache_contains, thread_parent_cache_len,
};
use wlm_discord_bot::bot::levels::reactions::record_reaction_xp_outcome_cooldown;
use wlm_discord_bot::bot::levels::voice::{
    flush_all_sessions_on_shutdown, pending_departed_voice_settlement_count,
    record_pending_departed_voice_settlement,
};
use wlm_discord_bot::bot::levels::{
    MAX_NEGATIVE_XP_COOLDOWN_SECS, negative_xp_cooldown, record_message_xp_outcome_cooldown,
};
use wlm_discord_bot::bot::{
    cleanup_departed_guild_state, should_sync_member_staff_session, shutdown_runtime_gracefully,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::goose::{GooseSpawnSource, UpdateGooseSettings};
use wlm_discord_bot::db::xp_ledger::{PassiveXpAwardInput, UpdateXpSettingsInput, XpSource};
use wlm_discord_bot::state::{
    AppState, MAX_CHANNEL_ACTIVITY_ENTRIES, MAX_WAITING_ROOM_GREETING_ENTRIES,
    PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES, VoiceXpSession, current_epoch_secs,
    ensure_bounded_throttled_capacity_at, try_acquire_prune_window_at,
};

use common::test_pool;

const TEST_GUILD_A: u64 = 1_382_491_029_384_756_289;
const TEST_GUILD_B: u64 = 1_382_491_029_384_756_290;

static STATIC_MAP_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static NEXT_TEST_EPOCH_OFFSET: AtomicU64 = AtomicU64::new(1_000);

fn next_monotonic_test_epoch() -> u64 {
    current_epoch_secs() + NEXT_TEST_EPOCH_OFFSET.fetch_add(1_000, Ordering::SeqCst)
}

fn build_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), TEST_GUILD_A.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-b-perf-runtime-test-secret-with-more-than-32-chars-012345".into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn negative_xp_and_reaction_cooldowns_recorded_on_awarded_false() {
    let pool = test_pool().await;
    let state = build_state(pool.clone());
    let uid_msg = 501_000_000_001u64;
    let uid_react = 501_000_000_002u64;
    let now_utc = Utc::now();

    // 1. Message XP hits daily cap -> second award returns `awarded == false` (`capped == true`).
    let first_msg = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_A,
            user_id: uid_msg,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 20,
            cooldown_seconds: None,
            reason: "Chat message XP",
            idempotency_key: Some("wave_b:msg:1"),
            now: now_utc,
        },
    )
    .await
    .unwrap();
    assert!(first_msg.awarded);

    let second_msg = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_A,
            user_id: uid_msg,
            source: XpSource::Message,
            amount: 20,
            daily_cap: 20,
            cooldown_seconds: None,
            reason: "Chat message XP",
            idempotency_key: Some("wave_b:msg:2"),
            now: now_utc,
        },
    )
    .await
    .unwrap();
    assert!(!second_msg.awarded);
    assert!(second_msg.capped);

    // Even when `awarded == false`, message cooldown MUST be recorded (capped at 60s for long configs).
    let t0 = Instant::now();
    let long_cfg = Duration::from_secs(3_600);
    record_message_xp_outcome_cooldown(
        &state,
        TEST_GUILD_A,
        uid_msg,
        t0,
        long_cfg,
        second_msg.awarded,
    );
    assert!(
        state.is_xp_cooldown_active(TEST_GUILD_A, uid_msg, t0 + Duration::from_secs(30)),
        "daily-capped chatter must remain on in-memory cooldown so spam cannot hit Postgres"
    );
    assert!(
        !state.is_xp_cooldown_active(
            TEST_GUILD_A,
            uid_msg,
            t0 + Duration::from_secs(MAX_NEGATIVE_XP_COOLDOWN_SECS + 1)
        ),
        "negative cooldown must be capped at 60s for responsive opt-in/midnight recovery"
    );

    // Full cooldown applies when `awarded == true`.
    record_message_xp_outcome_cooldown(&state, TEST_GUILD_A, uid_msg, t0, long_cfg, true);
    assert!(state.is_xp_cooldown_active(TEST_GUILD_A, uid_msg, t0 + Duration::from_secs(1_800)));

    // 2. Reaction toggle hits idempotency deduplication -> `awarded == false` (`deduplicated == true`).
    let first_react = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_A,
            user_id: uid_react,
            source: XpSource::Reaction,
            amount: 5,
            daily_cap: 300,
            cooldown_seconds: None,
            reason: "Reaction XP",
            idempotency_key: Some("wave_b:react:toggle:1"),
            now: now_utc,
        },
    )
    .await
    .unwrap();
    assert!(first_react.awarded);

    let toggled_react = db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_A,
            user_id: uid_react,
            source: XpSource::Reaction,
            amount: 5,
            daily_cap: 300,
            cooldown_seconds: None,
            reason: "Reaction XP",
            idempotency_key: Some("wave_b:react:toggle:1"),
            now: now_utc,
        },
    )
    .await
    .unwrap();
    assert!(!toggled_react.awarded);
    assert!(toggled_react.deduplicated);

    let react_cd = Duration::from_secs(30);
    assert_eq!(negative_xp_cooldown(react_cd), Duration::from_secs(30));
    record_reaction_xp_outcome_cooldown(
        &state,
        TEST_GUILD_A,
        uid_react,
        t0,
        react_cd,
        toggled_react.awarded,
    );
    assert!(
        state.is_xp_reaction_cooldown_active(TEST_GUILD_A, uid_react, t0 + Duration::from_secs(15)),
        "toggling reaction with awarded==false must record in-memory reaction cooldown"
    );
    assert!(!state.is_xp_reaction_cooldown_active(
        TEST_GUILD_A,
        uid_react,
        t0 + Duration::from_secs(31)
    ));
}

#[tokio::test]
async fn hot_path_ttl_caches_hit_and_invalidate_on_writes_and_staff_cap_diff_skips_noop_sync() {
    let pool = test_pool().await;
    let state = build_state(pool.clone());

    // 1. `xp_settings_cached` caches defaults (reaction_xp_enabled == false) and refreshes after invalidation.
    let initial_xp = state.xp_settings_cached(TEST_GUILD_A).await.unwrap();
    assert!(!initial_xp.reaction_xp_enabled);

    db::xp_ledger::upsert_xp_settings(
        &pool,
        TEST_GUILD_A,
        &UpdateXpSettingsInput {
            message_xp_enabled: true,
            message_xp_min: 10,
            message_xp_max: 25,
            message_cooldown_seconds: 60,
            message_min_length: 1,
            message_daily_cap: 1500,
            voice_xp_enabled: true,
            voice_xp_per_interval: 15,
            voice_interval_minutes: 5,
            voice_daily_cap: 500,
            voice_min_channel_members: 2,
            reaction_xp_enabled: true,
            reaction_xp_min: 2,
            reaction_xp_max: 5,
            reaction_cooldown_seconds: 30,
            reaction_daily_cap: 300,
            admin_daily_award_cap: 10_000,
            excluded_role_ids: vec![],
        },
    )
    .await
    .unwrap();

    // Still cached until explicitly invalidated (proving zero DB round-trip on hot cache hit).
    let cached_xp = state.xp_settings_cached(TEST_GUILD_A).await.unwrap();
    assert!(!cached_xp.reaction_xp_enabled);

    state.invalidate_xp_settings(TEST_GUILD_A);
    let refreshed_xp = state.xp_settings_cached(TEST_GUILD_A).await.unwrap();
    assert!(refreshed_xp.reaction_xp_enabled);
    assert!(refreshed_xp.voice_xp_enabled);

    // 2. `xp_role_multipliers_cached` caches and invalidates cleanly.
    let initial_mults = state
        .xp_role_multipliers_cached(TEST_GUILD_A)
        .await
        .unwrap();
    assert!(initial_mults.is_empty());

    db::xp_ledger::upsert_role_multiplier(&pool, TEST_GUILD_A, 999_001, 2.0)
        .await
        .unwrap();
    assert!(
        state
            .xp_role_multipliers_cached(TEST_GUILD_A)
            .await
            .unwrap()
            .is_empty(),
        "multipliers should remain cached prior to invalidation"
    );
    state.invalidate_xp_role_multipliers(TEST_GUILD_A);
    let refreshed_mults = state
        .xp_role_multipliers_cached(TEST_GUILD_A)
        .await
        .unwrap();
    assert_eq!(refreshed_mults.len(), 1);
    assert_eq!(refreshed_mults[0].role_id, 999_001);

    // 3. `goose_active_rampage_cached` caches `None` when idle and refreshes after invalidation.
    assert!(
        state
            .goose_active_rampage_cached(TEST_GUILD_A)
            .await
            .unwrap()
            .is_none()
    );
    let gsettings = db::goose::upsert_settings(
        &pool,
        TEST_GUILD_A,
        &UpdateGooseSettings {
            enabled: Some(true),
            channel_id: None,
            spawn_chance: None,
            base_duration_minutes: None,
            max_duration_minutes: None,
            feed_cooldown_seconds: None,
            action_interval_min_minutes: None,
            action_interval_max_minutes: None,
            ammo_expiry_hours: None,
            footprints_enabled: None,
            new_member_bonus_enabled: None,
        },
    )
    .await
    .unwrap();
    let rampage = db::goose::create_rampage(
        &pool,
        TEST_GUILD_A,
        "Honkzilla",
        777_001,
        GooseSpawnSource::AdminForce,
        Some(888_001),
        &gsettings,
        Utc::now(),
        0.5,
    )
    .await
    .unwrap();

    // Negative (`None`) cache entry still serves without touching DB until invalidated.
    assert!(
        state
            .goose_active_rampage_cached(TEST_GUILD_A)
            .await
            .unwrap()
            .is_none()
    );
    state.invalidate_goose_active_rampage(TEST_GUILD_A);
    let active_cached = state
        .goose_active_rampage_cached(TEST_GUILD_A)
        .await
        .unwrap()
        .expect("active rampage must be visible immediately after invalidation");
    assert_eq!(active_cached.id, rampage.id);

    // 4. `should_sync_member_staff_session` skips DB writes when staff capabilities are unchanged.
    let regular = StaffCapabilities::default();
    let moderator = StaffCapabilities {
        is_admin: false,
        is_moderator: true,
        is_welcome_wagon: false,
    };
    assert!(!should_sync_member_staff_session(Some(regular), regular));
    assert!(!should_sync_member_staff_session(
        Some(moderator),
        moderator
    ));
    assert!(should_sync_member_staff_session(Some(regular), moderator));
    assert!(should_sync_member_staff_session(Some(moderator), regular));
    assert!(should_sync_member_staff_session(None, regular));
}

#[tokio::test]
async fn bounded_throttled_dashmap_eviction_and_public_qa_view_debounce() {
    let pool = test_pool().await;
    let state = build_state(pool);

    // 1. Lock-free `AtomicU64` prune throttle fires at most once per window.
    let last_prune = AtomicU64::new(0);
    assert!(try_acquire_prune_window_at(&last_prune, 1_000, 20));
    for epoch in 1_001..1_020 {
        assert!(
            !try_acquire_prune_window_at(&last_prune, epoch, 20),
            "prune sweep must be throttled during the 20s window (epoch={epoch})"
        );
    }
    assert!(try_acquire_prune_window_at(&last_prune, 1_020, 20));

    // 2. Bounded + throttled capacity enforces hard cap even while prune window is closed,
    //    then runs full TTL prune + 25% trim once the throttle window reopens.
    let map: DashMap<u64, Instant> = DashMap::new();
    let prune_epoch = AtomicU64::new(0);
    let base = Instant::now();
    let ttl = Duration::from_secs(60);
    let max_entries = 16;

    // Seed 16 unexpired entries, opening the prune window at epoch 2000.
    for i in 0..16u64 {
        let ts = base + Duration::from_millis(i);
        ensure_bounded_throttled_capacity_at(
            &map,
            &i,
            &prune_epoch,
            2_000,
            20,
            8,
            max_entries,
            |v| ts.saturating_duration_since(*v) < ttl,
            |v| *v,
        );
        map.insert(i, ts);
    }
    assert_eq!(map.len(), max_entries);

    // Flood 40 more unique keys while inside the 20s throttle window (epoch=2005):
    // map MUST stay <= max_entries via O(1) sampled eviction without advancing prune_epoch.
    for i in 16..56u64 {
        let ts = base + Duration::from_millis(i);
        ensure_bounded_throttled_capacity_at(
            &map,
            &i,
            &prune_epoch,
            2_005,
            20,
            8,
            max_entries,
            |v| ts.saturating_duration_since(*v) < ttl,
            |v| *v,
        );
        map.insert(i, ts);
        assert!(
            map.len() <= max_entries,
            "hard cap violated during throttled flood (len={})",
            map.len()
        );
    }
    assert_eq!(prune_epoch.load(Ordering::Relaxed), 2_000);

    // After TTL + prune window elapse, a single sweep clears all expired entries.
    let expired_check = base + Duration::from_secs(120);
    ensure_bounded_throttled_capacity_at(
        &map,
        &999,
        &prune_epoch,
        2_025,
        20,
        8,
        max_entries,
        |v| expired_check.saturating_duration_since(*v) < ttl,
        |v| *v,
    );
    assert_eq!(map.len(), 0);
    assert_eq!(prune_epoch.load(Ordering::Relaxed), 2_025);

    // 3. `public_qa_view_debounce`: when saturated at 4,000 entries, throttled GETs fail fast
    //    in O(1) without growing or repeatedly sweeping; after TTL + throttle window, expired
    //    entries are reclaimed and new views are accepted again.
    let qa_now = Instant::now();
    let qa_window = Duration::from_secs(60);
    for i in 0..PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES {
        state.public_qa_view_debounce.insert(
            (TEST_GUILD_A, 1, format!("a:10.0.{}.{}", i / 256, i % 256)),
            qa_now,
        );
    }
    assert_eq!(
        state.public_qa_view_debounce.len(),
        PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES
    );

    // First saturated miss runs one prune sweep at epoch=5000 (all live -> still full -> returns false).
    assert!(!state.try_record_public_qa_view_at(
        TEST_GUILD_A,
        1,
        "a:198.51.100.1".to_string(),
        qa_now + Duration::from_secs(1),
        5_000,
        qa_window,
    ));
    // Subsequent unauthenticated bursts inside the 20s throttle window also fail fast without growing.
    for offset in 2..15u64 {
        assert!(!state.try_record_public_qa_view_at(
            TEST_GUILD_A,
            1,
            format!("a:198.51.100.{offset}"),
            qa_now + Duration::from_secs(offset),
            5_000 + offset,
            qa_window,
        ));
    }
    assert_eq!(
        state.public_qa_view_debounce.len(),
        PUBLIC_QA_VIEW_CACHE_MAX_ENTRIES
    );

    // Once both the 60s view TTL and the 20s prune throttle elapse, expired entries are pruned
    // and the new view is admitted cleanly.
    assert!(state.try_record_public_qa_view_at(
        TEST_GUILD_A,
        1,
        "a:203.0.113.9".to_string(),
        qa_now + Duration::from_secs(65),
        5_065,
        qa_window,
    ));
    assert_eq!(state.public_qa_view_debounce.len(), 1);

    // 4. `waiting_room_greetings` and `channel_activity` respect their hard entry caps.
    for uid in 0..(MAX_WAITING_ROOM_GREETING_ENTRIES as u64 + 64) {
        state.record_waiting_room_greeting(TEST_GUILD_A, uid, 100, uid + 1, qa_now);
    }
    assert!(state.waiting_room_greetings.len() <= MAX_WAITING_ROOM_GREETING_ENTRIES);

    for ch in 0..(MAX_CHANNEL_ACTIVITY_ENTRIES as u64 + 64) {
        record_activity_sample(&state, ch, 1, qa_now);
    }
    assert!(state.channel_activity.len() <= MAX_CHANNEL_ACTIVITY_ENTRIES);
    assert_eq!(ACTIVITY_WINDOW, Duration::from_secs(60));
}

#[tokio::test]
async fn guild_delete_cleanup_purges_guild_channel_and_static_runtime_state() {
    let _static_guard = STATIC_MAP_TEST_LOCK.lock().await;
    let pool = test_pool().await;
    let state = build_state(pool);
    let now_inst = Instant::now();
    let now_utc = Utc::now();
    let epoch = next_monotonic_test_epoch();

    let ch_a1 = 910_000_000_001u64;
    let ch_a2 = 910_000_000_002u64;
    let thread_a = 910_000_000_003u64;
    let child_thread_a = 910_000_000_004u64;
    let ch_b1 = 920_000_000_001u64;
    let thread_b = 920_000_000_002u64;

    // Warm guild-keyed caches and runtime maps for BOTH Guild A (departing) and Guild B (staying).
    let _ = state.guild_config(TEST_GUILD_A).await;
    let _ = state.guild_config(TEST_GUILD_B).await;
    let _ = state.xp_settings_cached(TEST_GUILD_A).await;
    let _ = state.xp_settings_cached(TEST_GUILD_B).await;
    let _ = state.xp_role_multipliers_cached(TEST_GUILD_A).await;
    let _ = state.xp_role_multipliers_cached(TEST_GUILD_B).await;
    let _ = state.goose_active_rampage_cached(TEST_GUILD_A).await;
    let _ = state.goose_active_rampage_cached(TEST_GUILD_B).await;
    let _ = state.goose_settings_cached(TEST_GUILD_A).await;
    let _ = state.goose_settings_cached(TEST_GUILD_B).await;

    state.record_xp_cooldown(TEST_GUILD_A, 10, now_inst, Duration::from_secs(60));
    state.record_xp_cooldown(TEST_GUILD_B, 10, now_inst, Duration::from_secs(60));
    state.record_xp_reaction_cooldown(TEST_GUILD_A, 10, now_inst, Duration::from_secs(30));
    state.record_xp_reaction_cooldown(TEST_GUILD_B, 10, now_inst, Duration::from_secs(30));
    state.record_waiting_room_greeting(TEST_GUILD_A, 10, ch_a1, 1, now_inst);
    state.record_waiting_room_greeting(TEST_GUILD_B, 10, ch_b1, 2, now_inst);
    state
        .public_qa_view_debounce
        .insert((TEST_GUILD_A, 1, "u:1".into()), now_inst);
    state
        .public_qa_view_debounce
        .insert((TEST_GUILD_B, 1, "u:1".into()), now_inst);

    // Populate all 6 channel-keyed AppState maps for Guild A and Guild B.
    state.caprese_active_channels.insert(ch_a1);
    state.caprese_active_channels.insert(ch_b1);
    state
        .caprese_channel_cooldowns
        .insert(ch_a1, now_inst + Duration::from_secs(60));
    state
        .caprese_channel_cooldowns
        .insert(ch_b1, now_inst + Duration::from_secs(60));
    record_activity_sample(&state, ch_a1, 10, now_inst);
    record_activity_sample(&state, ch_b1, 10, now_inst);
    state
        .busy_notice_cooldowns
        .insert(ch_a2, now_inst + Duration::from_secs(30));
    state
        .busy_notice_cooldowns
        .insert(ch_b1, now_inst + Duration::from_secs(30));
    state
        .busy_tomato_channel_cooldowns
        .insert(ch_a2, now_inst + Duration::from_secs(20));
    state
        .busy_tomato_channel_cooldowns
        .insert(ch_b1, now_inst + Duration::from_secs(20));
    state.record_goose_footprint_cooldown(ch_a1, now_inst, Duration::from_secs(60));
    state.record_goose_footprint_cooldown(ch_b1, now_inst, Duration::from_secs(60));

    // Populate static maps: `THREAD_PARENT_CACHE` (direct channel/thread + child referencing parent)
    // and `PENDING_DEPARTED_VOICE_SETTLEMENTS`.
    insert_thread_parent_cache_entry_at(thread_a, Some(ch_a1), now_inst, epoch);
    insert_thread_parent_cache_entry_at(child_thread_a, Some(ch_a2), now_inst, epoch);
    insert_thread_parent_cache_entry_at(thread_b, Some(ch_b1), now_inst, epoch);

    record_pending_departed_voice_settlement(
        TEST_GUILD_A,
        42,
        VoiceXpSession {
            channel_id: ch_a1,
            started_at_utc: now_utc - ChronoDuration::minutes(10),
            last_settled_at_utc: now_utc - ChronoDuration::minutes(10),
            intervals_awarded: 0,
        },
        now_utc,
        vec![],
        1,
    );
    record_pending_departed_voice_settlement(
        TEST_GUILD_B,
        42,
        VoiceXpSession {
            channel_id: ch_b1,
            started_at_utc: now_utc - ChronoDuration::minutes(10),
            last_settled_at_utc: now_utc - ChronoDuration::minutes(10),
            intervals_awarded: 0,
        },
        now_utc,
        vec![],
        1,
    );

    // Execute `GuildDelete` cleanup for Guild A.
    cleanup_departed_guild_state(&state, TEST_GUILD_A, &[ch_a1, ch_a2, thread_a]);

    // Guild A guild-keyed, channel-keyed, and static entries must all be gone.
    assert!(!state.xp_cooldowns.contains_key(&(TEST_GUILD_A, 10)));
    assert!(
        !state
            .xp_reaction_cooldowns
            .contains_key(&(TEST_GUILD_A, 10))
    );
    assert!(
        !state
            .waiting_room_greetings
            .contains_key(&(TEST_GUILD_A, 10))
    );
    assert!(
        !state
            .public_qa_view_debounce
            .contains_key(&(TEST_GUILD_A, 1, "u:1".into()))
    );
    assert!(!state.caprese_active_channels.contains(&ch_a1));
    assert!(!state.caprese_channel_cooldowns.contains_key(&ch_a1));
    assert!(!state.channel_activity.contains_key(&ch_a1));
    assert!(!state.busy_notice_cooldowns.contains_key(&ch_a2));
    assert!(!state.busy_tomato_channel_cooldowns.contains_key(&ch_a2));
    assert!(!state.goose_footprint_cooldowns.contains_key(&ch_a1));
    assert!(!thread_parent_cache_contains(thread_a));
    assert!(
        !thread_parent_cache_contains(child_thread_a),
        "threads whose parent_id belonged to the departed guild must also be purged"
    );
    assert_eq!(pending_departed_voice_settlement_count(TEST_GUILD_A), 0);

    // Guild B must remain completely intact.
    assert!(state.xp_cooldowns.contains_key(&(TEST_GUILD_B, 10)));
    assert!(
        state
            .xp_reaction_cooldowns
            .contains_key(&(TEST_GUILD_B, 10))
    );
    assert!(
        state
            .waiting_room_greetings
            .contains_key(&(TEST_GUILD_B, 10))
    );
    assert!(
        state
            .public_qa_view_debounce
            .contains_key(&(TEST_GUILD_B, 1, "u:1".into()))
    );
    assert!(state.caprese_active_channels.contains(&ch_b1));
    assert!(state.caprese_channel_cooldowns.contains_key(&ch_b1));
    assert!(state.channel_activity.contains_key(&ch_b1));
    assert!(state.busy_notice_cooldowns.contains_key(&ch_b1));
    assert!(state.busy_tomato_channel_cooldowns.contains_key(&ch_b1));
    assert!(state.goose_footprint_cooldowns.contains_key(&ch_b1));
    assert!(thread_parent_cache_contains(thread_b));
    assert_eq!(pending_departed_voice_settlement_count(TEST_GUILD_B), 1);

    // Tidy Guild B static entries after test.
    cleanup_departed_guild_state(&state, TEST_GUILD_B, &[ch_b1, thread_b]);
}

#[tokio::test]
async fn thread_parent_cache_prunes_and_bounds_catch_all_none_entries() {
    let _static_guard = STATIC_MAP_TEST_LOCK.lock().await;
    let base = Instant::now();
    let epoch0 = next_monotonic_test_epoch();
    let start_id = 880_000_000_000u64;
    let total = THREAD_PARENT_CACHE_MAX_ENTRIES as u64 + 300;
    let mut inserted_ids = Vec::with_capacity(total as usize);

    // Insert >4,096 `parent_id = None` entries (matching the catch-all `Ok(_)` arm in exclusions.rs).
    for offset in 0..total {
        let cid = start_id + offset;
        inserted_ids.push(cid);
        insert_thread_parent_cache_entry_at(
            cid,
            None,
            base + Duration::from_millis(offset),
            epoch0,
        );
        assert!(
            thread_parent_cache_len() <= THREAD_PARENT_CACHE_MAX_ENTRIES,
            "THREAD_PARENT_CACHE exceeded hard cap {} on Ok(_) insert #{offset} (len={})",
            THREAD_PARENT_CACHE_MAX_ENTRIES,
            thread_parent_cache_len()
        );
    }

    // After TTL + prune throttle window elapse, a single insert prunes all expired `None` entries.
    let future_inst = base + THREAD_PARENT_CACHE_TTL + Duration::from_secs(60);
    let fresh_id = start_id + total + 1;
    inserted_ids.push(fresh_id);
    insert_thread_parent_cache_entry_at(fresh_id, None, future_inst, epoch0 + 100);
    assert!(thread_parent_cache_contains(fresh_id));
    assert!(!thread_parent_cache_contains(start_id));

    // Clean up our synthetic IDs.
    cleanup_thread_parent_cache_channels(&inserted_ids);
    assert!(!thread_parent_cache_contains(fresh_id));
}

#[tokio::test]
async fn task_tracker_graceful_shutdown_drains_tasks_and_flushes_voice_sessions() {
    let _static_guard = STATIC_MAP_TEST_LOCK.lock().await;
    let pool = test_pool().await;
    let state = build_state(pool.clone());
    let guild_id = TEST_GUILD_A;
    let active_uid = 601_000_000_001u64;
    let departed_uid = 601_000_000_002u64;

    // Enable Voice XP (15 XP per 5-minute interval).
    db::xp_ledger::upsert_xp_settings(
        &pool,
        guild_id,
        &UpdateXpSettingsInput {
            message_xp_enabled: true,
            message_xp_min: 15,
            message_xp_max: 25,
            message_cooldown_seconds: 60,
            message_min_length: 1,
            message_daily_cap: 1500,
            voice_xp_enabled: true,
            voice_xp_per_interval: 15,
            voice_interval_minutes: 5,
            voice_daily_cap: 500,
            voice_min_channel_members: 2,
            reaction_xp_enabled: false,
            reaction_xp_min: 2,
            reaction_xp_max: 5,
            reaction_cooldown_seconds: 30,
            reaction_daily_cap: 300,
            admin_daily_award_cap: 10_000,
            excluded_role_ids: vec![],
        },
    )
    .await
    .unwrap();
    state.invalidate_xp_settings(guild_id);

    let now_utc = Utc::now();

    // Seed 1 active voice session with 12 minutes elapsed (2 full 5m intervals -> 30 XP).
    state.voice_xp_sessions.insert(
        (guild_id, active_uid),
        VoiceXpSession {
            channel_id: 700_001,
            started_at_utc: now_utc - ChronoDuration::minutes(12),
            last_settled_at_utc: now_utc - ChronoDuration::minutes(12),
            intervals_awarded: 0,
        },
    );

    // Seed 1 pending departed voice settlement with 6 minutes elapsed (1 full 5m interval -> 15 XP).
    record_pending_departed_voice_settlement(
        guild_id,
        departed_uid,
        VoiceXpSession {
            channel_id: 700_001,
            started_at_utc: now_utc - ChronoDuration::minutes(8),
            last_settled_at_utc: now_utc - ChronoDuration::minutes(8),
            intervals_awarded: 0,
        },
        now_utc - ChronoDuration::minutes(2),
        vec![],
        1,
    );

    // Spawn 2 tracked background tasks simulating in-flight shutdown cleanup work.
    let task_a_done = Arc::new(AtomicBool::new(false));
    let task_b_done = Arc::new(AtomicBool::new(false));

    {
        let shutdown = state.shutdown.clone();
        let done = Arc::clone(&task_a_done);
        state.spawn_tracked(async move {
            shutdown.cancelled().await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            done.store(true, Ordering::SeqCst);
        });
    }
    {
        let shutdown = state.shutdown.clone();
        let done = Arc::clone(&task_b_done);
        state.spawn_tracked(async move {
            shutdown.cancelled().await;
            tokio::time::sleep(Duration::from_millis(80)).await;
            done.store(true, Ordering::SeqCst);
        });
    }

    assert_eq!(state.tasks.len(), 2);

    // Execute graceful shutdown sequence (cancel -> flush voice -> close -> wait).
    let drained = shutdown_runtime_gracefully(&state, Duration::from_secs(5)).await;
    assert!(
        drained,
        "all tracked background tasks must drain cleanly before timeout"
    );
    assert!(state.shutdown.is_cancelled());
    assert!(state.tasks.is_closed());
    assert!(state.tasks.is_empty());
    assert!(
        task_a_done.load(Ordering::SeqCst),
        "tracked task A must finish post-cancel cleanup before shutdown returns"
    );
    assert!(
        task_b_done.load(Ordering::SeqCst),
        "tracked task B must finish post-cancel cleanup before shutdown returns"
    );

    // In-memory voice state must be empty and PostgreSQL must hold the settled XP.
    assert!(state.voice_xp_sessions.is_empty());
    assert_eq!(pending_departed_voice_settlement_count(guild_id), 0);

    let active_user = db::levels::get_user(&pool, active_uid, guild_id)
        .await
        .unwrap()
        .expect("active voice user must have flushed XP in PostgreSQL");
    assert_eq!(active_user.xp, 30);

    let departed_user = db::levels::get_user(&pool, departed_uid, guild_id)
        .await
        .unwrap()
        .expect("pending departed voice user must have flushed XP in PostgreSQL");
    assert_eq!(departed_user.xp, 15);

    // Repeated shutdown flush is an idempotent no-op.
    assert_eq!(flush_all_sessions_on_shutdown(&state).await, 0);
}
