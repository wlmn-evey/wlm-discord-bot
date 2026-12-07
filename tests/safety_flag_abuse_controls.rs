mod common;

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::flag_abuse::{
    check_active_restriction_for_member, sweep_expired_restrictions_for_guild,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db::flag_abuse::{
    self, EVENT_CHANNEL_VELOCITY, EVENT_MEMBER_BURST, EVENT_MEMBER_FALSE_ALARM, NewFlagAbuseEvent,
    NewFlagRestriction, SOURCE_AUTO_FALSE_ALARM, SOURCE_MANUAL,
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

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req_builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::COOKIE, cookie)
        .header("x-requested-with", "fetch");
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

#[tokio::test]
async fn migration_0022_backfills_legacy_resolution_outcomes_and_enforces_velocity_check() {
    let pool = test_pool().await;

    // Seed legacy resolved warnings with NULL resolution_outcome and run the migration backfill query.
    let id_false = warnings::add_channel_warning(
        &pool,
        GUILD_A,
        CHANNEL_1,
        MEMBER_ID,
        "legacy false alarm",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let id_escalated = warnings::add_channel_warning(
        &pool,
        GUILD_A,
        CHANNEL_1,
        MEMBER_ID,
        "legacy escalated",
        FlagType::Red,
    )
    .await
    .unwrap();
    let id_addressed = warnings::add_channel_warning(
        &pool,
        GUILD_A,
        CHANNEL_1,
        MEMBER_ID,
        "legacy addressed",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let id_plain = warnings::add_channel_warning(
        &pool,
        GUILD_A,
        CHANNEL_1,
        MEMBER_ID,
        "legacy plain",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    for (id, note) in [
        (id_false, "[False Alarm] No issue found"),
        (id_escalated, "[Escalated] Handed to admins"),
        (id_addressed, "[Addressed] Calmed chat down"),
        (id_plain, "Resolved without tag"),
    ] {
        sqlx::query(
            "UPDATE warnings SET is_active = FALSE, resolution_note = $1, resolution_outcome = NULL WHERE id = $2",
        )
        .bind(note)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    }

    // Apply the exact backfill logic from migrations/0022_safety_flag_abuse_controls.sql.
    sqlx::query(
        r#"
        UPDATE warnings
        SET resolution_outcome = CASE
            WHEN resolution_note LIKE '[False Alarm]%' THEN 'false_alarm'
            WHEN resolution_note LIKE '[Escalated]%' THEN 'escalated'
            WHEN resolution_note LIKE '[Addressed]%' THEN 'addressed'
            ELSE NULL
        END
        WHERE resolution_outcome IS NULL
          AND resolution_note IS NOT NULL
        "#,
    )
    .execute(&pool)
    .await
    .unwrap();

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

    // Fail-closed runtime eligibility check blocks member with /ask-a-mod open and hides trigger_summary.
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
