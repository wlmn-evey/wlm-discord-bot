mod common;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude::{Permissions, RoleId};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::announcements::{
    classify_discord_http_error, should_unclaim_birthday_batch,
};
use wlm_discord_bot::bot::approval::{
    check_member_self_service_eligible_attrs, dangerous_self_role_permissions,
    is_member_approved_for_community_attrs, validate_self_assignable_role_name,
};
use wlm_discord_bot::bot::levels::{
    dangerous_level_reward_permissions, is_reaction_message_author_ineligible,
    validate_level_reward_role_attrs,
};
use wlm_discord_bot::bot::welcome_wagon::{
    GraduationInFlightGuard, check_welcome_wagon_target_authority_attrs,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::announcements::{
    MAX_SCHEDULED_TRANSIENT_RETRIES, ScheduledMessageInput, ScheduledRetryOutcome,
};
use wlm_discord_bot::db::guilds::ResolvedGuildConfig;
use wlm_discord_bot::db::onboarding::{
    OnboardingError, census, checkins, clean_optional_emoji, self_roles, welcome_queue,
};
use wlm_discord_bot::db::xp_ledger::{PassiveXpAwardInput, XpLeaderboardWindow, XpSource};
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_382_491_029_384_756_289;
const TEST_ARCHIVE_SECRET: &str = "archive-secret-for-wave-c-onboarding-xp-tests-0123456789";

fn test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), TEST_GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".into(),
        TEST_ARCHIVE_SECRET.into(),
    );
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

fn sample_guild_config() -> ResolvedGuildConfig {
    ResolvedGuildConfig {
        guild_id: TEST_GUILD_ID,
        guild_name: None,
        icon_hash: None,
        is_active: true,
        is_primary: true,
        setup_completed_at: None,
        network_id: None,
        network_slug: None,
        network_name: None,
        tomato_scope_key: format!("guild:{TEST_GUILD_ID}"),
        privacy_scope_key: format!("guild:{TEST_GUILD_ID}"),
        share_tomato_economy: false,
        share_privacy_preferences: false,
        share_givebutter_supporters: true,
        bot_nickname: None,
        approval_enabled: true,
        approval_waiting_room_channel_id: Some(100),
        approval_unapproved_role_id: Some(200),
        approval_member_role_id: Some(201),
        pronoun_regex: wlm_discord_bot::config::DEFAULT_PRONOUN_REGEX.to_string(),
        pronoun_format_hint: None,
        welcome_wagon_enabled: true,
        welcome_wagon_role_id: Some(202),
        welcome_new_in_town_role_id: Some(203),
        welcome_wagon_report_channel_id: Some(101),
        welcome_celebration_channel_id: Some(102),
        welcome_graduation_threshold: 50,
        flag_moderator_role_ids: HashSet::from([204]),
        flag_notify_user_ids: Vec::new(),
        mod_log_channel_id: None,
        flag_alert_channel_id: None,
        level_up_channel_id: None,
        level_up_announcements: false,
        level_up_overflow_only: false,
        sam_excluded_channel_ids: HashSet::new(),
        sam_excluded_category_ids: HashSet::new(),
        sam_report_channel_id: None,
        sam_digest_cadence: "off".to_string(),
        xp_excluded_channel_ids: HashSet::new(),
        xp_excluded_category_ids: HashSet::new(),
        tomato_splatted_role_id: Some(207),
        tomato_splatted_role_disabled: false,
        tomato_splatted_role_enabled: true,
        tomato_chat_drops_enabled: true,
        busy_mode: "balanced".to_string(),
        busy_exempt_channel_ids: HashSet::new(),
        busy_exempt_category_ids: HashSet::new(),
        ..Default::default()
    }
}

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn comm_02_and_chaos_14_self_service_and_community_eligibility_guards() {
    let gcfg = sample_guild_config();
    let member_role = RoleId::new(201);
    let unapproved_role = RoleId::new(200);

    // Approved member without restricted role passes both self-service and community checks.
    assert!(
        check_member_self_service_eligible_attrs(
            false,
            false,
            false,
            false,
            false,
            &[member_role],
            &gcfg,
        )
        .is_ok()
    );
    assert!(
        is_member_approved_for_community_attrs(false, false, false, false, &[member_role], &gcfg)
            .is_ok()
    );

    // [COMM-02] Restricted moderation role (@Muted / @Quarantine) is blocked even with @Member.
    assert!(
        check_member_self_service_eligible_attrs(
            false,
            false,
            false,
            true,
            false,
            &[member_role],
            &gcfg,
        )
        .is_err()
    );

    // [COMM-02] Unapproved waiting-room role holder is blocked.
    assert!(
        check_member_self_service_eligible_attrs(
            false,
            false,
            false,
            false,
            false,
            &[unapproved_role],
            &gcfg,
        )
        .is_err()
    );
    assert!(
        is_member_approved_for_community_attrs(
            false,
            false,
            false,
            false,
            &[unapproved_role],
            &gcfg,
        )
        .is_err()
    );

    // [COMM-02 / CHAOS-14] Stranded roleless joiner (missing @Member when approval is enabled)
    // is blocked from both /roles|/census and community features (/profile, etc.).
    assert!(
        check_member_self_service_eligible_attrs(false, false, false, false, false, &[], &gcfg)
            .is_err()
    );
    assert!(
        is_member_approved_for_community_attrs(false, false, false, false, &[], &gcfg).is_err()
    );

    // Staff / guild owners who don't hold @Member are permitted (unless muted/restricted).
    assert!(
        check_member_self_service_eligible_attrs(false, false, false, false, true, &[], &gcfg)
            .is_ok()
    );
    assert!(is_member_approved_for_community_attrs(false, false, false, true, &[], &gcfg).is_ok());

    // Bots, pending onboarding, and guests are always blocked.
    assert!(
        check_member_self_service_eligible_attrs(
            true,
            false,
            false,
            false,
            false,
            &[member_role],
            &gcfg,
        )
        .is_err()
    );
    assert!(
        check_member_self_service_eligible_attrs(
            false,
            true,
            false,
            false,
            false,
            &[member_role],
            &gcfg,
        )
        .is_err()
    );
    assert!(
        check_member_self_service_eligible_attrs(
            false,
            false,
            true,
            false,
            false,
            &[member_role],
            &gcfg,
        )
        .is_err()
    );
}

