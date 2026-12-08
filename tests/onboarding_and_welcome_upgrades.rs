mod common;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::approval::{
    SelfAssignableRoleCheckInput, validate_self_assignable_role_attrs,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::guilds::ResolvedGuildConfig;
use wlm_discord_bot::db::onboarding::{census, checkins, self_roles, welcome_queue};
use wlm_discord_bot::db::privacy::erasure::{
    PrivacyScope, execute_member_erasure_scoped, preview_member_erasure_scoped,
};
use wlm_discord_bot::db::privacy::export::export_member_data_scoped;
use wlm_discord_bot::db::privacy::retention::run_retention_cleanup;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

const TEST_GUILD_ID: u64 = 1_382_491_029_384_756_289;
const OTHER_GUILD_ID: u64 = 1_382_491_029_384_756_999;
const TEST_ARCHIVE_SECRET: &str = "archive-secret-for-onboarding-and-welcome-tests-0123456789";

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

async fn json_body(resp: axum::response::Response) -> serde_json::Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn self_assignable_role_guard_blocks_unsafe_roles() {
    let gcfg = ResolvedGuildConfig {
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
        approval_enabled: false,
        approval_waiting_room_channel_id: None,
        approval_unapproved_role_id: None,
        approval_member_role_id: Some(200),
        pronoun_regex: wlm_discord_bot::config::DEFAULT_PRONOUN_REGEX.to_string(),
        pronoun_format_hint: None,
        welcome_wagon_enabled: true,
        welcome_wagon_role_id: Some(201),
        welcome_new_in_town_role_id: None,
        welcome_wagon_report_channel_id: None,
        welcome_celebration_channel_id: None,
        welcome_graduation_threshold: 50,
        flag_moderator_role_ids: HashSet::from([202]),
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
        tomato_splatted_role_id: None,
        tomato_splatted_role_enabled: false,
        tomato_splatted_role_disabled: false,
        tomato_chat_drops_enabled: false,
        busy_mode: "off".to_string(),
        busy_exempt_channel_ids: HashSet::new(),
        busy_exempt_category_ids: HashSet::new(),
        ..Default::default()
    };

    let safe = SelfAssignableRoleCheckInput {
        guild_id: TEST_GUILD_ID,
        role_id: 500,
        managed: false,
        permissions: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        role_position: 5,
        bot_top_rank: Some((10, Reverse(100))),
        supporter_role_id: Some(300),
        splatted_role_id: Some(301),
    };
    assert!(validate_self_assignable_role_attrs(&safe, &gcfg).is_ok());

    // @everyone blocked
    let mut everyone = safe;
    everyone.role_id = TEST_GUILD_ID;
    assert!(validate_self_assignable_role_attrs(&everyone, &gcfg).is_err());

    // Managed integration / booster role blocked
    let mut managed = safe;
    managed.managed = true;
    assert!(validate_self_assignable_role_attrs(&managed, &gcfg).is_err());

    // System / staff / onboarding roles blocked
    for sys_id in [200, 201, 202] {
        let mut sys = safe;
        sys.role_id = sys_id;
        assert!(
            validate_self_assignable_role_attrs(&sys, &gcfg).is_err(),
            "system role {sys_id} should be blocked"
        );
    }

    // Supporter & Splatted roles blocked
    let mut supp = safe;
    supp.role_id = 300;
    assert!(validate_self_assignable_role_attrs(&supp, &gcfg).is_err());

    let mut splat = safe;
    splat.role_id = 301;
    assert!(validate_self_assignable_role_attrs(&splat, &gcfg).is_err());

    // Privileged permissions blocked
    for bad_perm in [
        Permissions::ADMINISTRATOR,
        Permissions::MANAGE_ROLES,
        Permissions::KICK_MEMBERS,
        Permissions::MENTION_EVERYONE,
        Permissions::MANAGE_MESSAGES,
    ] {
        let mut priv_role = safe;
        priv_role.permissions = bad_perm;
        assert!(validate_self_assignable_role_attrs(&priv_role, &gcfg).is_err());
    }

    // Role at or above bot top rank blocked
    let mut equal_pos = safe;
    equal_pos.role_position = 10;
    equal_pos.role_id = 99; // lower ID wins equal position in Discord -> higher rank than bot (10, Reverse(100))
    assert!(validate_self_assignable_role_attrs(&equal_pos, &gcfg).is_err());

    let mut higher = safe;
    higher.role_position = 12;
    assert!(validate_self_assignable_role_attrs(&higher, &gcfg).is_err());
}

#[tokio::test]
async fn self_roles_and_census_crud_caps_consents_and_isolation() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-onb-admin", 5000, true, true, true).await;
    let ww_cookie =
        create_signed_session_cookie(&state, "sess-onb-ww", 5001, false, false, true).await;
    let router = api::build_router(state.clone());

    // Welcome Wagon volunteer can read self-roles/census, but cannot mutate (AdminAuth)
    let ww_read = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/onboarding/self-roles")
                .header(header::COOKIE, &ww_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_read.status(), StatusCode::OK);

    let ww_write = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/onboarding/self-roles/groups")
                .header(header::COOKIE, &ww_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "name": "Ping Roles", "selection_mode": "multi" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_write.status(), StatusCode::FORBIDDEN);

    // Admin creates a self-role group & option
    let created_group_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/onboarding/self-roles/groups")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "name": "Ping Roles",
                        "description": "Opt-in event pings",
                        "selection_mode": "multi",
                        "max_selections": 5
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created_group_resp.status(), StatusCode::CREATED);
    let created_group = json_body(created_group_resp).await;
    let group_id = created_group["id"].as_i64().unwrap();

    // Reject @everyone role_id
    let bad_opt = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/onboarding/self-roles/groups/{group_id}/options"
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "role_id": TEST_GUILD_ID.to_string(),
                        "label": "Everyone"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_opt.status(), StatusCode::BAD_REQUEST);

    // Add 25 valid options, verify 26th is rejected (Discord select-menu hard cap)
    for idx in 1..=25u64 {
        let opt = self_roles::add_option(
            &pool,
            TEST_GUILD_ID,
            group_id,
            &self_roles::UpsertSelfRoleOptionInput {
                role_id: 9_000_000_000_000_000 + idx,
                label: format!("Interest {idx}"),
                description: String::new(),
                emoji: None,
                sort_order: idx as i32,
            },
        )
        .await;
        assert!(opt.is_ok(), "option {idx} should succeed");
    }
    let opt26 = self_roles::add_option(
        &pool,
        TEST_GUILD_ID,
        group_id,
        &self_roles::UpsertSelfRoleOptionInput {
            role_id: 9_000_000_000_000_026,
            label: "Interest 26".into(),
            description: String::new(),
            emoji: None,
            sort_order: 26,
        },
    )
    .await;
    assert!(opt26.is_err());

    // Onboarding Census: configure category + options, save member selections, verify anonymized summary & multi-guild isolation
    let cat = census::create_category(
        &pool,
        TEST_GUILD_ID,
        Some(5000),
        &census::UpsertCensusCategoryInput {
            name: "How did you find us?".into(),
            prompt: "Pick one".into(),
            selection_mode: "single".into(),
            max_selections: 1,
            sort_order: 0,
            is_enabled: true,
        },
    )
    .await
    .unwrap();
    let opt_a = census::add_option(
        &pool,
        TEST_GUILD_ID,
        cat.id,
        &census::UpsertCensusOptionInput {
            label: "Friend invite".into(),
            description: String::new(),
            emoji: Some("🤝".into()),
            role_id: Some(9_100_000_000_000_001),
            sort_order: 0,
        },
    )
    .await
    .unwrap();
    let opt_b = census::add_option(
        &pool,
        TEST_GUILD_ID,
        cat.id,
        &census::UpsertCensusOptionInput {
            label: "Website".into(),
            description: String::new(),
            emoji: None,
            role_id: None,
            sort_order: 1,
        },
    )
    .await
    .unwrap();

    // Single-select rejects 2 picks at once
    assert!(
        census::replace_member_category_responses(
            &pool,
            TEST_GUILD_ID,
            7001,
            cat.id,
            &[opt_a.id, opt_b.id],
        )
        .await
        .is_err()
    );

    census::replace_member_category_responses(&pool, TEST_GUILD_ID, 7001, cat.id, &[opt_a.id])
        .await
        .unwrap();
    census::replace_member_category_responses(&pool, TEST_GUILD_ID, 7002, cat.id, &[opt_b.id])
        .await
        .unwrap();

    // Aggregate summary counts both respondents without exposing individual IDs
    let summary = census::get_aggregate_summary(&pool, TEST_GUILD_ID)
        .await
        .unwrap();
    assert_eq!(summary.total_unique_respondents, 2);
    assert_eq!(summary.categories.len(), 1);
    assert_eq!(summary.categories[0].unique_respondents, 2);
    assert_eq!(summary.categories[0].options[0].response_count, 1);
    assert_eq!(summary.categories[0].options[1].response_count, 1);

    // Other guild sees 0 respondents & 0 categories (strict tenant isolation)
    let other_summary = census::get_aggregate_summary(&pool, OTHER_GUILD_ID)
        .await
        .unwrap();
    assert_eq!(other_summary.total_unique_respondents, 0);
    assert!(other_summary.categories.is_empty());

    // Clearing member responses returns mapped role IDs for cleanup
    let (deleted, mapped_roles) = census::clear_member_responses(&pool, TEST_GUILD_ID, 7001)
        .await
        .unwrap();
    assert_eq!(deleted, 1);
    assert_eq!(mapped_roles, vec![9_100_000_000_000_001]);
}

