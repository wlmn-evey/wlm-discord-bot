mod common;

use std::collections::HashMap;

use chrono::{Duration, Utc};
use serde_json::json;
use serenity::model::channel::{ChannelType, Message};
use serenity::model::id::{GenericChannelId, GuildId, MessageId, UserId};
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;

use wlm_discord_bot::bot::approval::{
    OnboardOutcome, onboard_unapproved_member, reconcile_missed_joins_once,
    run_pronoun_enforcement_once,
};
use wlm_discord_bot::bot::automod::evaluate_and_enforce_message_with_handles;
use wlm_discord_bot::bot::goose::maybe_trigger_natural_spawn;
use wlm_discord_bot::bot::levels::{
    announce_passive_level_up, grant_level_rewards_with_handles, preview_level_rewards_with_handles,
};
use wlm_discord_bot::bot::rehearsal::{
    EVENT_AUTOMOD_TRIGGER, EVENT_LEVEL_UP, EVENT_MEMBER_JOIN, EVENT_MISSED_JOIN_RECONCILE,
    EVENT_PRONOUN_ENFORCEMENT, EVENT_WELCOME_CHECKIN, EVENT_WELCOME_GRADUATION, SEVERITY_ACTION,
    SEVERITY_CIRCUIT_BREAKER, SEVERITY_WARNING, format_rehearsal_diagnostic_line,
};
use wlm_discord_bot::bot::welcome_wagon::{
    run_checkin_dm_tick_for_guild, run_falling_off_sweep_once, run_suggest_graduates_once,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::automod::AutomodRuleInput;
use wlm_discord_bot::db::goose::{GooseSpawnSource, UpdateGooseSettings};
use wlm_discord_bot::db::onboarding::checkins::UpdateCheckinSettingsInput;
use wlm_discord_bot::db::rehearsal::{NewStagedAction, ShadowEventFilter};
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, mock_discord_channel, mock_discord_member,
    mock_discord_role, test_pool,
};

const GUILD_ID: u64 = 1_520_000_000_000_000_001;
const BOT_UID: u64 = 1_520_000_000_000_000_900;
const OWNER_UID: u64 = 1_520_000_000_000_000_901;

const ROLE_BOT: u64 = 1_520_000_000_000_001_000;
const ROLE_MEMBER: u64 = 1_520_000_000_000_001_001;
const ROLE_UNAPPROVED: u64 = 1_520_000_000_000_001_002;
const ROLE_WW_HOST: u64 = 1_520_000_000_000_001_003;
const ROLE_NEW_IN_TOWN: u64 = 1_520_000_000_000_001_004;
const ROLE_LEVEL_5: u64 = 1_520_000_000_000_001_005;

const CH_WAITING_ROOM: u64 = 1_520_000_000_000_002_001;
const CH_GENERAL: u64 = 1_520_000_000_000_002_002;
const CH_MOD_LOG: u64 = 1_520_000_000_000_002_003;
const CH_WW_REPORT: u64 = 1_520_000_000_000_002_004;
const CH_LEVEL_UPS: u64 = 1_520_000_000_000_002_005;

const USER_MISSING_PRONOUNS: u64 = 1_520_000_000_000_003_001;
const USER_MISSED_JOIN: u64 = 1_520_000_000_000_003_002;
const USER_COMPLIANT_JOIN: u64 = 1_520_000_000_000_003_003;
const USER_GRAD_READY: u64 = 1_520_000_000_000_003_004;
const USER_QUIET_NEWCOMER: u64 = 1_520_000_000_000_003_005;
const USER_LIVE_JOIN: u64 = 1_520_000_000_000_003_006;

fn test_app_config(guild_id: u64) -> AppConfig {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("ALLOWED_GUILD_IDS".into(), guild_id.to_string());
    env.insert(
        "DASHBOARD_ORIGIN".into(),
        "https://staff.example.com".into(),
    );
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    AppConfig::from_map(&env)
}

