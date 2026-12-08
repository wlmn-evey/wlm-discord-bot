mod common;

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_member_session_cookie,
    create_signed_session_cookie, mock_discord_channel, mock_discord_member, mock_discord_role,
    raw_test_pool, test_pool,
};
use serenity::model::channel::ChannelType;
use serenity::model::id::{ChannelId, GuildId};
use serenity::model::permissions::Permissions;
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::flag_abuse::{
    check_active_restriction_for_member, on_channel_flag_persisted,
    on_dedup_blocked_yellow_attempt, sweep_expired_restrictions_for_guild,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::flag_abuse::{
    self, EVENT_CHANNEL_VELOCITY, EVENT_MEMBER_BURST, EVENT_MEMBER_CROSS_CHANNEL,
    EVENT_MEMBER_FALSE_ALARM, NewFlagAbuseEvent, NewFlagRestriction, SOURCE_AUTO_BURST,
    SOURCE_AUTO_FALSE_ALARM, SOURCE_MANUAL,
};
use wlm_discord_bot::db::moderation::{self, ModerationLogFilter};
use wlm_discord_bot::db::privacy::erasure::{
    PrivacyScope, execute_member_erasure_scoped, preview_member_erasure_scoped,
};
use wlm_discord_bot::db::privacy::export::export_member_data_scoped;
use wlm_discord_bot::db::privacy::retention::run_retention_cleanup;
use wlm_discord_bot::db::warnings::{self, FlagType};
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 777_000_000_000_000_001;
const GUILD_B: u64 = 777_000_000_000_000_002;
const CHANNEL_1: u64 = 777_000_000_000_100_001;
const MEMBER_ID: u64 = 777_000_000_000_200_001;
const MEMBER_TWO: u64 = 777_000_000_000_200_002;
const MOD_ID: u64 = 777_000_000_000_300_001;
const ADMIN_ID: u64 = 777_000_000_000_300_002;
const WW_ID: u64 = 777_000_000_000_300_003;

fn build_test_state(pool: sqlx::PgPool, guild_id: u64, with_bot_token: bool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "flag-abuse-test-session-secret-0123456789abcdef0123456789".into(),
    );
    env.insert(
        "PRIVACY_ARCHIVE_HASH_SECRET".into(),
        "flag-abuse-privacy-archive-hmac-secret-0123456789abcdef0123".into(),
    );
    if with_bot_token {
        env.insert(
            "DISCORD_BOT_TOKEN".into(),
            "dummy-bot-token-for-offline-fail-closed-test".into(),
        );
    }
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn send_req(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    with_csrf: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req_builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        req_builder = req_builder.header(header::COOKIE, c);
    }
    if with_csrf {
        req_builder = req_builder.header("x-requested-with", "fetch");
    }
    let req = match body {
        Some(payload) => req_builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap(),
        None => req_builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_req(app, method, uri, Some(cookie), true, body).await
}

#[tokio::test]
async fn migration_0022_backfills_legacy_resolution_outcomes_and_enforces_velocity_check() {
    let pool = raw_test_pool().await;

    // 1. Apply migrations 0001..=0021 to simulate a real pre-0022 production PostgreSQL schema.
    let mut pre_0022 = sqlx::migrate!("./migrations");
    let pre_0022_list: Vec<_> = pre_0022
        .migrations
        .iter()
        .filter(|m| m.version <= 21)
        .cloned()
        .collect();
    assert_eq!(
        pre_0022_list.len(),
        21,
        "expected 21 migrations prior to 0022"
    );
    pre_0022.migrations = std::borrow::Cow::Owned(pre_0022_list);
    pre_0022.set_ignore_missing(true);
    pre_0022
        .run(&pool)
        .await
        .expect("run migrations 0001..=0021");

    // 2. Seed pre-0022 warnings directly (both resolved and active rows) before 0022 runs.
    let insert_pre_0022_warning = |is_active: bool, note: &str, reason: &str| {
        let pool = pool.clone();
        let note = note.to_string();
        let reason = reason.to_string();
        async move {
            sqlx::query_scalar::<_, i64>(
                r#"
                INSERT INTO warnings (
                    guild_id, channel_id, user_id, moderator_id, reason, warning_type,
                    is_active, resolution_note
                )
                VALUES ($1, $2, NULL, $3, $4, 'yellow', $5, $6)
                RETURNING id
                "#,
            )
            .bind(GUILD_A as i64)
            .bind(CHANNEL_1 as i64)
            .bind(MEMBER_ID as i64)
            .bind(reason)
            .bind(is_active)
            .bind(note)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    let id_false =
        insert_pre_0022_warning(false, "[False Alarm] No issue found", "legacy false alarm").await;
    let id_escalated =
        insert_pre_0022_warning(false, "[Escalated] Handed to admins", "legacy escalated").await;
    let id_addressed =
        insert_pre_0022_warning(false, "[Addressed] Calmed chat down", "legacy addressed").await;
    let id_plain = insert_pre_0022_warning(false, "Resolved without tag", "legacy plain").await;
    let id_active_with_note = insert_pre_0022_warning(
        true,
        "[False Alarm] Reopened flag must stay NULL",
        "legacy active with residual note",
    )
    .await;

    // 3. Execute the REAL migration 0022 (and remaining migrations) via sqlx::migrate!().
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("real migration 0022 upgrade should succeed");

    assert_eq!(
        warnings::get_warning_by_id(&pool, GUILD_A, id_false)
            .await
            .unwrap()
            .unwrap()
            .resolution_outcome
            .as_deref(),
        Some("false_alarm")
    );
    assert_eq!(
        warnings::get_warning_by_id(&pool, GUILD_A, id_escalated)
            .await
            .unwrap()
            .unwrap()
            .resolution_outcome
            .as_deref(),
        Some("escalated")
    );
    assert_eq!(
        warnings::get_warning_by_id(&pool, GUILD_A, id_addressed)
            .await
            .unwrap()
            .unwrap()
            .resolution_outcome
            .as_deref(),
        Some("addressed")
    );
    assert_eq!(
        warnings::get_warning_by_id(&pool, GUILD_A, id_plain)
            .await
            .unwrap()
            .unwrap()
            .resolution_outcome,
        None
    );
    assert_eq!(
        warnings::get_warning_by_id(&pool, GUILD_A, id_active_with_note)
            .await
            .unwrap()
            .unwrap()
            .resolution_outcome,
        None,
        "real migration 0022 must leave active warnings with NULL resolution_outcome"
    );

    // DB CHECK constraint must reject velocity escalation events that include a reporter user_id.
    let bad_insert = sqlx::query(
        r#"
        INSERT INTO safety_flag_abuse_events (
            guild_id, event_type, channel_id, user_id, window_count, distinct_count, threshold, summary
        )
        VALUES ($1, 'channel_velocity_escalation', $2, $3, 3, 2, 3, 'should fail')
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(CHANNEL_1 as i64)
    .bind(MEMBER_ID as i64)
    .execute(&pool)
    .await;
    assert!(
        bad_insert.is_err(),
        "velocity escalation rows must never persist a reporter user_id"
    );
}

#[tokio::test]
async fn settings_validation_rbac_and_multi_guild_isolation() {
    let pool = test_pool().await;
    let state_a = build_test_state(pool.clone(), GUILD_A, false);
    let state_b = build_test_state(pool.clone(), GUILD_B, false);

    let admin_a =
        create_signed_session_cookie(&state_a, "sess-admin-a", ADMIN_ID, true, true, false).await;
    let mod_a =
        create_signed_session_cookie(&state_a, "sess-mod-a", MOD_ID, false, true, false).await;
    let ww_a = create_signed_session_cookie(&state_a, "sess-ww-a", WW_ID, false, false, true).await;
    let member_a =
        create_signed_member_session_cookie(&state_a, "sess-mem-a", MEMBER_ID, true).await;
    let admin_b =
        create_signed_session_cookie(&state_b, "sess-admin-b", ADMIN_ID, true, true, false).await;

    let app_a = build_router(state_a.clone());
    let app_b = build_router(state_b.clone());

    // Welcome Wagon and normal Member are forbidden on all abuse endpoints.
    for cookie in [&ww_a, &member_a] {
        let (st_get, _) = send_json(
            &app_a,
            Method::GET,
            "/api/flags/abuse/settings",
            cookie,
            None,
        )
        .await;
        assert_eq!(st_get, StatusCode::FORBIDDEN);
        let (st_res, _) = send_json(
            &app_a,
            Method::GET,
            "/api/flags/abuse/restrictions",
            cookie,
            None,
        )
        .await;
        assert_eq!(st_res, StatusCode::FORBIDDEN);
        let (st_ev, _) =
            send_json(&app_a, Method::GET, "/api/flags/abuse/events", cookie, None).await;
        assert_eq!(st_ev, StatusCode::FORBIDDEN);
    }

    // Non-admin Moderator can GET settings but gets 403 on PUT settings.
    let (st_mod_get, defaults) = send_json(
        &app_a,
        Method::GET,
        "/api/flags/abuse/settings",
        &mod_a,
        None,
    )
    .await;
    assert_eq!(st_mod_get, StatusCode::OK);
    assert_eq!(defaults["daily_flag_cap"], 5);
    assert_eq!(defaults["velocity_threshold"], 3);
    assert_eq!(defaults["auto_restrict_false_alarm_threshold"], 5);

    let valid_update = json!({
        "daily_flag_cap": 8,
        "velocity_escalation_enabled": true,
        "velocity_window_minutes": 12,
        "velocity_threshold": 4,
        "velocity_distinct_reporters_min": 2,
        "velocity_cooldown_minutes": 20,
        "repeat_pattern_enabled": true,
        "burst_window_minutes": 25,
        "burst_threshold": 3,
        "cross_channel_window_minutes": 45,
        "cross_channel_threshold": 3,
        "false_alarm_window_days": 14,
        "false_alarm_threshold": 3,
        "pattern_alert_cooldown_minutes": 60,
        "auto_restrict_enabled": true,
        "auto_restrict_false_alarm_threshold": 5,
        "auto_restrict_burst_threshold": 5,
        "auto_restrict_duration_hours": 12,
        "default_manual_restriction_hours": 48,
        "dm_on_restriction_change": false
    });

    let (st_mod_put, _) = send_json(
        &app_a,
        Method::PUT,
        "/api/flags/abuse/settings",
        &mod_a,
        Some(valid_update.clone()),
    )
    .await;
    assert_eq!(st_mod_put, StatusCode::FORBIDDEN);

    // Out-of-range bounds & distinct_reporters_min > velocity_threshold return 400.
    let mut bad_cap = valid_update.clone();
    bad_cap["daily_flag_cap"] = json!(0);
    let (st_bad_cap, _) = send_json(
        &app_a,
        Method::PUT,
        "/api/flags/abuse/settings",
        &admin_a,
        Some(bad_cap),
    )
    .await;
    assert_eq!(st_bad_cap, StatusCode::BAD_REQUEST);

    let mut bad_reporters = valid_update.clone();
    bad_reporters["velocity_threshold"] = json!(3);
    bad_reporters["velocity_distinct_reporters_min"] = json!(4);
    let (st_bad_rep, err_rep) = send_json(
        &app_a,
        Method::PUT,
        "/api/flags/abuse/settings",
        &admin_a,
        Some(bad_reporters),
    )
    .await;
    assert_eq!(st_bad_rep, StatusCode::BAD_REQUEST);
    assert!(
        err_rep["error"]
            .as_str()
            .unwrap_or("")
            .contains("cannot exceed")
    );

    // Admin PUT persists cleanly for Guild A.
    let (st_admin_put, saved_a) = send_json(
        &app_a,
        Method::PUT,
        "/api/flags/abuse/settings",
        &admin_a,
        Some(valid_update),
    )
    .await;
    assert_eq!(st_admin_put, StatusCode::OK);
    assert_eq!(saved_a["daily_flag_cap"], 8);
    assert_eq!(saved_a["default_manual_restriction_hours"], 48);
    assert_eq!(saved_a["dm_on_restriction_change"], false);

    // Seed restriction + abuse event in Guild A, then confirm Guild B is completely isolated.
    let (st_create, _) = send_json(
        &app_a,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &mod_a,
        Some(json!({
            "user_id": MEMBER_ID.to_string(),
            "duration_hours": 12,
            "reason": "Repeated spam flags in general",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED);

    flag_abuse::record_abuse_event(
        &pool,
        &NewFlagAbuseEvent {
            guild_id: GUILD_A,
            event_type: EVENT_MEMBER_BURST,
            channel_id: Some(CHANNEL_1),
            user_id: Some(MEMBER_ID),
            trigger_flag_id: None,
            window_count: 3,
            distinct_count: 1,
            threshold: 3,
            summary: "Guild A burst signal",
            auto_restricted: false,
        },
    )
    .await
    .unwrap();

    let (st_b_set, b_settings) = send_json(
        &app_b,
        Method::GET,
        "/api/flags/abuse/settings",
        &admin_b,
        None,
    )
    .await;
    assert_eq!(st_b_set, StatusCode::OK);
    assert_eq!(b_settings["daily_flag_cap"], 5);
    assert_eq!(b_settings["default_manual_restriction_hours"], 24);

    let (st_b_res, b_restrictions) = send_json(
        &app_b,
        Method::GET,
        "/api/flags/abuse/restrictions?status=all",
        &admin_b,
        None,
    )
    .await;
    assert_eq!(st_b_res, StatusCode::OK);
    assert_eq!(b_restrictions["active_count"], 0);
    assert_eq!(b_restrictions["total_count"], 0);

    let (st_b_ev, b_events) = send_json(
        &app_b,
        Method::GET,
        "/api/flags/abuse/events",
        &admin_b,
        None,
    )
    .await;
    assert_eq!(st_b_ev, StatusCode::OK);
    assert_eq!(b_events["total_count"], 0);
}

#[tokio::test]
async fn false_alarm_resolution_triggers_pattern_alert_auto_restrict_and_reopen_clears_outcome() {
    let pool = test_pool().await;
    let state = build_test_state(pool.clone(), GUILD_A, false);
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-fa-mod", MOD_ID, false, true, false).await;
    let app = build_router(state.clone());

    let mut flag_ids = Vec::new();
    for i in 1..=5 {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            CHANNEL_1,
            MEMBER_ID,
            &format!("Channel flag #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        flag_ids.push(fid);
    }

    // Invalid resolution outcome returns 400 Bad Request.
    let (st_invalid, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/flags/{}/resolve", flag_ids[0]),
        &mod_cookie,
        Some(json!({ "outcome": "invalid_outcome" })),
    )
    .await;
    assert_eq!(st_invalid, StatusCode::BAD_REQUEST);

    // Resolve flags 1 & 2 as false_alarm -> below threshold 3, no pattern event yet.
    for fid in &flag_ids[0..2] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/flags/{fid}/resolve"),
            &mod_cookie,
            Some(json!({ "outcome": "false_alarm", "resolution_note": "No conflict found" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (events_before, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_MEMBER_FALSE_ALARM), 10, 0)
            .await
            .unwrap();
    assert!(events_before.is_empty());

    // Resolve flag 3 as false_alarm -> reaches threshold 3 -> logs pattern alert (no auto-restrict yet).
    let (st3, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/flags/{}/resolve", flag_ids[2]),
        &mod_cookie,
        Some(json!({ "outcome": "false_alarm" })),
    )
    .await;
    assert_eq!(st3, StatusCode::OK);

    let row3 = warnings::get_warning_by_id(&pool, GUILD_A, flag_ids[2])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row3.resolution_outcome.as_deref(), Some("false_alarm"));

    let (events_at_3, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_MEMBER_FALSE_ALARM), 10, 0)
            .await
            .unwrap();
    assert_eq!(events_at_3.len(), 1);
    assert!(!events_at_3[0].auto_restricted);
    assert_eq!(events_at_3[0].window_count, 3);
    assert!(
        flag_abuse::get_active_restriction(&pool, GUILD_A, MEMBER_ID)
            .await
            .unwrap()
            .is_none()
    );

    // Reopening flag 3 clears resolution_outcome back to NULL.
    let (st_reopen, _) = send_json(
        &app,
        Method::POST,
        &format!("/api/flags/{}/reopen", flag_ids[2]),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st_reopen, StatusCode::OK);
    let reopened = warnings::get_warning_by_id(&pool, GUILD_A, flag_ids[2])
        .await
        .unwrap()
        .unwrap();
    assert!(reopened.is_active);
    assert_eq!(reopened.resolution_outcome, None);

    // Re-resolve flag 3 and resolve flags 4 & 5 as false_alarm -> reaches threshold 5 -> auto-restricts!
    for fid in &flag_ids[2..5] {
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/flags/{fid}/resolve"),
            &mod_cookie,
            Some(json!({ "outcome": "false_alarm", "resolution_note": "Confirmed false alarm" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let restriction = flag_abuse::get_active_restriction(&pool, GUILD_A, MEMBER_ID)
        .await
        .unwrap()
        .expect("5 false alarms must trigger automatic temporary flag restriction");
    assert_eq!(restriction.source, SOURCE_AUTO_FALSE_ALARM);
    assert_eq!(restriction.moderator_id, 0);
    assert!(restriction.trigger_summary.is_some());

    // Fail-closed runtime eligibility check hides trigger_summary and omits /ask-a-mod open until Ask a Mod has a host channel.
    let block_msg_no_am = check_active_restriction_for_member(&state, GUILD_A, MEMBER_ID)
        .await
        .expect_err("auto-restricted member must be blocked");
    assert!(!block_msg_no_am.contains("/ask-a-mod open"));
    assert!(block_msg_no_am.contains("message a moderator directly"));
    assert!(
        !block_msg_no_am.contains(restriction.trigger_summary.as_deref().unwrap()),
        "member block notice must never expose internal trigger_summary"
    );

    // Once Ask a Mod is enabled & has a host channel configured, the block notice includes /ask-a-mod open.
    wlm_discord_bot::db::ask_mod::settings::upsert_settings(
        &pool,
        GUILD_A,
        &wlm_discord_bot::db::ask_mod::settings::AskModSettingsUpdate {
            enabled: true,
            parent_channel_id: Some(9_900_001),
            staff_alert_channel_id: None,
            ping_role_ids: vec![],
            max_open_per_user: 2,
            cooldown_minutes: 5,
            auto_archive_minutes: 4320,
            welcome_message: None,
            dm_on_close: true,
        },
    )
    .await
    .unwrap();
    let block_msg = check_active_restriction_for_member(&state, GUILD_A, MEMBER_ID)
        .await
        .expect_err("auto-restricted member must be blocked");
    assert!(block_msg.contains("/ask-a-mod open"));
    assert!(
        !block_msg.contains(restriction.trigger_summary.as_deref().unwrap()),
        "member block notice must never expose internal trigger_summary"
    );

    // Offline bot fail-closed check: when DISCORD_BOT_TOKEN is configured and Discord is disconnected,
    // false-alarm resolution must NOT trigger pattern alerts or auto-restrict (staff exemption cannot be verified).
    let offline_state = build_test_state(pool.clone(), GUILD_A, true);
    let offline_mod = create_signed_session_cookie(
        &offline_state,
        "sess-fa-offline-mod",
        MOD_ID,
        false,
        true,
        false,
    )
    .await;
    let offline_app = build_router(offline_state);
    for i in 1..=5 {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            CHANNEL_1,
            MEMBER_TWO,
            &format!("Offline false-alarm flag #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        let (st, _) = send_json(
            &offline_app,
            Method::POST,
            &format!("/api/flags/{fid}/resolve"),
            &offline_mod,
            Some(json!({ "outcome": "false_alarm" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    assert!(
        flag_abuse::get_active_restriction(&pool, GUILD_A, MEMBER_TWO)
            .await
            .unwrap()
            .is_none(),
        "offline false-alarm resolution must fail closed without auto-restricting"
    );
}

#[tokio::test]
async fn restriction_lifecycle_conflict_offline_fail_closed_realtime_expiry_and_sweep() {
    let pool = test_pool().await;

    // 1. Offline bot fail-closed check when DISCORD_BOT_TOKEN is configured without an active handle.
    let offline_state = build_test_state(pool.clone(), GUILD_A, true);
    let offline_mod = create_signed_session_cookie(
        &offline_state,
        "sess-offline-mod",
        MOD_ID,
        false,
        true,
        false,
    )
    .await;
    let offline_app = build_router(offline_state);
    let (st_offline, offline_body) = send_json(
        &offline_app,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &offline_mod,
        Some(json!({
            "user_id": MEMBER_ID.to_string(),
            "duration_hours": 24,
            "reason": "Testing offline fail closed"
        })),
    )
    .await;
    assert_eq!(st_offline, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(offline_body["code"], "bot_offline");

    // 2. Normal API lifecycle (headless test mode without DISCORD_BOT_TOKEN).
    let state = build_test_state(pool.clone(), GUILD_A, false);
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-life-mod", MOD_ID, false, true, false).await;
    let app = build_router(state.clone());

    // Self-restriction is forbidden.
    let (st_self, self_body) = send_json(
        &app,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &mod_cookie,
        Some(json!({
            "user_id": MOD_ID.to_string(),
            "duration_hours": 12,
            "reason": "Attempting self restriction"
        })),
    )
    .await;
    assert_eq!(st_self, StatusCode::FORBIDDEN);
    assert_eq!(self_body["code"], "self_restriction_forbidden");

    // Create manual restriction.
    let (st_create, created_body) = send_json(
        &app,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &mod_cookie,
        Some(json!({
            "user_id": MEMBER_ID.to_string(),
            "duration_hours": 12,
            "reason": "Repeated unprompted channel flags",
            "dm_user": false
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED);
    assert_eq!(created_body["active_count"], 1);
    assert_eq!(created_body["restriction"]["source"], SOURCE_MANUAL);
    assert_eq!(created_body["restriction"]["is_active"], true);

    // Duplicate active restriction returns 409 already_restricted.
    let (st_dup, dup_body) = send_json(
        &app,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &mod_cookie,
        Some(json!({
            "user_id": MEMBER_ID.to_string(),
            "duration_hours": 24,
            "reason": "Second overlapping restriction"
        })),
    )
    .await;
    assert_eq!(st_dup, StatusCode::CONFLICT);
    assert_eq!(dup_body["code"], "already_restricted");

    // Member is blocked right now.
    assert!(
        check_active_restriction_for_member(&state, GUILD_A, MEMBER_ID)
            .await
            .is_err()
    );

    // Lift early via DELETE with empty body (must work cleanly).
    let (st_lift, lift_body) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/flags/abuse/restrictions/{MEMBER_ID}"),
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st_lift, StatusCode::OK);
    assert_eq!(lift_body["lifted"], true);
    assert_eq!(lift_body["active_count"], 0);
    assert_eq!(lift_body["restriction"]["is_active"], false);

    // Member is unblocked immediately.
    assert!(
        check_active_restriction_for_member(&state, GUILD_A, MEMBER_ID)
            .await
            .is_ok()
    );

    // Verify moderation_log category='warnings_flags' includes both flag_restricted & flag_unrestricted.
    let (mod_actions, _) = moderation::list_actions_filtered(
        &pool,
        GUILD_A,
        &ModerationLogFilter {
            category: Some("warnings_flags"),
            limit: 50,
            offset: 0,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let action_names: Vec<&str> = mod_actions.iter().map(|r| r.action.as_str()).collect();
    assert!(action_names.contains(&"flag_restricted"));
    assert!(action_names.contains(&"flag_unrestricted"));

    // Real-time expiry & idempotent background sweep test.
    let expiring = flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id: GUILD_A,
            user_id: MEMBER_ID,
            source: SOURCE_MANUAL,
            moderator_id: MOD_ID,
            reason: "Expiring restriction test",
            trigger_summary: None,
            case_id: None,
            duration_hours: 1,
        },
    )
    .await
    .unwrap();

    let expired_iso = (Utc::now() - Duration::minutes(5))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE safety_flag_restrictions SET expires_at = $1 WHERE id = $2")
        .bind(&expired_iso)
        .bind(expiring.id)
        .execute(&pool)
        .await
        .unwrap();

    // Real-time check immediately unblocks BEFORE the background sweep runs.
    assert!(
        check_active_restriction_for_member(&state, GUILD_A, MEMBER_ID)
            .await
            .is_ok(),
        "expired restriction must unblock in real time before worker ticks"
    );
    assert_eq!(
        flag_abuse::count_active_restrictions(&pool, GUILD_A)
            .await
            .unwrap(),
        0
    );

    // Background worker sweep claims expired row atomically and is idempotent on repeat run.
    let swept_first = sweep_expired_restrictions_for_guild(&state, GUILD_A)
        .await
        .unwrap();
    assert_eq!(swept_first.len(), 1);
    assert_eq!(swept_first[0].id, expiring.id);
    assert_eq!(swept_first[0].lifted_by, Some(0));
    assert!(swept_first[0].lifted_at.is_some());

    let swept_second = sweep_expired_restrictions_for_guild(&state, GUILD_A)
        .await
        .unwrap();
    assert!(
        swept_second.is_empty(),
        "second expiry sweep must be a no-op (idempotent)"
    );

    // Also confirm creating a new restriction succeeds even if a previous row expired before sweep.
    let expired_unswept = flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id: GUILD_A,
            user_id: MEMBER_TWO,
            source: SOURCE_MANUAL,
            moderator_id: MOD_ID,
            reason: "Unswept expired row",
            trigger_summary: None,
            case_id: None,
            duration_hours: 1,
        },
    )
    .await
    .unwrap();
    sqlx::query("UPDATE safety_flag_restrictions SET expires_at = $1 WHERE id = $2")
        .bind(&expired_iso)
        .bind(expired_unswept.id)
        .execute(&pool)
        .await
        .unwrap();

    let replacement = flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id: GUILD_A,
            user_id: MEMBER_TWO,
            source: SOURCE_MANUAL,
            moderator_id: MOD_ID,
            reason: "Replacement after unswept expiry",
            trigger_summary: None,
            case_id: None,
            duration_hours: 6,
        },
    )
    .await
    .expect("creating a new restriction after real-time expiry must not hit unique index conflict");
    assert_ne!(replacement.id, expired_unswept.id);
}

#[tokio::test]
async fn velocity_abuse_event_enforces_anonymous_reporter_privacy_in_api() {
    let pool = test_pool().await;
    let state = build_test_state(pool.clone(), GUILD_A, false);
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-vel-mod", MOD_ID, false, true, false).await;
    let app = build_router(state);

    flag_abuse::record_abuse_event(
        &pool,
        &NewFlagAbuseEvent {
            guild_id: GUILD_A,
            event_type: EVENT_CHANNEL_VELOCITY,
            channel_id: Some(CHANNEL_1),
            user_id: None,
            trigger_flag_id: None,
            window_count: 4,
            distinct_count: 3,
            threshold: 3,
            summary: "4 yellow flags from 3 distinct reporters in 10m.",
            auto_restricted: false,
        },
    )
    .await
    .unwrap();

    let (st, body) = send_json(
        &app,
        Method::GET,
        "/api/flags/abuse/events?event_type=channel_velocity_escalation",
        &mod_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["total_count"], 1);
    let ev = &body["events"][0];
    assert_eq!(ev["event_type"], EVENT_CHANNEL_VELOCITY);
    assert!(ev["user_id"].is_null());
    assert!(ev["user_name"].is_null());
    assert!(ev["user_avatar_url"].is_null());
    assert_eq!(ev["distinct_count"], 3);
}

#[tokio::test]
async fn gdpr_export_erasure_and_retention_compliance() {
    let pool = test_pool().await;
    let archive_secret = "flag-abuse-privacy-archive-hmac-secret-0123456789abcdef0123";

    // Seed an active restriction + a lifted restriction + abuse events for MEMBER_ID.
    let active_r = flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id: GUILD_A,
            user_id: MEMBER_ID,
            source: SOURCE_AUTO_FALSE_ALARM,
            moderator_id: MOD_ID,
            reason: "Temporarily paused after repeated false alarms.",
            trigger_summary: Some("INTERNAL-SENSITIVE-TRIGGER-DETAILS"),
            case_id: None,
            duration_hours: 24,
        },
    )
    .await
    .unwrap();
    let lifted_r = flag_abuse::create_restriction(
        &pool,
        &NewFlagRestriction {
            guild_id: GUILD_A,
            user_id: MEMBER_TWO,
            source: SOURCE_MANUAL,
            moderator_id: MOD_ID,
            reason: "Historical manual restriction",
            trigger_summary: Some("INTERNAL-HISTORICAL-TRIGGER"),
            case_id: None,
            duration_hours: 12,
        },
    )
    .await
    .unwrap();
    flag_abuse::lift_active_restriction(&pool, GUILD_A, MEMBER_TWO, ADMIN_ID, "Cleared early")
        .await
        .unwrap();

    let member_ev = flag_abuse::record_abuse_event(
        &pool,
        &NewFlagAbuseEvent {
            guild_id: GUILD_A,
            event_type: EVENT_MEMBER_BURST,
            channel_id: Some(CHANNEL_1),
            user_id: Some(MEMBER_ID),
            trigger_flag_id: None,
            window_count: 4,
            distinct_count: 2,
            threshold: 3,
            summary: "Burst details for MEMBER_ID",
            auto_restricted: false,
        },
    )
    .await
    .unwrap();

    // 1. GDPR Art. 15 Export: includes sanitized safety_flag_restrictions, excludes abuse events.
    let scope = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let exported = export_member_data_scoped(&pool, MEMBER_ID, &scope)
        .await
        .unwrap();
    assert!(
        !exported.sections.contains_key("safety_flag_abuse_events"),
        "internal abuse telemetry must not be exported in Art. 15"
    );
    let exported_restrictions = exported
        .sections
        .get("safety_flag_restrictions")
        .and_then(Value::as_array)
        .expect("safety_flag_restrictions section must exist");
    assert_eq!(exported_restrictions.len(), 1);
    let item = exported_restrictions[0].as_object().unwrap();
    assert_eq!(item.get("id").and_then(Value::as_i64), Some(active_r.id));
    assert!(!item.contains_key("moderator_id"));
    assert!(!item.contains_key("lifted_by"));
    assert!(!item.contains_key("trigger_summary"));

    // 2. GDPR Art. 17 Preview & Erasure for MEMBER_ID:
    //    - safety_flag_restrictions is exempt (retained for safety integrity)
    //    - safety_flag_abuse_events is anonymized (user_id = NULL, summary = '[redacted]')
    let preview = preview_member_erasure_scoped(&pool, MEMBER_ID, &scope)
        .await
        .unwrap();
    let res_preview = preview
        .steps
        .iter()
        .find(|t| t.category == "safety_flag_restrictions")
        .expect("preview must report safety_flag_restrictions");
    assert_eq!(res_preview.action, "exempt");
    assert_eq!(res_preview.row_count, 1);

    let ev_preview = preview
        .steps
        .iter()
        .find(|t| t.category == "safety_flag_abuse_events")
        .expect("preview must report safety_flag_abuse_events");
    assert_eq!(ev_preview.action, "anonymize");
    assert_eq!(ev_preview.row_count, 1);

    let (summary, _) = execute_member_erasure_scoped(&pool, MEMBER_ID, &scope)
        .await
        .unwrap();
    assert!(summary.steps.iter().any(|t| {
        t.category == "safety_flag_restrictions" && t.action == "exempt" && t.row_count == 1
    }));
    assert!(summary.steps.iter().any(|t| {
        t.category == "safety_flag_abuse_events" && t.action == "anonymize" && t.row_count == 1
    }));

    // Verify restriction still exists and is active, while abuse event is anonymized.
    assert!(
        flag_abuse::get_active_restriction(&pool, GUILD_A, MEMBER_ID)
            .await
            .unwrap()
            .is_some()
    );
    let (anon_uid, anon_summary): (Option<i64>, String) =
        sqlx::query_as("SELECT user_id, summary FROM safety_flag_abuse_events WHERE id = $1")
            .bind(member_ev.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(anon_uid, None);
    assert_eq!(anon_summary, "[redacted]");

    // 3. GDPR Art. 17 Staff Actor Erasure: scrubs moderator_id = 0 and lifted_by = NULL without deleting rows.
    execute_member_erasure_scoped(&pool, MOD_ID, &scope)
        .await
        .unwrap();
    execute_member_erasure_scoped(&pool, ADMIN_ID, &scope)
        .await
        .unwrap();
    let (scrubbed_mod, scrubbed_lifted_by): (i64, Option<i64>) = sqlx::query_as(
        "SELECT moderator_id, lifted_by FROM safety_flag_restrictions WHERE id = $1",
    )
    .bind(lifted_r.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(scrubbed_mod, 0);
    assert_eq!(scrubbed_lifted_by, None);

    // 4. Retention sweep: prunes abuse events older than max(retention_days, 90) and scrubs lifted_by > 365d.
    let old_ev = flag_abuse::record_abuse_event(
        &pool,
        &NewFlagAbuseEvent {
            guild_id: GUILD_A,
            event_type: EVENT_CHANNEL_VELOCITY,
            channel_id: Some(CHANNEL_1),
            user_id: None,
            trigger_flag_id: None,
            window_count: 3,
            distinct_count: 2,
            threshold: 3,
            summary: "Ancient velocity event",
            auto_restricted: false,
        },
    )
    .await
    .unwrap();
    let fresh_ev = flag_abuse::record_abuse_event(
        &pool,
        &NewFlagAbuseEvent {
            guild_id: GUILD_A,
            event_type: EVENT_CHANNEL_VELOCITY,
            channel_id: Some(CHANNEL_1),
            user_id: None,
            trigger_flag_id: None,
            window_count: 3,
            distinct_count: 2,
            threshold: 3,
            summary: "Fresh velocity event",
            auto_restricted: false,
        },
    )
    .await
    .unwrap();

    let very_old_iso = (Utc::now() - Duration::days(400))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE safety_flag_abuse_events SET created_at = $1 WHERE id = $2")
        .bind(&very_old_iso)
        .bind(old_ev.id)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query("UPDATE safety_flag_restrictions SET lifted_by = $1, lifted_at = $2 WHERE id = $3")
        .bind(ADMIN_ID as i64)
        .bind(&very_old_iso)
        .bind(lifted_r.id)
        .execute(&pool)
        .await
        .unwrap();

    let report = run_retention_cleanup(&pool, GUILD_A, archive_secret)
        .await
        .unwrap();
    assert_eq!(report.flag_abuse_events_pruned, 1);

    let old_exists: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM safety_flag_abuse_events WHERE id = $1")
            .bind(old_ev.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(old_exists.0, 0);

    let fresh_exists: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM safety_flag_abuse_events WHERE id = $1")
            .bind(fresh_ev.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(fresh_exists.0, 1);

    let (aged_lifted_by,): (Option<i64>,) =
        sqlx::query_as("SELECT lifted_by FROM safety_flag_restrictions WHERE id = $1")
            .bind(lifted_r.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        aged_lifted_by, None,
        "retention sweep must scrub lifted_by on lifted safety_flag_restrictions older than 365 days"
    );
}

#[tokio::test]
async fn flag_abuse_endpoints_and_workers_emit_unified_admin_audit_logs_and_backup_covers_0022_0023()
 {
    for table in [
        "safety_flag_settings",
        "safety_flag_restrictions",
        "safety_flag_abuse_events",
        "admin_audit_logs",
    ] {
        assert!(
            wlm_discord_bot::db::BACKUP_TABLES.contains(&table),
            "BACKUP_TABLES must include {table}"
        );
    }

    let pool = test_pool().await;
    let state = build_test_state(pool.clone(), GUILD_A, false);
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-audit-admin", ADMIN_ID, true, true, false).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-audit-mod", MOD_ID, false, true, false).await;
    let app = build_router(state.clone());

    // 1. PUT /api/flags/abuse/settings -> config.flag_abuse_settings_updated
    let (st, _) = send_json(
        &app,
        Method::PUT,
        "/api/flags/abuse/settings",
        &admin_cookie,
        Some(json!({
            "daily_flag_cap": 8,
            "velocity_escalation_enabled": true,
            "velocity_window_minutes": 10,
            "velocity_threshold": 3,
            "velocity_distinct_reporters_min": 2,
            "velocity_cooldown_minutes": 15,
            "repeat_pattern_enabled": true,
            "burst_window_minutes": 30,
            "burst_threshold": 3,
            "cross_channel_window_minutes": 60,
            "cross_channel_threshold": 3,
            "false_alarm_window_days": 14,
            "false_alarm_threshold": 2,
            "pattern_alert_cooldown_minutes": 60,
            "auto_restrict_enabled": true,
            "auto_restrict_false_alarm_threshold": 2,
            "auto_restrict_burst_threshold": 5,
            "auto_restrict_duration_hours": 12,
            "default_manual_restriction_hours": 24,
            "dm_on_restriction_change": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. POST /api/flags/abuse/restrictions -> moderation.flag_restriction_imposed (dashboard)
    let (st, created) = send_json(
        &app,
        Method::POST,
        "/api/flags/abuse/restrictions",
        &mod_cookie,
        Some(json!({
            "user_id": MEMBER_ID.to_string(),
            "duration_hours": 18,
            "reason": "Cross-feature audit log test restriction"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let restriction_id = created["restriction"]["id"].as_i64().unwrap();

    // 3. DELETE /api/flags/abuse/restrictions/{user_id} -> moderation.flag_restriction_lifted (dashboard)
    let (st, _) = send_json(
        &app,
        Method::DELETE,
        &format!("/api/flags/abuse/restrictions/{MEMBER_ID}"),
        &mod_cookie,
        Some(json!({ "reason": "Resolved after conversation" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Verify all 3 dashboard audit entries through GET /api/audit-log.
    let (st, settings_audit) = send_json(
        &app,
        Method::GET,
        "/api/audit-log?action=config.flag_abuse_settings_updated",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(settings_audit["total_count"], 1);
    let settings_entry = &settings_audit["entries"][0];
    assert_eq!(settings_entry["category"], "config");
    assert_eq!(
        settings_entry["action"],
        "config.flag_abuse_settings_updated"
    );
    assert_eq!(settings_entry["source"], "dashboard");
    assert_eq!(settings_entry["actor_id"], ADMIN_ID.to_string());
    assert_eq!(settings_entry["target_type"], "settings");
    assert_eq!(settings_entry["details"]["daily_flag_cap"], 8);

    let (st, imposed_audit) = send_json(
        &app,
        Method::GET,
        "/api/audit-log?action=moderation.flag_restriction_imposed&source=dashboard",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imposed_audit["total_count"], 1);
    let imposed_entry = &imposed_audit["entries"][0];
    assert_eq!(imposed_entry["category"], "moderation");
    assert_eq!(
        imposed_entry["action"],
        "moderation.flag_restriction_imposed"
    );
    assert_eq!(imposed_entry["source"], "dashboard");
    assert_eq!(imposed_entry["actor_id"], MOD_ID.to_string());
    assert_eq!(imposed_entry["target_type"], "member");
    assert_eq!(imposed_entry["target_user_id"], MEMBER_ID.to_string());
    assert_eq!(imposed_entry["details"]["restriction_id"], restriction_id);
    assert_eq!(imposed_entry["details"]["duration_hours"], 18);
    assert_eq!(imposed_entry["details"]["automatic"], false);

    let (st, lifted_audit) = send_json(
        &app,
        Method::GET,
        "/api/audit-log?action=moderation.flag_restriction_lifted&source=dashboard",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lifted_audit["total_count"], 1);
    let lifted_entry = &lifted_audit["entries"][0];
    assert_eq!(lifted_entry["category"], "moderation");
    assert_eq!(lifted_entry["action"], "moderation.flag_restriction_lifted");
    assert_eq!(lifted_entry["source"], "dashboard");
    assert_eq!(lifted_entry["actor_id"], MOD_ID.to_string());
    assert_eq!(lifted_entry["target_type"], "member");
    assert_eq!(lifted_entry["target_user_id"], MEMBER_ID.to_string());
    assert_eq!(lifted_entry["details"]["restriction_id"], restriction_id);
    assert_eq!(lifted_entry["details"]["automatic"], false);

    // 4. Trigger system auto-restriction via 2 false alarms on MEMBER_TWO -> system audit entry.
    for i in 1..=2 {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            CHANNEL_1,
            MEMBER_TWO,
            &format!("false alarm trigger #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        let (st, _) = send_json(
            &app,
            Method::POST,
            &format!("/api/flags/{fid}/resolve"),
            &mod_cookie,
            Some(json!({ "outcome": "false_alarm" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let auto_row = flag_abuse::get_active_restriction(&pool, GUILD_A, MEMBER_TWO)
        .await
        .unwrap()
        .expect("auto-restriction should be active for MEMBER_TWO");

    let (st, auto_imposed_audit) = send_json(
        &app,
        Method::GET,
        "/api/audit-log?action=moderation.flag_restriction_imposed&source=system",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(auto_imposed_audit["total_count"], 1);
    let auto_entry = &auto_imposed_audit["entries"][0];
    assert_eq!(auto_entry["category"], "moderation");
    assert_eq!(auto_entry["source"], "system");
    assert!(auto_entry["actor_id"].is_null());
    assert_eq!(auto_entry["actor_name"], "System");
    assert_eq!(auto_entry["target_type"], "member");
    assert_eq!(auto_entry["target_user_id"], MEMBER_TWO.to_string());
    assert_eq!(auto_entry["details"]["restriction_id"], auto_row.id);
    assert_eq!(auto_entry["details"]["automatic"], true);
    assert_eq!(auto_entry["details"]["source"], SOURCE_AUTO_FALSE_ALARM);

    // 5. Backdate expiry and run sweep_expired_restrictions_for_guild -> system expiry audit entry.
    let past_iso = (Utc::now() - Duration::minutes(10))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE safety_flag_restrictions SET expires_at = $1 WHERE id = $2")
        .bind(&past_iso)
        .bind(auto_row.id)
        .execute(&pool)
        .await
        .unwrap();

    let swept = sweep_expired_restrictions_for_guild(&state, GUILD_A)
        .await
        .unwrap();
    assert_eq!(swept.len(), 1);

    let (st, expired_audit) = send_json(
        &app,
        Method::GET,
        "/api/audit-log?action=moderation.flag_restriction_expired&source=system",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(expired_audit["total_count"], 1);
    let expired_entry = &expired_audit["entries"][0];
    assert_eq!(expired_entry["category"], "moderation");
    assert_eq!(expired_entry["source"], "system");
    assert!(expired_entry["actor_id"].is_null());
    assert_eq!(expired_entry["actor_name"], "System");
    assert_eq!(expired_entry["target_type"], "member");
    assert_eq!(expired_entry["target_user_id"], MEMBER_TWO.to_string());
    assert_eq!(expired_entry["details"]["restriction_id"], auto_row.id);
    assert_eq!(expired_entry["details"]["automatic"], true);
}

#[tokio::test]
async fn flag_abuse_endpoints_enforce_unauthenticated_401_csrf_403_and_shared_router_cross_guild_403()
 {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Flag Guild A", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Flag Guild B", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert("ALLOWED_GUILD_IDS".into(), format!("{GUILD_A},{GUILD_B}"));
    env.insert(
        "SESSION_SECRET".into(),
        "flag-abuse-shared-router-session-secret-0123456789abcdef".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let admin_a =
        create_signed_session_cookie(&state, "sess-shared-admin-a", ADMIN_ID, true, true, false)
            .await;
    let hashed = db::sessions::hash_session_token("sess-shared-admin-a");
    db::sessions::upsert_session_guild_access(&pool, &hashed, GUILD_A, true, true, false, true)
        .await
        .unwrap();
    let app = build_router(state);

    let sample_settings = json!({
        "daily_flag_cap": 6,
        "velocity_escalation_enabled": true,
        "velocity_window_minutes": 10,
        "velocity_threshold": 3,
        "velocity_distinct_reporters_min": 2,
        "velocity_cooldown_minutes": 15,
        "repeat_pattern_enabled": true,
        "burst_window_minutes": 30,
        "burst_threshold": 3,
        "cross_channel_window_minutes": 60,
        "cross_channel_threshold": 3,
        "false_alarm_window_days": 14,
        "false_alarm_threshold": 3,
        "pattern_alert_cooldown_minutes": 60,
        "auto_restrict_enabled": true,
        "auto_restrict_false_alarm_threshold": 5,
        "auto_restrict_burst_threshold": 5,
        "auto_restrict_duration_hours": 24,
        "default_manual_restriction_hours": 24,
        "dm_on_restriction_change": false
    });
    let sample_restriction = json!({
        "user_id": MEMBER_ID.to_string(),
        "duration_hours": 12,
        "reason": "Testing auth & CSRF rejection",
        "dm_user": false
    });

    // 1. Unauthenticated requests -> 401 on every flag abuse endpoint.
    for (method, uri, body) in [
        (Method::GET, "/api/flags/abuse/settings".to_string(), None),
        (
            Method::PUT,
            "/api/flags/abuse/settings".to_string(),
            Some(sample_settings.clone()),
        ),
        (
            Method::GET,
            "/api/flags/abuse/restrictions".to_string(),
            None,
        ),
        (
            Method::POST,
            "/api/flags/abuse/restrictions".to_string(),
            Some(sample_restriction.clone()),
        ),
        (
            Method::DELETE,
            format!("/api/flags/abuse/restrictions/{MEMBER_ID}"),
            None,
        ),
        (Method::GET, "/api/flags/abuse/events".to_string(), None),
    ] {
        let (st, _) = send_req(&app, method, &uri, None, true, body).await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "expected 401 unauthenticated for {uri}"
        );
    }

    // 2. Missing CSRF header -> 403 on all mutating flag abuse endpoints.
    for (method, uri, body) in [
        (
            Method::PUT,
            "/api/flags/abuse/settings".to_string(),
            Some(sample_settings.clone()),
        ),
        (
            Method::POST,
            "/api/flags/abuse/restrictions".to_string(),
            Some(sample_restriction.clone()),
        ),
        (
            Method::DELETE,
            format!("/api/flags/abuse/restrictions/{MEMBER_ID}"),
            None,
        ),
    ] {
        let (st, _) = send_req(&app, method, &uri, Some(&admin_a), false, body).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 missing-CSRF for {uri}"
        );
    }

    // 3. Shared multi-guild router: Guild-A-only admin receives 403 on /api/guilds/{GUILD_B}/flags/abuse/*.
    for (method, uri, body) in [
        (
            Method::GET,
            format!("/api/guilds/{GUILD_B}/flags/abuse/settings"),
            None,
        ),
        (
            Method::PUT,
            format!("/api/guilds/{GUILD_B}/flags/abuse/settings"),
            Some(sample_settings),
        ),
        (
            Method::GET,
            format!("/api/guilds/{GUILD_B}/flags/abuse/restrictions"),
            None,
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_B}/flags/abuse/restrictions"),
            Some(sample_restriction),
        ),
        (
            Method::DELETE,
            format!("/api/guilds/{GUILD_B}/flags/abuse/restrictions/{MEMBER_ID}"),
            None,
        ),
        (
            Method::GET,
            format!("/api/guilds/{GUILD_B}/flags/abuse/events"),
            None,
        ),
    ] {
        let (st, _) = send_req(&app, method, &uri, Some(&admin_a), true, body).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "Guild-A admin must get 403 on shared-router cross-guild {uri}"
        );
    }
}

#[tokio::test]
async fn flag_abuse_db_backed_velocity_burst_and_cross_channel_pipelines_end_to_end() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Pipeline Guild A", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 777_000_000_000_000_900;
    let owner_uid: u64 = 777_000_000_000_000_901;
    let role_bot_top: u64 = 777_000_000_000_050_001;
    let alert_ch: u64 = 777_000_000_000_100_099;
    let ch_2: u64 = 777_000_000_000_100_002;
    let ch_3: u64 = 777_000_000_000_100_003;
    let ch_4: u64 = 777_000_000_000_100_004;
    let ch_5: u64 = 777_000_000_000_100_005;
    let member_three: u64 = 777_000_000_000_200_003;
    let member_burst: u64 = 777_000_000_000_200_004;
    let member_cross: u64 = 777_000_000_000_200_005;

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: GUILD_A,
            name: "Pipeline Guild A".to_string(),
            owner_id: owner_uid,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    GUILD_A,
                    GUILD_A,
                    "@everyone",
                    0,
                    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    GUILD_A,
                    role_bot_top,
                    "WLM Bot",
                    50,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(GUILD_A, bot_uid, "wlm-test-bot", &[role_bot_top]),
                mock_discord_member(GUILD_A, MEMBER_ID, "reporter-1", &[]),
                mock_discord_member(GUILD_A, MEMBER_TWO, "reporter-2", &[]),
                mock_discord_member(GUILD_A, member_three, "reporter-3", &[]),
                mock_discord_member(GUILD_A, member_burst, "burst-user", &[]),
                mock_discord_member(GUILD_A, member_cross, "cross-user", &[]),
            ],
            channels: vec![
                mock_discord_channel(
                    GUILD_A,
                    CHANNEL_1,
                    ChannelType::Text,
                    "general",
                    None,
                    0,
                    vec![],
                ),
                mock_discord_channel(
                    GUILD_A,
                    ch_2,
                    ChannelType::Text,
                    "chat-two",
                    None,
                    1,
                    vec![],
                ),
                mock_discord_channel(
                    GUILD_A,
                    ch_3,
                    ChannelType::Text,
                    "chat-three",
                    None,
                    2,
                    vec![],
                ),
                mock_discord_channel(
                    GUILD_A,
                    ch_4,
                    ChannelType::Text,
                    "chat-four",
                    None,
                    3,
                    vec![],
                ),
                mock_discord_channel(
                    GUILD_A,
                    ch_5,
                    ChannelType::Text,
                    "chat-five",
                    None,
                    4,
                    vec![],
                ),
                mock_discord_channel(
                    GUILD_A,
                    alert_ch,
                    ChannelType::Text,
                    "flag-alerts",
                    None,
                    5,
                    vec![],
                ),
            ],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), alert_ch.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "flag-abuse-pipeline-session-secret-0123456789abcdef".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;
    let handle = mock.handle();
    let gid = GuildId::new(GUILD_A);

    // 1. Velocity auto-escalation pipeline: 1 persisted Yellow flag + 2 dedup-blocked attempts
    //    from distinct reporters crosses default threshold (3 flags, >=2 distinct reporters).
    mock.clear_requests();
    let f1 = warnings::add_channel_warning(
        &pool,
        GUILD_A,
        CHANNEL_1,
        MEMBER_ID,
        "First yellow flag",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    on_channel_flag_persisted(
        &handle.http,
        &handle.cache,
        &state,
        gid,
        ChannelId::new(CHANNEL_1).widen(),
        MEMBER_ID,
        FlagType::Yellow,
        Some(f1),
        false,
    )
    .await;
    let (vel_before, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_CHANNEL_VELOCITY), 10, 0)
            .await
            .unwrap();
    assert!(vel_before.is_empty());

    on_dedup_blocked_yellow_attempt(
        &handle.http,
        &handle.cache,
        &state,
        gid,
        ChannelId::new(CHANNEL_1).widen(),
        MEMBER_TWO,
    )
    .await;
    let (vel_at_2, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_CHANNEL_VELOCITY), 10, 0)
            .await
            .unwrap();
    assert!(vel_at_2.is_empty());

    on_dedup_blocked_yellow_attempt(
        &handle.http,
        &handle.cache,
        &state,
        gid,
        ChannelId::new(CHANNEL_1).widen(),
        member_three,
    )
    .await;
    let (vel_after, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_CHANNEL_VELOCITY), 10, 0)
            .await
            .unwrap();
    assert_eq!(vel_after.len(), 1);
    assert_eq!(
        vel_after[0].user_id, None,
        "velocity event must remain anonymous"
    );
    assert_eq!(vel_after[0].window_count, 3);
    assert_eq!(vel_after[0].distinct_count, 3);
    assert_eq!(vel_after[0].alert_channel_id, Some(alert_ch as i64));
    assert!(vel_after[0].alert_message_id.is_some());

    let vel_reqs = mock.recorded_requests();
    assert!(
        vel_reqs
            .iter()
            .any(|r| r.method == "POST"
                && r.path == format!("/api/v10/channels/{CHANNEL_1}/messages")),
        "velocity escalation must post anonymous Red pause card in flagged channel"
    );
    assert!(
        vel_reqs
            .iter()
            .any(|r| r.method == "POST"
                && r.path == format!("/api/v10/channels/{alert_ch}/messages")),
        "velocity escalation must post staff alert card in flag alert channel"
    );

    // Additional dedup attempt inside velocity cooldown must not duplicate escalation.
    on_dedup_blocked_yellow_attempt(
        &handle.http,
        &handle.cache,
        &state,
        gid,
        ChannelId::new(CHANNEL_1).widen(),
        member_burst,
    )
    .await;
    let (vel_cooldown, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_CHANNEL_VELOCITY), 10, 0)
            .await
            .unwrap();
    assert_eq!(vel_cooldown.len(), 1);

    // 2. Burst detection + burst auto-restriction pipeline (3 -> alert, 5 -> auto-restrict).
    mock.clear_requests();
    for i in 1..=3 {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            ch_2,
            member_burst,
            &format!("Burst flag #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        on_channel_flag_persisted(
            &handle.http,
            &handle.cache,
            &state,
            gid,
            ChannelId::new(ch_2).widen(),
            member_burst,
            FlagType::Yellow,
            Some(fid),
            false,
        )
        .await;
    }
    let (burst_at_3, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_MEMBER_BURST), 10, 0)
            .await
            .unwrap();
    assert_eq!(burst_at_3.len(), 1);
    assert_eq!(burst_at_3[0].user_id, Some(member_burst as i64));
    assert!(!burst_at_3[0].auto_restricted);
    assert_eq!(burst_at_3[0].window_count, 3);
    assert!(
        flag_abuse::get_active_restriction(&pool, GUILD_A, member_burst)
            .await
            .unwrap()
            .is_none()
    );

    for i in 4..=5 {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            ch_2,
            member_burst,
            &format!("Burst flag #{i}"),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        on_channel_flag_persisted(
            &handle.http,
            &handle.cache,
            &state,
            gid,
            ChannelId::new(ch_2).widen(),
            member_burst,
            FlagType::Yellow,
            Some(fid),
            false,
        )
        .await;
    }
    let burst_restriction = flag_abuse::get_active_restriction(&pool, GUILD_A, member_burst)
        .await
        .unwrap()
        .expect("5 burst flags must automatically restrict member");
    assert_eq!(burst_restriction.source, SOURCE_AUTO_BURST);
    assert!(
        check_active_restriction_for_member(&state, GUILD_A, member_burst)
            .await
            .is_err()
    );
    let burst_audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'moderation.flag_restriction_imposed' AND target_user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(member_burst as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(burst_audit_count, 1);

    // 3. Cross-channel spread detection pipeline (3 distinct channels in window).
    mock.clear_requests();
    for (idx, cid) in [ch_3, ch_4, ch_5].into_iter().enumerate() {
        let fid = warnings::add_channel_warning(
            &pool,
            GUILD_A,
            cid,
            member_cross,
            &format!("Cross-channel flag #{}", idx + 1),
            FlagType::Yellow,
        )
        .await
        .unwrap();
        on_channel_flag_persisted(
            &handle.http,
            &handle.cache,
            &state,
            gid,
            ChannelId::new(cid).widen(),
            member_cross,
            FlagType::Yellow,
            Some(fid),
            false,
        )
        .await;
    }
    let (cross_events, _) =
        flag_abuse::list_abuse_events(&pool, GUILD_A, Some(EVENT_MEMBER_CROSS_CHANNEL), 10, 0)
            .await
            .unwrap();
    assert_eq!(cross_events.len(), 1);
    assert_eq!(cross_events[0].user_id, Some(member_cross as i64));
    assert_eq!(cross_events[0].distinct_count, 3);
    assert_eq!(cross_events[0].window_count, 3);
    assert!(!cross_events[0].auto_restricted);
    assert!(cross_events[0].alert_message_id.is_some());
    assert!(
        mock.recorded_requests()
            .iter()
            .any(|r| r.method == "POST"
                && r.path == format!("/api/v10/channels/{alert_ch}/messages")),
        "cross-channel pattern alert must post staff card"
    );
}