#[test]
fn comm_08_strict_shared_cosmetic_and_reward_role_denylist() {
    let gcfg = sample_guild_config();
    let bot_top = Some((20i16, Reverse(10u64)));

    assert_eq!(
        dangerous_self_role_permissions(),
        dangerous_level_reward_permissions()
    );

    for perm in [
        Permissions::ADMINISTRATOR,
        Permissions::MANAGE_GUILD,
        Permissions::MANAGE_ROLES,
        Permissions::MANAGE_CHANNELS,
        Permissions::KICK_MEMBERS,
        Permissions::BAN_MEMBERS,
        Permissions::MODERATE_MEMBERS,
        Permissions::MANAGE_WEBHOOKS,
        Permissions::MANAGE_MESSAGES,
        Permissions::MENTION_EVERYONE,
        Permissions::VIEW_AUDIT_LOG,
        Permissions::MANAGE_THREADS,
        Permissions::MANAGE_NICKNAMES,
        Permissions::MUTE_MEMBERS,
        Permissions::DEAFEN_MEMBERS,
        Permissions::MOVE_MEMBERS,
        Permissions::MANAGE_EVENTS,
        Permissions::CREATE_EVENTS,
        Permissions::MANAGE_GUILD_EXPRESSIONS,
    ] {
        assert!(
            dangerous_level_reward_permissions().contains(perm),
            "shared denylist must include {perm:?}"
        );
        assert!(
            validate_level_reward_role_attrs(
                TEST_GUILD_ID,
                999_001,
                false,
                perm,
                5,
                bot_top,
                &gcfg,
                Some(206),
            )
            .is_err(),
            "level reward validator must reject {perm:?}"
        );
    }

    // Restricted moderation role names are rejected while regular cosmetic names pass.
    for blocked_name in ["Muted", "quarantine", "Jailed", "Restricted"] {
        assert!(
            validate_self_assignable_role_name(blocked_name).is_err(),
            "restricted role name '{blocked_name}' must be rejected"
        );
    }
    for ok_name in ["Events Ping", "Book Club", "Artist"] {
        assert!(validate_self_assignable_role_name(ok_name).is_ok());
    }
}

#[test]
fn comm_06_reaction_xp_blocks_self_bot_and_webhook_authors() {
    assert!(is_reaction_message_author_ineligible(
        100, 100, false, false
    ));
    assert!(is_reaction_message_author_ineligible(100, 200, true, false));
    assert!(is_reaction_message_author_ineligible(100, 200, false, true));
    assert!(!is_reaction_message_author_ineligible(
        100, 200, false, false
    ));
}