#[tokio::test]
async fn welcome_queue_claiming_engage_undo_escalation_and_rbac() {
    let pool = test_pool().await;
    let state = test_state(pool.clone());
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-wq-admin", 5000, true, true, true).await;
    let ww1_cookie =
        create_signed_session_cookie(&state, "sess-wq-1", 5001, false, false, true).await;
    let ww2_cookie =
        create_signed_session_cookie(&state, "sess-wq-2", 5002, false, false, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-wq-mod", 5003, false, true, false).await;
    let router = api::build_router(state.clone());

    let newcomer_id: u64 = 8_000_000_000_000_123;
    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, newcomer_id, None)
        .await
        .unwrap();

    // Volunteer 1 claims newcomer
    let claim1 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/claim"))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(claim1.status(), StatusCode::OK);

    // Volunteer 2 gets 409 Conflict (already_claimed) even if they send force: true (not admin)
    let claim2 = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/claim"))
                .header(header::COOKIE, &ww2_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"force":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(claim2.status(), StatusCode::CONFLICT);
    let body2 = json_body(claim2).await;
    assert_eq!(body2["code"], "already_claimed");

    // Admin can take over with force: true
    let admin_claim = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/claim"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"force":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_claim.status(), StatusCode::OK);
    let claimed_row = json_body(admin_claim).await;
    assert_eq!(claimed_row["claimed_by"], "5000");

    // Mark Engaged -> Revert restores 'claimed' cleanly
    let eng = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/engage"))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(eng.status(), StatusCode::OK);
    assert_eq!(json_body(eng).await["status"], "engaged");

    let rev = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/revert"))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rev.status(), StatusCode::OK);
    assert_eq!(json_body(rev).await["status"], "claimed");

    // Volunteer updates handoff note & escalates
    let note_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/note"))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"notes":"Welcomed in #introductions"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(note_resp.status(), StatusCode::OK);

    let esc_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/welcome-wagon/queue/{newcomer_id}/escalate"))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"reason":"Asked a sensitive policy question"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(esc_resp.status(), StatusCode::OK);
    assert_eq!(json_body(esc_resp).await["status"], "escalated");

    // Plain Welcome Wagon volunteer CANNOT resolve escalation (ModeratorAuth required); Moderator CAN
    let ww_resolve = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/welcome-wagon/queue/{newcomer_id}/resolve-escalation"
                ))
                .header(header::COOKIE, &ww1_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ww_resolve.status(), StatusCode::FORBIDDEN);

    let mod_resolve = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!(
                    "/api/welcome-wagon/queue/{newcomer_id}/resolve-escalation"
                ))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"next_status":"engaged"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_resolve.status(), StatusCode::OK);
    assert_eq!(json_body(mod_resolve).await["status"], "engaged");
}