fn member_with_details(
    guild_id: u64,
    user_id: u64,
    nick: Option<&str>,
    roles: &[u64],
    joined_days_ago: i64,
) -> serenity::model::guild::Member {
    let base_name = format!("user_{}", user_id % 10_000);
    let mut m = mock_discord_member(guild_id, user_id, &base_name, roles);
    m.nick = nick.and_then(|n| n.parse().ok());
    let ts = Utc::now() - Duration::days(joined_days_ago);
    m.joined_at = serenity::model::Timestamp::from_unix_timestamp(ts.timestamp()).ok();
    m
}

#[tokio::test]
async fn rehearsal_mode_bot_handlers_perform_zero_discord_writes_and_record_shadow_events() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_ID, "Northwind Makers", None, true)
        .await
        .unwrap();

    // Configure full guild features AND enable Rehearsal Mode.
    let settings_patch = UpdateGuildSettings {
        approval_enabled: Some(true),
        approval_waiting_room_channel_id: Some(CH_WAITING_ROOM),
        approval_unapproved_role_id: Some(ROLE_UNAPPROVED),
        approval_member_role_id: Some(ROLE_MEMBER),
        approval_existing_member_policy: Some("enforce_all".to_string()),
        welcome_wagon_enabled: Some(true),
        welcome_wagon_role_id: Some(ROLE_WW_HOST),
        welcome_new_in_town_role_id: Some(ROLE_NEW_IN_TOWN),
        welcome_graduation_threshold: Some(50),
        welcome_wagon_report_channel_id: Some(CH_WW_REPORT),
        mod_log_channel_id: Some(CH_MOD_LOG),
        level_up_channel_id: Some(CH_LEVEL_UPS),
        level_up_announcements: true,
        tomato_enabled: Some(true),
        tomato_chat_drops_enabled: Some(true),
        rehearsal_mode: Some(true),
        ..Default::default()
    };
    db::settings::upsert_guild_settings(&pool, GUILD_ID, &settings_patch)
        .await
        .unwrap();
    db::settings::set_rehearsal_mode(&pool, GUILD_ID, true)
        .await
        .unwrap();

    let state = AppState::new(
        pool.clone(),
        test_app_config(GUILD_ID),
        Vec::new(),
        CancellationToken::new(),
    );

    // Build MockDiscordServer with cached roles, channels, and realistic members.
    let members = vec![
        member_with_details(GUILD_ID, BOT_UID, Some("Community Bot"), &[ROLE_BOT], 30),
        member_with_details(GUILD_ID, OWNER_UID, Some("Founder"), &[ROLE_MEMBER], 365),
        member_with_details(
            GUILD_ID,
            USER_MISSING_PRONOUNS,
            Some("Taylor"),
            &[ROLE_MEMBER, ROLE_NEW_IN_TOWN],
            2,
        ),
        member_with_details(GUILD_ID, USER_MISSED_JOIN, Some("Pat"), &[], 0),
        member_with_details(GUILD_ID, USER_COMPLIANT_JOIN, Some("Sam (she/her)"), &[], 0),
        member_with_details(
            GUILD_ID,
            USER_GRAD_READY,
            Some("Harper (she/they)"),
            &[ROLE_MEMBER, ROLE_NEW_IN_TOWN],
            12,
        ),
        member_with_details(
            GUILD_ID,
            USER_QUIET_NEWCOMER,
            Some("Jamie (they/them)"),
            &[ROLE_MEMBER, ROLE_NEW_IN_TOWN],
            10,
        ),
    ];

    let roles = vec![
        mock_discord_role(
            GUILD_ID,
            GUILD_ID,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL,
            false,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_BOT,
            "Community Bot",
            10,
            Permissions::ADMINISTRATOR,
            true,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_WW_HOST,
            "Greeters",
            6,
            Permissions::empty(),
            false,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_MEMBER,
            "Member",
            5,
            Permissions::empty(),
            false,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_NEW_IN_TOWN,
            "Fresh Faces",
            4,
            Permissions::empty(),
            false,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_LEVEL_5,
            "Regular",
            3,
            Permissions::empty(),
            false,
        ),
        mock_discord_role(
            GUILD_ID,
            ROLE_UNAPPROVED,
            "Waiting",
            2,
            Permissions::empty(),
            false,
        ),
    ];
    let channels = vec![
        mock_discord_channel(
            GUILD_ID,
            CH_WAITING_ROOM,
            ChannelType::Text,
            "waiting-room",
            None,
            1,
            vec![],
        ),
        mock_discord_channel(
            GUILD_ID,
            CH_GENERAL,
            ChannelType::Text,
            "general",
            None,
            2,
            vec![],
        ),
        mock_discord_channel(
            GUILD_ID,
            CH_MOD_LOG,
            ChannelType::Text,
            "mod-log",
            None,
            3,
            vec![],
        ),
        mock_discord_channel(
            GUILD_ID,
            CH_WW_REPORT,
            ChannelType::Text,
            "welcome-chat",
            None,
            4,
            vec![],
        ),
        mock_discord_channel(
            GUILD_ID,
            CH_LEVEL_UPS,
            ChannelType::Text,
            "level-ups",
            None,
            5,
            vec![],
        ),
    ];

    let mock = MockDiscordServer::spawn(
        BOT_UID,
        vec![MockDiscordGuildSpec {
            guild_id: GUILD_ID,
            name: "Northwind Makers".to_string(),
            owner_id: OWNER_UID,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles,
            channels,
            members,
        }],
    )
    .await;
    mock.attach_to(&state).await;
    let handle = mock.handle();
    let gid_obj = GuildId::new(GUILD_ID);
    let gcfg = state.guild_config(GUILD_ID).await;
    assert!(gcfg.rehearsal_mode);

    // 1. Pronoun Enforcement sweep -> records summary + sample shadow events, 0 Discord calls.
    assert!(
        run_pronoun_enforcement_once(&handle.http, &handle.cache, &state, gid_obj, &gcfg).await
    );

    // 2. Missed-Join Reconciliation sweep -> records summary + samples (AssignUnapproved & AutoApprove).
    assert!(
        reconcile_missed_joins_once(
            &handle.http,
            &handle.cache,
            &state,
            gid_obj,
            "guild_members_chunk",
            true,
        )
        .await
    );

    // 3. Live Member Join onboarding -> returns Skipped, records member_join shadow event.
    let fresh_joiner = member_with_details(GUILD_ID, USER_LIVE_JOIN, Some("Liam"), &[], 0);
    let join_outcome = onboard_unapproved_member(
        &handle.http,
        &handle.cache,
        &fresh_joiner,
        &state,
        "New member join",
    )
    .await;
    assert_eq!(join_outcome, OnboardOutcome::Skipped);

    // 4. Automod Engine -> evaluates live rule, records automod_trigger shadow event, leaves rule hit_count = 0.
    let rule = db::automod::create_rule(
        &pool,
        GUILD_ID,
        OWNER_UID,
        &AutomodRuleInput {
            name: "Invite Shield".to_string(),
            rule_type: "link_filter".to_string(),
            pattern: "discord.gg".to_string(),
            config_json: json!({ "mode": "blocklist" }),
            tier: "enforce".to_string(),
            action: "timeout".to_string(),
            action_duration_minutes: Some(10),
            track: "content".to_string(),
            exempt_channel_ids: vec![],
            exempt_role_ids: vec![],
            enabled: true,
        },
    )
    .await
    .unwrap();
    let mut bad_msg = Message::default();
    bad_msg.id = MessageId::new(9_900_001);
    bad_msg.guild_id = Some(gid_obj);
    bad_msg.channel_id = GenericChannelId::new(CH_GENERAL);
    bad_msg.author.id = UserId::new(USER_MISSING_PRONOUNS);
    bad_msg.author.name = "taylor_test".parse().unwrap();
    bad_msg.content = "Join https://discord.gg/spam-invite now!".parse().unwrap();

    let blocked_live = evaluate_and_enforce_message_with_handles(
        &handle.http,
        &handle.cache,
        &bad_msg,
        &state,
        false,
    )
    .await;
    assert!(
        !blocked_live,
        "Rehearsal Mode automod must NOT delete/block the live message"
    );
    let reloaded_rule = db::automod::get_rule(&pool, GUILD_ID, rule.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reloaded_rule.hit_count, 0,
        "Rehearsal Mode automod must not mutate production rule hit counters"
    );

    // 5. Welcome Wagon Graduation Suggestions -> evaluates 60-message newcomer, posts 0 Discord cards.
    for _ in 0..60 {
        db::activity::increment_message_count(&pool, GUILD_ID, USER_GRAD_READY)
            .await
            .unwrap();
    }
    let suggested = run_suggest_graduates_once(&handle.http, &handle.cache, &state, GUILD_ID)
        .await
        .unwrap();
    assert_eq!(suggested, 1);

    // 6. Welcome Wagon Check-In DMs & Falling-Off Sweep -> 0 DMs, 0 claimed_at/sent_at/falling_off_flagged_at writes.
    db::onboarding::checkins::upsert_settings(
        &pool,
        GUILD_ID,
        &UpdateCheckinSettingsInput {
            checkin_dms_enabled: true,
            checkin_delays_hours: vec![24, 72],
            checkin_templates: vec![],
            falling_off_enabled: true,
            falling_off_days: 7,
            falling_off_channel_id: Some(CH_WW_REPORT),
        },
    )
    .await
    .unwrap();
    let ten_days_ago = (Utc::now() - Duration::days(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    db::onboarding::welcome_queue::enqueue_welcome_item(
        &pool,
        GUILD_ID,
        USER_QUIET_NEWCOMER,
        Some(&ten_days_ago),
    )
    .await
    .unwrap();
    db::onboarding::checkins::schedule_member_checkins(
        &pool,
        GUILD_ID,
        USER_QUIET_NEWCOMER,
        Utc::now() - Duration::days(3),
        &[24],
    )
    .await
    .unwrap();

    run_checkin_dm_tick_for_guild(&handle.http, &handle.cache, &state, GUILD_ID).await;
    let checkins_after = db::onboarding::checkins::list_checkins_for_guild(&pool, GUILD_ID, 10)
        .await
        .unwrap();
    assert_eq!(checkins_after.len(), 1);
    assert_eq!(checkins_after[0].status, "pending");
    assert!(checkins_after[0].claimed_at.is_none());
    assert!(checkins_after[0].sent_at.is_none());

    let fo_res = run_falling_off_sweep_once(&handle.http, &handle.cache, &state, GUILD_ID)
        .await
        .unwrap();
    assert_eq!(fo_res.flagged_count, 0);
    assert!(fo_res.posted_channel_id.is_none());
    let wq_item =
        db::onboarding::welcome_queue::get_welcome_item(&pool, GUILD_ID, USER_QUIET_NEWCOMER)
            .await
            .unwrap()
            .unwrap();
    assert!(wq_item.falling_off_flagged_at.is_none());

    // 7. Levels Role Rewards & Level-Up Announcements -> 0 role grants, 0 coin claims, records level_up shadow event.
    db::levels::upsert_level_role_reward(&pool, GUILD_ID, 5, ROLE_LEVEL_5, 150)
        .await
        .unwrap();
    let granted = grant_level_rewards_with_handles(
        &handle.http,
        &handle.cache,
        gid_obj,
        UserId::new(USER_GRAD_READY),
        4,
        5,
        &state,
    )
    .await;
    assert!(
        granted.is_empty(),
        "grant_level_rewards_with_handles must perform zero live mutations in Rehearsal Mode"
    );
    let (claimed_coins,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM level_coin_rewards_claimed WHERE guild_id = $1")
            .bind(GUILD_ID as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(claimed_coins, 0);

    let previewed = preview_level_rewards_with_handles(
        &handle.cache,
        gid_obj,
        UserId::new(USER_GRAD_READY),
        4,
        5,
        &state,
        &gcfg,
    )
    .await;
    assert_eq!(previewed.len(), 2);
    announce_passive_level_up(
        &handle.http,
        &handle.cache,
        &state,
        gid_obj,
        UserId::new(USER_GRAD_READY),
        4,
        5,
        2_500,
        &previewed,
        &gcfg,
        Some(GenericChannelId::new(CH_GENERAL)),
    )
    .await;

    // 8. Goose spontaneous spawn -> suppressed cleanly even with 100% spawn chance.
    db::goose::upsert_settings(
        &pool,
        GUILD_ID,
        &UpdateGooseSettings {
            enabled: Some(true),
            channel_id: Some(Some(CH_GENERAL)),
            spawn_chance: Some(1.0),
            base_duration_minutes: None,
            max_duration_minutes: None,
            feed_cooldown_seconds: None,
            action_interval_min_minutes: None,
            action_interval_max_minutes: None,
            ammo_expiry_hours: None,
            footprints_enabled: Some(true),
            new_member_bonus_enabled: Some(true),
        },
    )
    .await
    .unwrap();
    let goose_banner = maybe_trigger_natural_spawn(
        &handle.http,
        &state,
        GUILD_ID,
        CH_GENERAL,
        USER_GRAD_READY,
        GooseSpawnSource::TomatoThrow,
    )
    .await;
    assert!(goose_banner.is_none());
    assert!(
        db::goose::get_active_rampage(&pool, GUILD_ID)
            .await
            .unwrap()
            .is_none()
    );

    // HARD SAFETY GUARANTEE: ZERO Discord API requests sent across all 8 runtime handlers!
    let discord_reqs = mock.recorded_requests();
    assert!(
        discord_reqs.is_empty(),
        "Expected ZERO Discord HTTP requests in Rehearsal Mode, got: {discord_reqs:?}"
    );

    // Verify all expected shadow event types were persisted cleanly in PostgreSQL.
    let (all_events, total) = db::rehearsal::list_shadow_events(
        &pool,
        GUILD_ID,
        &ShadowEventFilter {
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(total >= 8, "expected >= 8 shadow events, got {total}");

    for expected_type in [
        EVENT_PRONOUN_ENFORCEMENT,
        EVENT_MISSED_JOIN_RECONCILE,
        EVENT_MEMBER_JOIN,
        EVENT_AUTOMOD_TRIGGER,
        EVENT_WELCOME_GRADUATION,
        EVENT_WELCOME_CHECKIN,
        EVENT_LEVEL_UP,
    ] {
        assert!(
            all_events.iter().any(|e| e.event_type == expected_type),
            "missing shadow event type `{expected_type}` in {all_events:?}"
        );
    }

    let automod_ev = all_events
        .iter()
        .find(|e| e.event_type == EVENT_AUTOMOD_TRIGGER)
        .unwrap();
    assert_eq!(automod_ev.severity, SEVERITY_WARNING);
    assert!(automod_ev.summary.contains("Invite Shield"));
    assert!(automod_ev.summary.contains("#general"));

    let enforcement_summary = all_events
        .iter()
        .find(|e| e.event_type == EVENT_PRONOUN_ENFORCEMENT && e.actor_user_id.is_none())
        .unwrap();
    assert_eq!(enforcement_summary.severity, SEVERITY_ACTION);

    // Verify /setup & /status Rehearsal Mode diagnostic summary line against live DB counts.
    db::rehearsal::create_staged_action(
        &pool,
        &NewStagedAction {
            id: "stg_diag_1",
            guild_id: GUILD_ID,
            action_type: "create_channel",
            purpose: "flag_alert",
            setting_key: Some("flag_alert_channel_id"),
            display_name: "flag-alerts",
            payload: &json!({ "name": "flag-alerts" }),
            preview_summary: "Create #flag-alerts",
            permission_summary: &["Hidden from @everyone".to_string()],
            created_by: Some(&OWNER_UID.to_string()),
        },
        true,
    )
    .await
    .unwrap();
    let staged_cnt = db::rehearsal::count_pending_staged_actions(&pool, GUILD_ID)
        .await
        .unwrap();
    let shadow_sum = db::rehearsal::summarize_shadow_events(&pool, GUILD_ID)
        .await
        .unwrap();
    let diag_url = format!("https://staff.example.com/g/{GUILD_ID}/rehearsal");
    let diag_line =
        format_rehearsal_diagnostic_line(shadow_sum.total_events, staged_cnt, Some(&diag_url));
    assert!(diag_line.contains("Rehearsal Mode: ACTIVE"));
    assert!(diag_line.contains("0 live changes"));
    assert!(diag_line.contains(&format!("**{}** shadow events", shadow_sum.total_events)));
    assert!(diag_line.contains("**1** staged item"));
    assert!(diag_line.contains(&diag_url));
}

#[tokio::test]
async fn rehearsal_mode_pronoun_enforcement_records_circuit_breaker_severity_with_zero_writes() {
    let pool = test_pool().await;
    const CB_GUILD_ID: u64 = 1_520_000_000_000_000_002;
    db::guilds::upsert_guild(&pool, CB_GUILD_ID, "Big Community", None, true)
        .await
        .unwrap();
    db::settings::upsert_guild_settings(
        &pool,
        CB_GUILD_ID,
        &UpdateGuildSettings {
            approval_enabled: Some(true),
            approval_waiting_room_channel_id: Some(CH_WAITING_ROOM),
            approval_unapproved_role_id: Some(ROLE_UNAPPROVED),
            approval_member_role_id: Some(ROLE_MEMBER),
            approval_existing_member_policy: Some("enforce_all".to_string()),
            mod_log_channel_id: Some(CH_MOD_LOG),
            rehearsal_mode: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::settings::set_rehearsal_mode(&pool, CB_GUILD_ID, true)
        .await
        .unwrap();

    let state = AppState::new(
        pool.clone(),
        test_app_config(CB_GUILD_ID),
        Vec::new(),
        CancellationToken::new(),
    );

    // 30 members missing pronouns -> exceeds 25-member safety circuit breaker!
    let mut members = vec![mock_discord_member(
        CB_GUILD_ID,
        BOT_UID,
        "bot",
        &[ROLE_BOT],
    )];
    for idx in 1..=30u64 {
        let uid = 1_520_000_000_000_009_000 + idx;
        let mut m = mock_discord_member(CB_GUILD_ID, uid, &format!("vet_{idx}"), &[ROLE_MEMBER]);
        m.nick = format!("Veteran {idx}").parse().ok();
        members.push(m);
    }

    let mock = MockDiscordServer::spawn(
        BOT_UID,
        vec![MockDiscordGuildSpec {
            guild_id: CB_GUILD_ID,
            name: "Big Community".to_string(),
            owner_id: OWNER_UID,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    CB_GUILD_ID,
                    CB_GUILD_ID,
                    "@everyone",
                    0,
                    Permissions::VIEW_CHANNEL,
                    false,
                ),
                mock_discord_role(
                    CB_GUILD_ID,
                    ROLE_BOT,
                    "Bot",
                    10,
                    Permissions::ADMINISTRATOR,
                    true,
                ),
                mock_discord_role(
                    CB_GUILD_ID,
                    ROLE_MEMBER,
                    "Member",
                    5,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    CB_GUILD_ID,
                    ROLE_UNAPPROVED,
                    "Waiting",
                    2,
                    Permissions::empty(),
                    false,
                ),
            ],
            channels: vec![
                mock_discord_channel(
                    CB_GUILD_ID,
                    CH_WAITING_ROOM,
                    ChannelType::Text,
                    "waiting-room",
                    None,
                    1,
                    vec![],
                ),
                mock_discord_channel(
                    CB_GUILD_ID,
                    CH_MOD_LOG,
                    ChannelType::Text,
                    "mod-log",
                    None,
                    2,
                    vec![],
                ),
            ],
            members,
        }],
    )
    .await;
    mock.attach_to(&state).await;
    let handle = mock.handle();
    let gcfg = state.guild_config(CB_GUILD_ID).await;

    assert!(
        run_pronoun_enforcement_once(
            &handle.http,
            &handle.cache,
            &state,
            GuildId::new(CB_GUILD_ID),
            &gcfg,
        )
        .await
    );
    assert!(
        mock.recorded_requests().is_empty(),
        "Circuit-breaker rehearsal run must perform ZERO Discord HTTP requests"
    );

    let (events, _) = db::rehearsal::list_shadow_events(
        &pool,
        CB_GUILD_ID,
        &ShadowEventFilter {
            event_type: Some(EVENT_PRONOUN_ENFORCEMENT.to_string()),
            limit: 50,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // 1 summary + 10 capped sample member events = 11 rows
    assert_eq!(events.len(), 11);
    let summary = events.iter().find(|e| e.actor_user_id.is_none()).unwrap();
    assert_eq!(summary.severity, SEVERITY_CIRCUIT_BREAKER);
}