#[test]
fn comm_04_and_comm_12_announcement_classifier_and_birthday_unclaim_policy() {
    // Permanent 4xx errors (except 429 & 408) must fail permanently without infinite retries.
    for (status, code) in [
        (400, 50006),
        (400, 50008),
        (400, 50024),
        (400, 50035),
        (400, 50083),
        (400, 160004),
        (400, 200000),
        (403, 50001),
        (403, 50013),
        (404, 10003),
        (405, 0),
        (410, 0),
        (413, 40005),
        (422, 0),
    ] {
        assert!(
            classify_discord_http_error(status, code, "rejected").is_some(),
            "HTTP {status} / code {code} must classify as permanent"
        );
    }

    // Transient errors (429, 408, 5xx) return None so retry/backoff logic applies.
    for (status, code) in [(429, 0), (408, 0), (500, 0), (502, 0), (503, 0)] {
        assert!(
            classify_discord_http_error(status, code, "transient").is_none(),
            "HTTP {status} / code {code} must classify as transient"
        );
    }

    // [COMM-12] Birthday unclaim policy: NEVER unclaim on uncertain network/TCP timeouts.
    assert!(!should_unclaim_birthday_batch(false, true, true));
    assert!(!should_unclaim_birthday_batch(true, true, true));
    // Safe to unclaim ONLY on explicit pre-delivery Discord rejection or pre-send shutdown.
    assert!(should_unclaim_birthday_batch(true, false, true));
    assert!(should_unclaim_birthday_batch(false, false, false));
}

#[test]
fn comm_16_and_chaos_12_graduation_authority_and_inflight_lock() {
    // [CHAOS-12] Per-(guild, user) RAII graduation lock prevents concurrent duplicate delivery.
    let g1 = GraduationInFlightGuard::try_acquire(TEST_GUILD_ID, 4242)
        .expect("first acquire must succeed");
    assert!(
        GraduationInFlightGuard::try_acquire(TEST_GUILD_ID, 4242).is_none(),
        "concurrent second acquire for same member must be blocked"
    );
    let g_other = GraduationInFlightGuard::try_acquire(TEST_GUILD_ID, 4243)
        .expect("different member must acquire independently");
    drop(g1);
    let g1_reacquired = GraduationInFlightGuard::try_acquire(TEST_GUILD_ID, 4242)
        .expect("lock must release automatically on drop");
    drop(g1_reacquired);
    drop(g_other);

    // [COMM-16] Authority & hierarchy gates across /graduate, /ungraduate, /newmembers, /dossier.
    let bot_rank = (20i16, Reverse(10u64));
    let nit_rank = Some((10i16, Reverse(20u64)));

    // Bot target blocked.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            true,
            false,
            false,
            true,
            true,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    // Self target blocked.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            1,
            false,
            false,
            false,
            true,
            true,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    // Server owner target blocked.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            true,
            true,
            true,
            true,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    // Non-admin WW volunteer cannot graduate staff; admin can.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            false,
            true,
            false,
            true,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            false,
            true,
            true,
            true,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_ok()
    );
    // Ungraduate (`allow_admin_on_staff = false`) blocks staff even for admins.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            false,
            true,
            true,
            false,
            bot_rank,
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    // Bot hierarchy <= NIT role blocked.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            false,
            false,
            true,
            true,
            (10i16, Reverse(30u64)),
            nit_rank,
            Ok(()),
        )
        .is_err()
    );
    // Actor-vs-target hierarchy violation blocked.
    assert!(
        check_welcome_wagon_target_authority_attrs(
            1,
            2,
            false,
            false,
            false,
            false,
            true,
            bot_rank,
            nit_rank,
            Err("Target outranks actor"),
        )
        .is_err()
    );
}