#[tokio::test]
async fn checkins_falling_off_and_gdpr_export_erasure_retention() {
    let pool = test_pool().await;
    let target_uid: u64 = 8_500_000_000_000_777;
    let active_uid: u64 = 8_500_000_000_000_888;
    let staff_uid: u64 = 8_500_000_000_000_999;

    // Seed an old quiet newcomer (10 days ago, 0 msgs, 0 XP) and an active newcomer (10 days ago, 5 msgs)
    let ten_days_ago = (Utc::now() - Duration::days(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    db::levels::set_user_approved(&pool, target_uid, TEST_GUILD_ID, true)
        .await
        .unwrap();
    db::levels::set_user_approved(&pool, active_uid, TEST_GUILD_ID, true)
        .await
        .unwrap();
    db::activity::increment_message_count(&pool, TEST_GUILD_ID, active_uid)
        .await
        .unwrap();

    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, target_uid, Some(&ten_days_ago))
        .await
        .unwrap();
    welcome_queue::enqueue_welcome_item(&pool, TEST_GUILD_ID, active_uid, Some(&ten_days_ago))
        .await
        .unwrap();
    welcome_queue::claim_welcome_item(&pool, TEST_GUILD_ID, target_uid, staff_uid, false)
        .await
        .unwrap();

    // Falling-off detector selects ONLY the 0-msg/0-XP newcomer
    let seven_days_ago = (Utc::now() - Duration::days(7))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let candidates =
        welcome_queue::list_falling_off_candidates(&pool, TEST_GUILD_ID, &seven_days_ago)
            .await
            .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].user_id as u64, target_uid);

    // Schedule 3 check-in DMs starting 5 days ago -> first 2 are due, atomic claim returns them once
    let five_days_ago = Utc::now() - Duration::days(5);
    let inserted = checkins::schedule_member_checkins(
        &pool,
        TEST_GUILD_ID,
        target_uid,
        five_days_ago,
        &[24, 72, 168],
    )
    .await
    .unwrap();
    assert_eq!(inserted, 3);

    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let claimed = checkins::claim_due_checkins(&pool, TEST_GUILD_ID, &now_iso, 10)
        .await
        .unwrap();
    assert_eq!(claimed.len(), 2);
    // Second claim returns 0 (at-most-once guarantee)
    let claimed_again = checkins::claim_due_checkins(&pool, TEST_GUILD_ID, &now_iso, 10)
        .await
        .unwrap();
    assert!(claimed_again.is_empty());

    // Privacy opt-out 'checkin_dms' works and is stored in processing_restrictions
    let scope_key = db::networks::guild_scope_key(TEST_GUILD_ID);
    let (restr, created) = db::privacy::restrictions::add_restriction(
        &pool,
        &scope_key,
        target_uid,
        "checkin_dms",
        Some("Paused via button"),
    )
    .await
    .unwrap();
    assert!(created);
    assert_eq!(restr.restriction_type, "checkin_dms");

    // Seed census response + census_data consent for target_uid
    let cat = census::create_category(
        &pool,
        TEST_GUILD_ID,
        Some(staff_uid),
        &census::UpsertCensusCategoryInput {
            name: "Pronoun Check".into(),
            prompt: String::new(),
            selection_mode: "single".into(),
            max_selections: 1,
            sort_order: 0,
            is_enabled: true,
        },
    )
    .await
    .unwrap();
    let opt = census::add_option(
        &pool,
        TEST_GUILD_ID,
        cat.id,
        &census::UpsertCensusOptionInput {
            label: "Yes".into(),
            description: String::new(),
            emoji: None,
            role_id: None,
            sort_order: 0,
        },
    )
    .await
    .unwrap();
    census::replace_member_category_responses(&pool, TEST_GUILD_ID, target_uid, cat.id, &[opt.id])
        .await
        .unwrap();
    db::privacy::consents::grant_consent(
        &pool,
        &scope_key,
        target_uid,
        "census_data",
        "onboarding",
    )
    .await
    .unwrap();

    // GDPR Export includes census responses, welcome_queue (without internal notes), and onboarding_checkin_dms
    let scope = PrivacyScope::for_guild(&pool, TEST_GUILD_ID).await.unwrap();
    let exported = export_member_data_scoped(&pool, target_uid, &scope)
        .await
        .unwrap();
    assert_eq!(
        exported.sections["onboarding_census_responses"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        exported.sections["welcome_queue"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        exported.sections["onboarding_checkin_dms"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // GDPR Erasure preview & execute hard-delete target_uid's onboarding data
    let preview = preview_member_erasure_scoped(&pool, target_uid, &scope)
        .await
        .unwrap();
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "onboarding_census_responses" && s.row_count == 1)
    );
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "welcome_queue_items" && s.row_count == 1)
    );
    assert!(
        preview
            .steps
            .iter()
            .any(|s| s.category == "onboarding_checkin_dms" && s.row_count == 3)
    );

    let (executed, _) = execute_member_erasure_scoped(&pool, target_uid, &scope)
        .await
        .unwrap();
    assert!(
        executed
            .steps
            .iter()
            .any(|s| s.category == "onboarding_census_responses" && s.row_count == 1)
    );
    assert!(
        census::get_member_selected_option_ids(&pool, TEST_GUILD_ID, target_uid)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        welcome_queue::get_welcome_item(&pool, TEST_GUILD_ID, target_uid)
            .await
            .unwrap()
            .is_none()
    );

    // Erasing staff_uid anonymizes created_by on census category without deleting server config
    let (staff_erased, _) = execute_member_erasure_scoped(&pool, staff_uid, &scope)
        .await
        .unwrap();
    assert!(
        staff_erased
            .steps
            .iter()
            .any(|s| s.category == "onboarding_staff_actor_refs" && s.row_count >= 1)
    );

    // Retention cleanup prunes aged terminal check-in DMs & graduated/departed queue rows
    let old_iso = (Utc::now() - Duration::days(120))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        "INSERT INTO onboarding_checkin_dms (guild_id, user_id, step_index, scheduled_for, status, sent_at)
         VALUES ($1, $2, 1, $3, 'sent', $3)",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(active_uid as i64)
    .bind(&old_iso)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE welcome_queue_items SET status = 'graduated', updated_at = $3
         WHERE guild_id = $1 AND user_id = $2",
    )
    .bind(TEST_GUILD_ID as i64)
    .bind(active_uid as i64)
    .bind(&old_iso)
    .execute(&pool)
    .await
    .unwrap();

    let retention = run_retention_cleanup(&pool, TEST_GUILD_ID, TEST_ARCHIVE_SECRET)
        .await
        .unwrap();
    assert_eq!(retention.checkin_dms_pruned, 1);
    assert_eq!(retention.welcome_queue_pruned, 1);
}