#[tokio::test]
async fn comm_04_scheduled_announcement_transient_retry_backoff_and_cap() {
    let pool = test_pool().await;
    let base = Utc::now();
    let sched_at = (base + Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let created = db::announcements::create_scheduled_message(
        &pool,
        TEST_GUILD_ID,
        9001,
        &ScheduledMessageInput {
            channel_id: 555_001,
            content: "Scheduled transient backoff test",
            mention_mode: Some("none"),
            scheduled_at_iso: &sched_at,
        },
        base,
    )
    .await
    .unwrap();
    assert_eq!(created.retry_count, 0);
    assert!(created.next_retry_at.is_none());

    let mut tick = base + Duration::minutes(6);
    for expected_retry in 1..MAX_SCHEDULED_TRANSIENT_RETRIES {
        let claimed =
            db::announcements::claim_due_scheduled_messages(&pool, TEST_GUILD_ID, tick, 10)
                .await
                .unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(claimed[0].id, created.id);

        let outcome = db::announcements::schedule_transient_retry_or_fail(
            &pool,
            created.id,
            "HTTP 503 Service Unavailable",
            tick,
        )
        .await
        .unwrap();
        match outcome {
            ScheduledRetryOutcome::ScheduledRetry {
                retry_count,
                next_retry_at,
            } => {
                assert_eq!(retry_count, expected_retry);
                // Immediately claiming 10s later must respect `next_retry_at` backoff!
                let premature = db::announcements::claim_due_scheduled_messages(
                    &pool,
                    TEST_GUILD_ID,
                    tick + Duration::seconds(10),
                    10,
                )
                .await
                .unwrap();
                assert!(
                    premature.is_empty(),
                    "backoff must block immediate re-claim (retry {expected_retry})"
                );
                let next_dt = chrono::DateTime::parse_from_rfc3339(&next_retry_at)
                    .unwrap()
                    .with_timezone(&Utc);
                tick = next_dt + Duration::seconds(5);
            }
            other => panic!("expected ScheduledRetry on attempt {expected_retry}, got {other:?}"),
        }
    }

    // Final transient attempt exhausts retries and transitions permanently to `failed`.
    let final_claim =
        db::announcements::claim_due_scheduled_messages(&pool, TEST_GUILD_ID, tick, 10)
            .await
            .unwrap();
    assert_eq!(final_claim.len(), 1);

    let exhausted = db::announcements::schedule_transient_retry_or_fail(
        &pool,
        created.id,
        "HTTP 503 Service Unavailable",
        tick,
    )
    .await
    .unwrap();
    assert_eq!(exhausted, ScheduledRetryOutcome::ExhaustedAndFailed);

    let row = db::announcements::get_scheduled_message(&pool, TEST_GUILD_ID, created.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.status(), "failed");
    assert_eq!(row.retry_count, MAX_SCHEDULED_TRANSIENT_RETRIES);
    assert!(row.failed_at.is_some());
    assert!(row.next_retry_at.is_none());

    // Re-scheduling via edit resets retry_count and next_retry_at cleanly.
    let resched = (tick + Duration::minutes(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let edited = db::announcements::update_pending_scheduled_message(
        &pool,
        TEST_GUILD_ID,
        created.id,
        &ScheduledMessageInput {
            channel_id: 555_001,
            content: "Rescheduled announcement",
            mention_mode: Some("none"),
            scheduled_at_iso: &resched,
        },
        tick,
    )
    .await
    .unwrap();
    assert_eq!(edited.status(), "pending");
    assert_eq!(edited.retry_count, 0);
    assert!(edited.next_retry_at.is_none());
}

#[tokio::test]
async fn comm_07_and_hyg_10_custom_discord_emojis_and_census_update_preserve_responses() {
    let pool = test_pool().await;

    let custom_static = "<:party_wave:123456789012345678>";
    let custom_anim = "<a:sparkles_rainbow:1234567890123456789>";
    assert!(custom_static.chars().count() > 16);
    assert!(custom_anim.chars().count() > 16);

    assert_eq!(
        clean_optional_emoji(Some(custom_static))
            .unwrap()
            .as_deref(),
        Some(custom_static)
    );
    assert_eq!(
        clean_optional_emoji(Some(custom_anim)).unwrap().as_deref(),
        Some(custom_anim)
    );
    assert_eq!(
        clean_optional_emoji(Some("🎉")).unwrap().as_deref(),
        Some("🎉")
    );
    assert!(clean_optional_emoji(Some("<:x:123>")).is_err());
    assert!(clean_optional_emoji(Some("plain_text")).is_err());

    // Self-role option persists custom Discord emoji (>16 chars) via migration 0029 CHECK constraint.
    let grp = self_roles::create_group(
        &pool,
        TEST_GUILD_ID,
        Some(9001),
        &self_roles::UpsertSelfRoleGroupInput {
            name: "Pronouns & Pings".into(),
            description: "Pick your roles".into(),
            selection_mode: "multi".into(),
            max_selections: 5,
            sort_order: 0,
            is_enabled: true,
        },
    )
    .await
    .unwrap();
    let role_opt = self_roles::add_option(
        &pool,
        TEST_GUILD_ID,
        grp.id,
        &self_roles::UpsertSelfRoleOptionInput {
            role_id: 777_001,
            label: "Party Ping".into(),
            description: "Event alerts".into(),
            emoji: Some(custom_static.to_string()),
            sort_order: 0,
        },
    )
    .await
    .unwrap();
    assert_eq!(role_opt.emoji.as_deref(), Some(custom_static));

    let role_opt_updated = self_roles::update_option(
        &pool,
        TEST_GUILD_ID,
        role_opt.id,
        &self_roles::UpsertSelfRoleOptionInput {
            role_id: 777_001,
            label: "Party Ping Updated".into(),
            description: "Updated".into(),
            emoji: Some(custom_anim.to_string()),
            sort_order: 1,
        },
    )
    .await
    .unwrap();
    assert_eq!(role_opt_updated.emoji.as_deref(), Some(custom_anim));

    // Census option persists custom Discord emoji AND updating it preserves existing responses.
    let cat = census::create_category(
        &pool,
        TEST_GUILD_ID,
        Some(9001),
        &census::UpsertCensusCategoryInput {
            name: "Interests".into(),
            prompt: "What brings you here?".into(),
            selection_mode: "multi".into(),
            max_selections: 3,
            sort_order: 0,
            is_enabled: true,
        },
    )
    .await
    .unwrap();
    let copt = census::add_option(
        &pool,
        TEST_GUILD_ID,
        cat.id,
        &census::UpsertCensusOptionInput {
            label: "Art & Crafts".into(),
            description: "Drawing & painting".into(),
            emoji: Some(custom_static.to_string()),
            role_id: None,
            sort_order: 0,
        },
    )
    .await
    .unwrap();
    assert_eq!(copt.emoji.as_deref(), Some(custom_static));

    census::replace_member_category_responses(&pool, TEST_GUILD_ID, 444_111, cat.id, &[copt.id])
        .await
        .unwrap();

    let copt_updated = census::update_option(
        &pool,
        TEST_GUILD_ID,
        copt.id,
        &census::UpsertCensusOptionInput {
            label: "Creative Arts".into(),
            description: "Drawing, music & writing".into(),
            emoji: Some(custom_anim.to_string()),
            role_id: None,
            sort_order: 2,
        },
    )
    .await
    .unwrap();
    assert_eq!(copt_updated.label, "Creative Arts");
    assert_eq!(copt_updated.emoji.as_deref(), Some(custom_anim));

    let summary = census::get_aggregate_summary(&pool, TEST_GUILD_ID)
        .await
        .unwrap();
    assert_eq!(summary.total_unique_respondents, 1);
    assert_eq!(summary.categories[0].options[0].response_count, 1);
}

#[tokio::test]
async fn comm_09_comm_10_comm_11_priv_10_welcome_queue_ttl_falling_off_and_checkins() {
    let pool = test_pool().await;
    let now = Utc::now();
    let ten_days_ago = (now - Duration::days(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let seven_days_ago = (now - Duration::days(7))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    let quiet_uid = 810_001u64;
    let restricted_uid = 810_002u64;
    let volunteer_a = 910_001u64;
    let volunteer_b = 910_002u64;

    // [COMM-09] Claim TTL helper boundary checks.
    let fresh_ts = (now - Duration::hours(23))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let stale_ts = (now - Duration::hours(25))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    assert!(!welcome_queue::is_welcome_claim_expired(
        Some(&fresh_ts),
        now
    ));
    assert!(welcome_queue::is_welcome_claim_expired(
        Some(&stale_ts),
        now
    ));
    assert!(welcome_queue::is_welcome_claim_expired(None, now));

    // Seed two quiet newcomers.
    for uid in [quiet_uid, restricted_uid] {
        db::levels::set_user_approved(&pool, uid, TEST_GUILD_ID, true)
            .await
            .unwrap();
        welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, uid, Some(&ten_days_ago))
            .await
            .unwrap();
    }

    // Volunteer A claims quiet_uid; Volunteer B is blocked while claim is fresh (<24h).
    welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, quiet_uid, volunteer_a, false)
        .await
        .unwrap();
    let err =
        welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, quiet_uid, volunteer_b, false)
            .await
            .expect_err("fresh claim must block non-force takeover");
    assert_eq!(err, OnboardingError::AlreadyClaimedBy(volunteer_a));

    // Backdate claimed_at by 25h -> Volunteer B can now take over AND unclaim without admin force!
    sqlx::query(
        "UPDATE welcome_queue_items SET claimed_at = $3 WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(quiet_uid as i64)
    .bind(&stale_ts)
    .execute(&pool)
    .await
    .unwrap();

    let taken =
        welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, quiet_uid, volunteer_b, false)
            .await
            .expect("expired >=24h claim must allow fellow volunteer takeover");
    assert_eq!(taken.claimed_by, Some(volunteer_b as i64));

    // Backdate Volunteer B's claim and verify Volunteer A can unclaim it without `is_admin`.
    sqlx::query(
        "UPDATE welcome_queue_items SET claimed_at = $3 WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(quiet_uid as i64)
    .bind(&stale_ts)
    .execute(&pool)
    .await
    .unwrap();
    let unclaimed =
        welcome_queue::unclaim_welcome_item(&pool, TEST_GUILD_ID, quiet_uid, volunteer_a, false)
            .await
            .expect("expired >=24h claim must allow fellow volunteer unclaim");
    assert_eq!(unclaimed.claimed_by, None);

    // [PRIV-10] Newcomer with active `xp_tracking` restriction is excluded from falling-off sweep.
    let scope = format!("guild:{TEST_GUILD_ID}");
    db::privacy::restrictions::add_restriction(
        &pool,
        &scope,
        restricted_uid,
        "xp_tracking",
        Some("Opted out"),
    )
    .await
    .unwrap();

    let cands = welcome_queue::list_falling_off_candidates_for_scope(
        &pool,
        TEST_GUILD_ID,
        &scope,
        &seven_days_ago,
    )
    .await
    .unwrap();
    assert_eq!(cands.len(), 1);
    assert_eq!(cands[0].user_id as u64, quiet_uid);

    // [COMM-10] Flag quiet_uid, then when they resume activity clear `falling_off_flagged_at`.
    let flagged = welcome_queue::mark_falling_off_flagged(&pool, TEST_GUILD_ID, &[quiet_uid])
        .await
        .unwrap();
    assert_eq!(flagged, 1);
    let item_flagged = welcome_queue::get_welcome_item(&pool, TEST_GUILD_ID, quiet_uid)
        .await
        .unwrap()
        .unwrap();
    assert!(item_flagged.falling_off_flagged_at.is_some());

    db::activity::increment_message_count(&pool, TEST_GUILD_ID, quiet_uid)
        .await
        .unwrap();
    let cleared_stale = welcome_queue::clear_stale_falling_off_flags(&pool, TEST_GUILD_ID)
        .await
        .unwrap();
    assert_eq!(cleared_stale, 1);
    let item_cleared = welcome_queue::get_welcome_item(&pool, TEST_GUILD_ID, quiet_uid)
        .await
        .unwrap()
        .unwrap();
    assert!(item_cleared.falling_off_flagged_at.is_none());

    // Direct per-user clear works too.
    welcome_queue::mark_falling_off_flagged(&pool, TEST_GUILD_ID, &[quiet_uid])
        .await
        .unwrap();
    assert!(
        welcome_queue::clear_falling_off_flag_for_user(&pool, TEST_GUILD_ID, quiet_uid)
            .await
            .unwrap()
    );
    assert!(
        welcome_queue::get_welcome_item(&pool, TEST_GUILD_ID, quiet_uid)
            .await
            .unwrap()
            .unwrap()
            .falling_off_flagged_at
            .is_none()
    );

    // [COMM-11] Per-user check-in summary never truncates even with >100 other guild check-in rows.
    checkins::schedule_member_checkins(
        &pool,
        TEST_GUILD_ID,
        quiet_uid,
        now - Duration::days(4),
        &[24, 72, 168],
    )
    .await
    .unwrap();
    let due = checkins::claim_due_checkins(
        &pool,
        TEST_GUILD_ID,
        &now.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        10,
    )
    .await
    .unwrap();
    assert_eq!(due.len(), 2);
    checkins::mark_checkin_sent(&pool, due[0].id).await.unwrap();
    checkins::mark_checkin_sent(&pool, due[1].id).await.unwrap();
    checkins::record_checkin_response(&pool, TEST_GUILD_ID, due[1].id, quiet_uid, "doing_great")
        .await
        .unwrap();

    // Insert 120 newer check-in rows for other users so a naive `LIMIT 100` would drop quiet_uid.
    for i in 0..120u64 {
        checkins::schedule_member_checkins(
            &pool,
            TEST_GUILD_ID,
            990_000 + i,
            now + Duration::hours(1),
            &[24],
        )
        .await
        .unwrap();
    }

    let summary_map = checkins::summarize_checkins_for_users(&pool, TEST_GUILD_ID, &[quiet_uid])
        .await
        .unwrap();
    let quiet_summary = summary_map
        .get(&quiet_uid)
        .expect("active queue user must not be truncated from check-in telemetry");
    assert_eq!(quiet_summary.sent, 2);
    assert_eq!(quiet_summary.pending, 1);
    assert_eq!(quiet_summary.last_response.as_deref(), Some("doing_great"));

    let listed = checkins::list_checkins_for_guild(&pool, TEST_GUILD_ID, 250)
        .await
        .unwrap();
    assert_eq!(listed.len(), 123);
}

#[tokio::test]
async fn comm_14_and_comm_15_xp_csv_truncation_and_user_reset_isolation() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-wc-xp-mod", 7001, false, true, false).await;
    let router = api::build_router(state);
    let now = Utc::now();

    let alice = 600_001u64;
    let bob = 600_002u64;

    // Award initial XP to Alice and Bob.
    for (uid, amt, key) in [(alice, 500, "wc:alice:1"), (bob, 300, "wc:bob:1")] {
        db::xp_ledger::award_passive_xp(
            &pool,
            &PassiveXpAwardInput {
                guild_id: TEST_GUILD_ID,
                user_id: uid,
                source: XpSource::Message,
                amount: amt,
                daily_cap: 1500,
                cooldown_seconds: None,
                reason: "Chat XP",
                idempotency_key: Some(key),
                now,
            },
        )
        .await
        .unwrap();
    }

    // [COMM-15] Reset ONLY Alice via `admin_reset_user_xp_audited` (`source = 'user_reset'`).
    let reset_adj = db::xp_ledger::admin_reset_user_xp_audited(
        &pool,
        TEST_GUILD_ID,
        alice,
        7000,
        "Manual cleanup",
        now,
    )
    .await
    .unwrap();
    assert_eq!(reset_adj.old_xp, 500);
    assert_eq!(reset_adj.new_xp, 0);

    // Bob's 7d/30d standing is untouched; Alice is cleanly removed (0 daily XP, not -500!).
    let board_7d = db::xp_ledger::get_leaderboard_window(
        &pool,
        TEST_GUILD_ID,
        XpLeaderboardWindow::Days7,
        10,
        0,
        now,
    )
    .await
    .unwrap();
    assert_eq!(board_7d.len(), 1);
    assert_eq!(board_7d[0].user_id as u64, bob);
    assert_eq!(board_7d[0].period_xp, 300);

    let alice_buckets_after_reset =
        db::xp_ledger::list_user_daily_xp_buckets(&pool, alice, TEST_GUILD_ID, 14, now)
            .await
            .unwrap();
    assert!(
        alice_buckets_after_reset
            .iter()
            .all(|b| b.total_xp == 0 && b.bonus_xp == 0),
        "per-user reset must not leave negative daily activity buckets"
    );

    // Alice earns +40 XP after her reset -> 7d period XP and today's bucket are +40 (not -460!).
    db::xp_ledger::award_passive_xp(
        &pool,
        &PassiveXpAwardInput {
            guild_id: TEST_GUILD_ID,
            user_id: alice,
            source: XpSource::Message,
            amount: 40,
            daily_cap: 1500,
            cooldown_seconds: None,
            reason: "Post-reset chat XP",
            idempotency_key: Some("wc:alice:post-reset"),
            now,
        },
    )
    .await
    .unwrap();

    let alice_rank_7d = db::xp_ledger::get_user_rank_window(
        &pool,
        alice,
        TEST_GUILD_ID,
        XpLeaderboardWindow::Days7,
        now,
    )
    .await
    .unwrap();
    assert_eq!(alice_rank_7d, Some((2, 40)));

    let alice_buckets_post =
        db::xp_ledger::list_user_daily_xp_buckets(&pool, alice, TEST_GUILD_ID, 14, now)
            .await
            .unwrap();
    let today_bucket = alice_buckets_post.last().unwrap();
    assert_eq!(today_bucket.total_xp, 40);
    assert_eq!(today_bucket.message_xp, 40);

    // Ledger API accepts `source=user_reset` filter.
    let ledger_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/xp/ledger?source=user_reset")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ledger_resp.status(), StatusCode::OK);
    let ledger_json = json_body(ledger_resp).await;
    assert_eq!(ledger_json["total"].as_i64(), Some(1));
    assert_eq!(
        ledger_json["entries"][0]["source"].as_str(),
        Some("user_reset")
    );

    // [COMM-14] Seed >500 ranked users so CSV export hits the 501-row sentinel & sets `X-WLM-Truncated: true`.
    let user_ids: Vec<i64> = (1..=505).map(|i| 700_000 + i).collect();
    sqlx::query(
        r#"
        INSERT INTO users (user_id, guild_id, xp, level)
        SELECT uid, $1, 100, 2
        FROM UNNEST($2::bigint[]) AS uid
        ON CONFLICT (user_id, guild_id) DO UPDATE SET xp = EXCLUDED.xp, level = EXCLUDED.level
        "#,
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(&user_ids)
    .execute(&pool)
    .await
    .unwrap();

    let csv_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/xp/export.csv?window=all_time")
                .header(header::COOKIE, &mod_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), StatusCode::OK);
    assert_eq!(
        csv_resp
            .headers()
            .get("x-wlm-truncated")
            .and_then(|v| v.to_str().ok()),
        Some("true"),
        "CSV export with >500 ranked users must set X-WLM-Truncated: true"
    );
    let csv_body = String::from_utf8(
        csv_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    let line_count = csv_body.lines().count();
    assert_eq!(line_count, 501, "expected 1 header + 500 data rows");
}

#[tokio::test]
async fn comm_03_priv_10_hyg_02_dashboard_xp_restriction_and_readiness_guards() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-wc-admin", 7100, true, true, true).await;
    let router = api::build_router(state);

    let target_uid = 880_001u64;
    let scope = format!("guild:{TEST_GUILD_ID}");

    // Seed initial XP before target opts out of XP tracking.
    db::xp_ledger::admin_set_xp_audited(
        &pool,
        TEST_GUILD_ID,
        target_uid,
        7100,
        200,
        "Seed before opt-out",
        Utc::now(),
    )
    .await
    .unwrap();

    // Target enables `xp_tracking` privacy restriction.
    db::privacy::restrictions::add_restriction(
        &pool,
        &scope,
        target_uid,
        "xp_tracking",
        Some("GDPR opt-out"),
    )
    .await
    .unwrap();

    // [PRIV-10] Positive `add` is rejected with 409 `privacy_restricted`.
    let add_pos = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"add","amount":150}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_pos.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(add_pos).await["code"].as_str(),
        Some("privacy_restricted")
    );

    // [PRIV-10] Increasing `set` is also rejected with 409 `privacy_restricted`.
    let set_higher = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"set","amount":500}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(set_higher.status(), StatusCode::CONFLICT);
    assert_eq!(
        json_body(set_higher).await["code"].as_str(),
        Some("privacy_restricted")
    );

    // Reductions and resets remain permitted and return `unlocked_rewards` in payload (`COMM-03`).
    let add_neg = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"add","amount":-50}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(add_neg.status(), StatusCode::OK);
    let neg_json = json_body(add_neg).await;
    assert_eq!(neg_json["new_xp"].as_i64(), Some(150));
    assert!(neg_json["unlocked_rewards"].is_array());

    let reset_ok = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/community/xp/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"action":"reset"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_ok.status(), StatusCode::OK);
    let reset_json = json_body(reset_ok).await;
    assert_eq!(reset_json["new_xp"].as_i64(), Some(0));
    assert_eq!(reset_json["unlocked_rewards"].as_array().unwrap().len(), 0);

    // [HYG-02 / COMM-20] Approval & Welcome Wagon API routes fail fast with 400 when not ready
    // (before touching Discord or enqueuing offline mutations).
    let approve_not_ready = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/members/{target_uid}/approve"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approve_not_ready.status(), StatusCode::BAD_REQUEST);

    let ww_list_not_ready = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/welcome-wagon/new-members")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_list_not_ready.status(), StatusCode::BAD_REQUEST);

    let ww_grad_not_ready = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/graduate/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_grad_not_ready.status(), StatusCode::BAD_REQUEST);

    let ww_batch_not_ready = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/welcome-wagon/graduate/batch")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"user_ids":["{target_uid}"]}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_batch_not_ready.status(), StatusCode::BAD_REQUEST);

    let ww_ungrad_not_ready = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/ungraduate/{target_uid}"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_ungrad_not_ready.status(), StatusCode::BAD_REQUEST);
}
