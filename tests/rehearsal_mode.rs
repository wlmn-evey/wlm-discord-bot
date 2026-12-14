mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::channel::{ChannelType, PermissionOverwrite, PermissionOverwriteType};
use serenity::model::id::RoleId;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::api::auth::RECOMMENDED_BOT_PERMISSIONS_FLAGS;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::privacy::{
    PrivacyScope, execute_member_erasure_scoped, export_member_data_scoped,
    preview_member_erasure_scoped,
};
use wlm_discord_bot::db::rehearsal::NewShadowEvent;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_member_session_cookie,
    create_signed_session_cookie, mock_discord_channel, mock_discord_member, mock_discord_role,
    test_pool,
};

const GUILD_A: u64 = 1_510_000_000_000_000_001;
const GUILD_B: u64 = 1_510_000_000_000_000_002;
const ADMIN_UID: u64 = 1_510_000_000_000_000_901;
const MOD_UID: u64 = 1_510_000_000_000_000_902;
const MEMBER_UID: u64 = 1_510_000_000_000_000_903;

#[tokio::test]
async fn failed_guild_config_read_keeps_live_actions_paused() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://localhost/rehearsal_test")
        .unwrap();
    pool.close().await;
    let state = AppState::new(
        pool,
        AppConfig::from_map(&HashMap::new()),
        vec![],
        CancellationToken::new(),
    );
    assert!(state.guild_config(GUILD_A).await.rehearsal_mode);
}

async fn create_admin_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    guild_id: u64,
) -> String {
    let cookie = create_signed_session_cookie(state, session_id, user_id, true, true, true).await;
    let hashed = db::sessions::hash_session_token(session_id);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn create_mod_only_cookie(
    state: &AppState,
    session_id: &str,
    user_id: u64,
    guild_id: u64,
) -> String {
    let cookie = create_signed_session_cookie(state, session_id, user_id, false, true, false).await;
    let hashed = db::sessions::hash_session_token(session_id);
    db::sessions::upsert_session_guild_access(
        &state.pool,
        &hashed,
        guild_id,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();
    cookie
}

async fn send_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    guild_id: Option<u64>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if let Some(gid) = guild_id {
        builder = builder.header("x-wlm-guild-id", gid.to_string());
    }
    let req = if let Some(payload) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, json)
}

async fn reviewed_payload(
    router: &axum::Router,
    cookie: &str,
    gid: u64,
    mut payload: Value,
) -> Value {
    let (status, plan) = send_json(
        router,
        Method::GET,
        "/api/rehearsal/status",
        Some(cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert!(plan["review_version"].is_string());
    payload["review_version"] = plan["review_version"].clone();
    payload["acknowledge_sweep_warnings"] = json!(true);
    payload
}

async fn review_and_apply(
    router: &axum::Router,
    cookie: &str,
    gid: u64,
    payload: Value,
) -> (StatusCode, Value) {
    let reviewed = reviewed_payload(router, cookie, gid, payload).await;
    send_json(
        router,
        Method::POST,
        "/api/rehearsal/go-live",
        Some(cookie),
        Some(gid),
        Some(reviewed),
    )
    .await
}

fn mock_member_with_joined(
    guild_id: u64,
    user_id: u64,
    name: &str,
    roles: &[u64],
    joined_days_ago: i64,
) -> serenity::model::guild::Member {
    let mut m = mock_discord_member(guild_id, user_id, name, roles);
    m.nick = name.parse().ok();
    let ts = Utc::now() - Duration::days(joined_days_ago);
    m.joined_at = serenity::model::Timestamp::from_unix_timestamp(ts.timestamp()).ok();
    m
}

#[tokio::test]
async fn backup_tables_retention_and_gdpr_erasure_export_cover_rehearsal_tables() {
    assert!(db::BACKUP_TABLES.contains(&"rehearsal_staged_actions"));
    assert!(db::BACKUP_TABLES.contains(&"rehearsal_shadow_events"));

    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Guild Alpha", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Guild Beta", None, true)
        .await
        .unwrap();

    // Seed shadow events for MEMBER_UID in Guild A and Guild B (including blocked_reason for #20).
    let ev_a = db::rehearsal::record_shadow_event(
        &pool,
        &NewShadowEvent {
            guild_id: GUILD_A,
            event_type: "member_join",
            severity: "action",
            actor_user_id: Some(MEMBER_UID),
            actor_username: Some("jordan_member"),
            channel_id: Some(1_520_000_000_000_000_001),
            summary: "Would place jordan_member in #waiting-room",
            planned_actions: json!([{ "kind": "role_add", "role": "@Waiting" }]),
            blocked_reason: Some("Paused by rehearsal safety guard for jordan_member"),
        },
    )
    .await
    .unwrap();
    assert!(ev_a > 0);

    let _ev_b = db::rehearsal::record_shadow_event(
        &pool,
        &NewShadowEvent {
            guild_id: GUILD_B,
            event_type: "nickname_update",
            severity: "info",
            actor_user_id: Some(MEMBER_UID),
            actor_username: Some("jordan_member"),
            channel_id: None,
            summary: "Guild B observation event",
            planned_actions: json!([]),
            blocked_reason: Some("Guild B blocked reason"),
        },
    )
    .await
    .unwrap();

    // Seed staged actions authored by MEMBER_UID in both Guild A and Guild B to verify scoped export & erasure.
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: "stg_gdpr_creator",
            guild_id: GUILD_A,
            action_type: "create_role",
            purpose: "approval_unapproved",
            setting_key: Some("approval_unapproved_role_id"),
            display_name: "Waiting",
            payload: &json!({ "name": "Waiting" }),
            preview_summary: "Create role @Waiting",
            permission_summary: &["Zero elevated permissions".to_string()],
            created_by: Some(&MEMBER_UID.to_string()),
        },
        true,
    )
    .await
    .unwrap();
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: "stg_gdpr_creator_b",
            guild_id: GUILD_B,
            action_type: "create_role",
            purpose: "approval_unapproved",
            setting_key: Some("approval_unapproved_role_id"),
            display_name: "Guild B Waiting",
            payload: &json!({ "name": "Guild B Waiting" }),
            preview_summary: "Create role @Guild B Waiting",
            permission_summary: &["Zero elevated permissions".to_string()],
            created_by: Some(&MEMBER_UID.to_string()),
        },
        true,
    )
    .await
    .unwrap();

    // Insert an old (>14 days) event directly and verify retention pruning deletes it.
    let old_ts = (Utc::now() - Duration::days(20))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query(
        r#"
        INSERT INTO rehearsal_shadow_events
            (guild_id, event_type, severity, summary, planned_actions_json, created_at)
        VALUES ($1, 'member_join', 'info', 'Ancient shadow event', '[]', $2)
        "#,
    )
    .bind(GUILD_A as i64)
    .bind(&old_ts)
    .execute(&pool)
    .await
    .unwrap();

    let cleanup = db::privacy::run_retention_cleanup(&pool, GUILD_A, None)
        .await
        .unwrap();
    assert_eq!(
        cleanup.rehearsal_events_pruned, 1,
        "the daily sweep must trim an idle guild"
    );

    // GDPR Export (scoped to Guild A) includes Guild A's shadow event & staged action and excludes Guild B's.
    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let export = export_member_data_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    let exported_shadow = export.sections["rehearsal_shadow_events"]
        .as_array()
        .expect("rehearsal_shadow_events export section");
    assert_eq!(exported_shadow.len(), 1);
    assert_eq!(exported_shadow[0]["guild_id"], GUILD_A.to_string());
    assert_eq!(exported_shadow[0]["actor_username"], "jordan_member");

    let exported_staged = export.sections["rehearsal_staged_actions"]
        .as_array()
        .expect("rehearsal_staged_actions export section");
    assert_eq!(exported_staged.len(), 1);
    assert_eq!(exported_staged[0]["id"], "stg_gdpr_creator");
    assert_eq!(exported_staged[0]["guild_id"], GUILD_A.to_string());
    assert_eq!(exported_staged[0]["display_name"], "Waiting");

    // GDPR Erasure preview & execution (scoped to Guild A) scrubs actor_user_id/actor_username/summary/blocked_reason
    // in Guild A while leaving Guild B untouched.
    let preview = preview_member_erasure_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    let shadow_preview_step = preview
        .steps
        .iter()
        .find(|s| s.category == "rehearsal_shadow_events")
        .expect("rehearsal_shadow_events preview step");
    assert_eq!(shadow_preview_step.row_count, 1);

    let (summary, _) = execute_member_erasure_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    let shadow_exec_step = summary
        .steps
        .iter()
        .find(|s| s.category == "rehearsal_shadow_events")
        .expect("rehearsal_shadow_events exec step");
    assert_eq!(shadow_exec_step.row_count, 1);

    // Verify Guild A row is scrubbed (actor_user_id IS NULL, actor_username='[erased]', summary='[redacted]', blocked_reason IS NULL)
    let (a_rows, a_total) = db::rehearsal::list_shadow_events(
        &pool,
        GUILD_A,
        &db::rehearsal::ShadowEventFilter {
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(a_total, 1);
    assert!(a_rows[0].actor_user_id.is_none());
    assert_eq!(a_rows[0].actor_username.as_deref(), Some("[erased]"));
    assert_eq!(a_rows[0].summary, "[redacted]");
    assert_eq!(a_rows[0].planned_actions_json, "[]");
    assert!(
        a_rows[0].blocked_reason.is_none(),
        "blocked_reason must be NULL after GDPR erasure"
    );

    // Verify staged action's created_by in Guild A was scrubbed too (while Guild B stays intact).
    let stg = db::rehearsal::get_staged_action(&pool, GUILD_A, "stg_gdpr_creator")
        .await
        .unwrap()
        .unwrap();
    assert!(stg.created_by.is_none());
    let stg_b = db::rehearsal::get_staged_action(&pool, GUILD_B, "stg_gdpr_creator_b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stg_b.created_by.as_deref(),
        Some(MEMBER_UID.to_string().as_str())
    );

    // Verify post-erasure Guild A export no longer contains erased shadow event or staged action.
    let post_export = export_member_data_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    assert!(
        post_export.sections["rehearsal_shadow_events"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        post_export.sections["rehearsal_staged_actions"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Verify Guild B shadow event is still intact (strict tenant isolation).
    let (b_rows, _) = db::rehearsal::list_shadow_events(
        &pool,
        GUILD_B,
        &db::rehearsal::ShadowEventFilter {
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(b_rows[0].actor_user_id, Some(MEMBER_UID as i64));
    assert_eq!(b_rows[0].actor_username.as_deref(), Some("jordan_member"));
    assert_eq!(
        b_rows[0].blocked_reason.as_deref(),
        Some("Guild B blocked reason")
    );
}

#[tokio::test]
async fn rehearsal_mode_rbac_toggle_propagation_config_staged_placeholders_and_shadow_log() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Cedar Community", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("DISCORD_CLIENT_ID".into(), "123456789012345678".into());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let admin_cookie = create_admin_cookie(&state, "sess-reh-admin", ADMIN_UID, GUILD_A).await;
    let mod_cookie = create_mod_only_cookie(&state, "sess-reh-mod", MOD_UID, GUILD_A).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-reh-member", MEMBER_UID, true).await;
    let router = api::build_router(state.clone());

    // 1. RBAC: Moderator and Member sessions are rejected with 403 on rehearsal endpoints.
    for cookie in [&mod_cookie, &member_cookie] {
        let (st, _) = send_json(
            &router,
            Method::GET,
            "/api/rehearsal/status",
            Some(cookie),
            Some(GUILD_A),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }

    // 2. Enable Rehearsal Mode via guild-scoped route `/api/guilds/{guild_id}/rehearsal/mode`.
    let previous_config = state.guild_config(GUILD_A).await;
    assert!(!previous_config.rehearsal_mode);
    let (st_on, on_body) = send_json(
        &router,
        Method::PUT,
        &format!("/api/guilds/{GUILD_A}/rehearsal/mode"),
        Some(&admin_cookie),
        None,
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(st_on, StatusCode::OK, "body={on_body}");
    assert_eq!(on_body["ok"], true);
    assert_eq!(on_body["rehearsal_mode"], true);
    assert!(on_body["rehearsal_started_at"].as_str().is_some());
    assert!(on_body["warning"].is_null());

    // Another instance may still have the old value cached after rehearsal starts.
    state
        .guild_config_cache
        .insert(GUILD_A, (std::time::Instant::now(), previous_config));
    for action in ["kick", "ban"] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            &format!("/api/members/{MEMBER_UID}/{action}"),
            Some(&admin_cookie),
            Some(GUILD_A),
            Some(json!({"reason":"test", "dm_user":true})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(body["code"], "live_member_actions_paused");
    }
    for (path, payload) in [
        (format!("/api/members/{MEMBER_UID}/approve"), json!({})),
        (
            format!("/api/welcome-wagon/graduate/{MEMBER_UID}"),
            json!({}),
        ),
        (
            format!("/api/welcome-wagon/ungraduate/{MEMBER_UID}"),
            json!({}),
        ),
        (
            "/api/welcome-wagon/graduate/batch".into(),
            json!({"user_ids":[MEMBER_UID.to_string()]}),
        ),
        (
            "/api/onboarding/grandfather".into(),
            json!({"mode":"grant_member_role"}),
        ),
    ] {
        let (status, body) = send_json(
            &router,
            Method::POST,
            &path,
            Some(&admin_cookie),
            Some(GUILD_A),
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {body}");
        assert_eq!(body["code"], "live_member_actions_paused");
    }
    state.invalidate_guild_config(GUILD_A);

    // 3. Verify propagation on GET /api/auth/guilds, GET /api/guild/metadata, GET /api/config, and GET /api/onboarding/discovery.
    let (st_guilds, guilds_body) = send_json(
        &router,
        Method::GET,
        "/api/auth/guilds",
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_guilds, StatusCode::OK);
    let connected = guilds_body["connected_guilds"].as_array().unwrap();
    let guild_a_id = GUILD_A.to_string();
    let g_entry = connected
        .iter()
        .find(|g| g["guild_id"].as_str() == Some(guild_a_id.as_str()))
        .expect("connected guild entry");
    assert_eq!(g_entry["rehearsal_mode"], true);
    assert!(g_entry["rehearsal_started_at"].as_str().is_some());

    let (st_cfg, cfg_body) = send_json(
        &router,
        Method::GET,
        "/api/config",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);
    assert_eq!(cfg_body["rehearsal_mode"], true);
    assert!(cfg_body["rehearsal_started_at"].as_str().is_some());

    let (st_disc, disc_body) = send_json(
        &router,
        Method::GET,
        "/api/onboarding/discovery",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK);
    assert_eq!(disc_body["rehearsal_mode"], true);

    // 4. Stage a channel and verify PUT /api/config gracefully preserves `staged:<id>` placeholders!
    let (st_stg, stg_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(GUILD_A),
        Some(json!({
            "action_type": "create_channel",
            "purpose": "waiting_room",
            "payload": {
                "name": "waiting-room",
                "kind": "text",
                "privacy_preset": "waiting_room_gated"
            }
        })),
    )
    .await;
    assert_eq!(st_stg, StatusCode::CREATED, "body={stg_body}");
    let syn_id = stg_body["staged_action"]["synthetic_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(syn_id.starts_with("staged:"));
    assert_eq!(stg_body["channel"]["id"], syn_id);
    assert_eq!(stg_body["channel"]["is_staged"], true);

    let (st_meta, meta_body) = send_json(
        &router,
        Method::GET,
        "/api/guild/metadata",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK);
    assert_eq!(meta_body["rehearsal_mode"], true);
    assert_eq!(meta_body["staged_actions"].as_array().unwrap().len(), 1);

    let (st_put_cfg, put_cfg_body) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(GUILD_A),
        Some(json!({
            "approval_waiting_room_channel_id": syn_id,
            "flag_moderator_role_ids": ["staged:stg_fake_role"],
            "organization_name": "Cedar Rehearsal Guild"
        })),
    )
    .await;
    assert_eq!(st_put_cfg, StatusCode::OK, "body={put_cfg_body}");
    assert_eq!(put_cfg_body["organization_name"], "Cedar Rehearsal Guild");

    // 5. Shadow Log filtering, pagination, status summary, and clear.
    for (et, sev, sum) in [
        (
            "member_join",
            "action",
            "Alex joined; would enter #waiting-room",
        ),
        (
            "pronoun_enforcement",
            "warning",
            "Sweep would revert 2 newcomers",
        ),
        (
            "automod_trigger",
            "circuit_breaker",
            "Automod burst detected",
        ),
    ] {
        db::rehearsal::record_shadow_event(
            &pool,
            &NewShadowEvent {
                guild_id: GUILD_A,
                event_type: et,
                severity: sev,
                actor_user_id: Some(MEMBER_UID),
                actor_username: Some("alex"),
                channel_id: None,
                summary: sum,
                planned_actions: json!([sum]),
                blocked_reason: None,
            },
        )
        .await
        .unwrap();
    }

    let (st_ev, ev_body) = send_json(
        &router,
        Method::GET,
        "/api/rehearsal/events?severity=warning&q=revert&limit=10&offset=0",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_ev, StatusCode::OK, "body={ev_body}");
    assert_eq!(ev_body["total"], 1);
    assert_eq!(ev_body["events"][0]["event_type"], "pronoun_enforcement");

    let (st_status, status_body) = send_json(
        &router,
        Method::GET,
        "/api/rehearsal/status",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_status, StatusCode::OK, "body={status_body}");
    assert_eq!(status_body["staged_count"], 1);
    assert_eq!(status_body["shadow_summary"]["total_events"], 3);
    assert_eq!(status_body["shadow_summary"]["last_24h"], 3);
    assert_eq!(status_body["shadow_summary"]["by_severity"]["warning"], 1);
    assert_eq!(
        status_body["shadow_summary"]["by_severity"]["circuit_breaker"],
        1
    );

    let (st_clr_ev, clr_ev_body) = send_json(
        &router,
        Method::DELETE,
        "/api/rehearsal/events",
        Some(&admin_cookie),
        Some(GUILD_A),
        None,
    )
    .await;
    assert_eq!(st_clr_ev, StatusCode::OK);
    assert_eq!(clr_ev_body["deleted"], 3);

    // 6. Disabling Rehearsal Mode directly while staged items exist emits a warning.
    let (st_off, off_body) = send_json(
        &router,
        Method::PUT,
        "/api/rehearsal/mode",
        Some(&admin_cookie),
        Some(GUILD_A),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st_off, StatusCode::OK);
    assert_eq!(off_body["rehearsal_mode"], false);
    assert_eq!(off_body["staged_count"], 1);
    assert!(
        off_body["warning"]
            .as_str()
            .is_some_and(|w| w.contains("unapplied staged")),
        "expected warning when disabling with staged items: {off_body}"
    );
}

#[tokio::test]
async fn live_mock_rehearsal_staging_simulators_zero_writes_and_dependency_ordered_go_live() {
    let pool = test_pool().await;
    let gid = GUILD_A;
    db::guilds::upsert_guild(&pool, gid, "Northwind Live", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 1_520_000_000_000_000_001;
    let owner_uid: u64 = 1_520_000_000_000_000_002;
    let role_bot: u64 = 1_530_000_000_000_000_050;
    let role_admin: u64 = 1_530_000_000_000_000_060;
    let role_mod: u64 = 1_530_000_000_000_000_020;
    let role_member: u64 = 1_530_000_000_000_000_010;
    let role_nit: u64 = 1_530_000_000_000_000_011;
    let role_muted: u64 = 1_530_000_000_000_000_012;
    let ch_mod_log: u64 = 1_540_000_000_000_000_001;
    let ch_general: u64 = 1_540_000_000_000_000_002;

    // Build realistic guild members:
    // - 28 veteran @Member holders without pronouns (joined 200 days ago) -> triggers circuit breaker (>25) under enforce_all, protected under new_joins_only!
    // - 2 post-cutoff newcomers with @Member & no pronouns (joined 0 days ago) -> reverted under new_joins_only!
    // - 3 post-cutoff newcomers with @Member & pronouns -> compliant!
    // - 1 roleless veteran (joined 200 days ago) -> protected in missed-join reconcile!
    // - 1 roleless newcomer (joined 0 days ago, no pronouns) -> would_assign_unapproved!
    // - 2 @New In Town holders (1 with 60 msgs -> graduate, 1 with 0 msgs joined 10d ago -> falling off)
    let mut members = vec![
        mock_member_with_joined(gid, bot_uid, "community-bot", &[role_bot], 100),
        mock_member_with_joined(gid, owner_uid, "server-owner", &[], 400),
        mock_member_with_joined(gid, ADMIN_UID, "guild-admin", &[role_admin], 300),
        mock_member_with_joined(
            gid,
            MOD_UID,
            "staff-no-pronouns",
            &[role_mod, role_member],
            250,
        ),
    ];
    for i in 0..28u64 {
        members.push(mock_member_with_joined(
            gid,
            1_550_000_000_000_000_100 + i,
            &format!("Veteran{i}"),
            &[role_member],
            200,
        ));
    }
    let post_cutoff_uid_1 = 1_550_000_000_000_000_201;
    let post_cutoff_uid_2 = 1_550_000_000_000_000_202;
    members.push(mock_member_with_joined(
        gid,
        post_cutoff_uid_1,
        "NewcomerNoPronoun1",
        &[role_member],
        0,
    ));
    members.push(mock_member_with_joined(
        gid,
        post_cutoff_uid_2,
        "NewcomerNoPronoun2",
        &[role_member],
        0,
    ));
    for i in 0..3u64 {
        members.push(mock_member_with_joined(
            gid,
            1_550_000_000_000_000_300 + i,
            &format!("Compliant{i} (they/them)"),
            &[role_member],
            0,
        ));
    }
    let roleless_vet_uid = 1_550_000_000_000_000_401;
    let roleless_new_uid = 1_550_000_000_000_000_402;
    let restricted_uid = 1_550_000_000_000_000_403;
    let grad_ready_uid = 1_550_000_000_000_000_501;
    let falling_off_uid = 1_550_000_000_000_000_502;
    members.push(mock_member_with_joined(
        gid,
        roleless_vet_uid,
        "OldRoleless",
        &[],
        200,
    ));
    members.push(mock_member_with_joined(
        gid,
        roleless_new_uid,
        "FreshRoleless",
        &[],
        0,
    ));
    members.push(mock_member_with_joined(
        gid,
        restricted_uid,
        "MutedUser (she/her)",
        &[role_muted],
        15,
    ));
    members.push(mock_member_with_joined(
        gid,
        grad_ready_uid,
        "ActiveNewbie (he/him)",
        &[role_member, role_nit],
        5,
    ));
    members.push(mock_member_with_joined(
        gid,
        falling_off_uid,
        "QuietNewbie (she/her)",
        &[role_member, role_nit],
        10,
    ));

    // Seed activity row for grad_ready_uid (60 messages >= threshold 50)
    sqlx::query(
        "INSERT INTO activity (guild_id, user_id, message_count, created_at, updated_at) VALUES ($1, $2, 60, utc_now_iso(), utc_now_iso())",
    )
    .bind(gid as i64)
    .bind(grad_ready_uid as i64)
    .execute(&pool)
    .await
    .unwrap();

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Northwind Live".to_string(),
            owner_id: owner_uid,
            features: vec![], // No COMMUNITY -> tests 400 community_required gate!
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    gid,
                    gid,
                    "@everyone",
                    0,
                    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                    false,
                ),
                mock_discord_role(gid, role_member, "Member", 5, Permissions::empty(), false),
                mock_discord_role(gid, role_nit, "New In Town", 6, Permissions::empty(), false),
                mock_discord_role(gid, role_muted, "Muted", 7, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_mod,
                    "Moderator",
                    15,
                    Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot,
                    "Community Bot",
                    30,
                    RECOMMENDED_BOT_PERMISSIONS_FLAGS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Server Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members,
            channels: vec![
                mock_discord_channel(
                    gid,
                    ch_mod_log,
                    ChannelType::Text,
                    "📋│mod-log",
                    None,
                    0,
                    vec![PermissionOverwrite {
                        allow: Permissions::empty(),
                        deny: Permissions::VIEW_CHANNEL,
                        kind: PermissionOverwriteType::Role(RoleId::new(gid)),
                    }],
                ),
                mock_discord_channel(
                    gid,
                    ch_general,
                    ChannelType::Text,
                    "general",
                    None,
                    1,
                    vec![],
                ),
            ],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("DISCORD_CLIENT_ID".into(), "123456789012345678".into());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie = create_admin_cookie(&state, "sess-reh-live", ADMIN_UID, gid).await;
    let router = api::build_router(state.clone());

    // Turn Rehearsal Mode ON and clear mock request log.
    let (st_on, _) = send_json(
        &router,
        Method::PUT,
        "/api/rehearsal/mode",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(st_on, StatusCode::OK);
    mock.clear_requests();

    // ── A. Staged Provisioning Validation & Zero Discord Writes ───────────────

    // 1. Forum channel on non-Community guild -> 400 community_required!
    let (st_comm, comm_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_channel",
            "purpose": "qa_forum",
            "payload": { "name": "community-qa", "kind": "forum" }
        })),
    )
    .await;
    assert_eq!(st_comm, StatusCode::BAD_REQUEST, "body={comm_body}");
    assert_eq!(comm_body["code"], "community_required");
    assert_eq!(comm_body["fallback_kind"], "text");

    // 2. Duplicate normalized channel -> 409 channel_already_exists!
    let (st_dup_ch, dup_ch) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_channel",
            "purpose": "mod_log",
            "payload": { "name": "mod-log", "kind": "text", "privacy_preset": "staff_only" }
        })),
    )
    .await;
    assert_eq!(st_dup_ch, StatusCode::CONFLICT, "body={dup_ch}");
    assert_eq!(dup_ch["code"], "channel_already_exists");
    assert_eq!(dup_ch["existing_channel"]["id"], ch_mod_log.to_string());

    // 3. Duplicate role -> 409 role_already_exists!
    let (st_dup_role, dup_role) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_role",
            "purpose": "approval_member",
            "payload": { "name": "member" }
        })),
    )
    .await;
    assert_eq!(st_dup_role, StatusCode::CONFLICT, "body={dup_role}");
    assert_eq!(dup_role["code"], "role_already_exists");
    assert_eq!(dup_role["existing_role"]["id"], role_member.to_string());

    // 4. Stage category -> role -> channel (referencing BOTH staged category & staged role!) -> starter panel!
    let (st_cat, cat_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_category",
            "purpose": "onboarding",
            "payload": { "name": "Welcome Gate", "private_to_staff": false }
        })),
    )
    .await;
    assert_eq!(st_cat, StatusCode::CREATED, "body={cat_body}");
    let cat_syn = cat_body["staged_action"]["synthetic_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (st_role, role_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_role",
            "purpose": "approval_unapproved",
            "setting_key": "approval_unapproved_role_id",
            "payload": { "name": "Waiting", "color": 15105570 }
        })),
    )
    .await;
    assert_eq!(st_role, StatusCode::CREATED, "body={role_body}");
    let role_syn = role_body["staged_action"]["synthetic_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(role_body["role"]["is_staged"], true);

    // Stage a duplicate-setting channel first, then stage replacement to verify deduplication!
    let (st_wr_old, _) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_channel",
            "purpose": "waiting_room",
            "setting_key": "approval_waiting_room_channel_id",
            "payload": { "name": "old-lobby", "kind": "text", "privacy_preset": "waiting_room_gated" }
        })),
    )
    .await;
    assert_eq!(st_wr_old, StatusCode::CREATED);

    let (st_wr, wr_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_channel",
            "purpose": "waiting_room",
            "setting_key": "approval_waiting_room_channel_id",
            "payload": {
                "name": "waiting-room",
                "kind": "text",
                "parent_id": cat_syn,
                "privacy_preset": "waiting_room_gated",
                "staff_role_ids": [role_mod.to_string()],
                "unapproved_role_id": role_syn,
                "member_role_id": role_member.to_string()
            }
        })),
    )
    .await;
    assert_eq!(st_wr, StatusCode::CREATED, "body={wr_body}");
    let wr_syn = wr_body["staged_action"]["synthetic_id"]
        .as_str()
        .unwrap()
        .to_string();
    let perm_bullets = wr_body["staged_action"]["permission_summary"]
        .as_array()
        .unwrap();
    assert!(
        perm_bullets
            .iter()
            .any(|b| b.as_str().unwrap_or("").contains("Hidden from @everyone")),
        "expected plain-English permission summary: {perm_bullets:?}"
    );
    assert!(
        perm_bullets
            .iter()
            .any(|b| b.as_str().unwrap_or("").contains("@Waiting (staged)")),
        "expected staged role label in permission summary: {perm_bullets:?}"
    );

    let (missing, _) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({"action_type":"post_panel","purpose":"waiting_room",
            "payload":{"channel_id":"123456789012345678"}})),
    )
    .await;
    assert_eq!(missing, StatusCode::BAD_REQUEST);

    let (st_panel, panel_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "post_panel",
            "purpose": "waiting_room",
            "payload": { "channel_id": wr_syn }
        })),
    )
    .await;
    assert_eq!(st_panel, StatusCode::CREATED, "body={panel_body}");

    // Also stage a duplicate `@Member` role with allow_duplicate=false bypassed? Actually insert
    // a staged role with name "Member" (simulating a role created in Discord AFTER staging!) so
    // Go Live tests `reused_existing` auto-binding cleanly!
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: "stg_existing_member_role",
            guild_id: gid,
            action_type: "create_role",
            purpose: "approval_member",
            setting_key: Some("approval_member_role_id"),
            display_name: "Member",
            payload: &json!({ "name": "Member", "allow_duplicate": false }),
            preview_summary: "Create role @Member",
            permission_summary: &[],
            created_by: Some(&ADMIN_UID.to_string()),
        },
        true,
    )
    .await
    .unwrap();

    // Verify deduplication: total staged actions = 5 (category + Waiting + waiting-room + panel + Member; old-lobby replaced!)
    let (st_list, list_body) = send_json(
        &router,
        Method::GET,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_body["total"], 5);

    // ── B. Sweep Simulator (new_joins_only vs enforce_all vs audit_only) ──────

    let cutoff_1d_ago = (Utc::now() - Duration::days(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();

    // 1. Safe new_joins_only with cutoff 1 day ago: protects 28 veterans + staff, catches only 2 post-cutoff newcomers!
    let (st_sim_safe, sim_safe) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/sweeps",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "approval_enabled": true,
            "approval_member_role_id": role_member.to_string(),
            "approval_unapproved_role_id": role_muted.to_string(),
            "approval_existing_member_policy": "new_joins_only",
            "approval_grandfathered_before": cutoff_1d_ago,
            "welcome_wagon_enabled": true,
            "welcome_new_in_town_role_id": role_nit.to_string(),
            "welcome_graduation_threshold": 50
        })),
    )
    .await;
    assert_eq!(st_sim_safe, StatusCode::OK, "body={sim_safe}");
    assert_eq!(sim_safe["pronoun_enforcement"]["policy"], "new_joins_only");
    assert_eq!(sim_safe["pronoun_enforcement"]["would_revert_count"], 2);
    assert_eq!(sim_safe["pronoun_enforcement"]["grandfathered_skipped"], 28);
    assert_eq!(sim_safe["pronoun_enforcement"]["staff_exempted"], 1);
    assert_eq!(sim_safe["pronoun_enforcement"]["compliant_count"], 5); // 3 compliant + 2 NIT with pronouns
    assert_eq!(
        sim_safe["pronoun_enforcement"]["circuit_breaker_triggered"],
        false
    );
    assert_eq!(sim_safe["pronoun_enforcement"]["would_send_dms"], 2);
    assert_eq!(
        sim_safe["pronoun_enforcement"]["would_post_mod_log_cards"],
        2
    );
    assert_eq!(sim_safe["missed_join_reconcile"]["veterans_protected"], 1);
    assert_eq!(
        sim_safe["missed_join_reconcile"]["would_assign_unapproved"],
        1
    );
    assert_eq!(sim_safe["welcome_wagon"]["newcomer_role_holders"], 2);
    assert_eq!(sim_safe["welcome_wagon"]["would_suggest_graduation"], 1);
    assert_eq!(sim_safe["welcome_wagon"]["would_flag_falling_off"], 1);

    // 2. Dangerous enforce_all: 30 members missing pronouns -> TRIPS CIRCUIT BREAKER (>25), 0 DMs, 1 pause card!
    let (st_sim_all, sim_all) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/sweeps",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "approval_enabled": true,
            "approval_member_role_id": role_member.to_string(),
            "approval_unapproved_role_id": role_muted.to_string(),
            "approval_existing_member_policy": "enforce_all"
        })),
    )
    .await;
    assert_eq!(st_sim_all, StatusCode::OK, "body={sim_all}");
    assert_eq!(sim_all["pronoun_enforcement"]["would_revert_count"], 30);
    assert_eq!(
        sim_all["pronoun_enforcement"]["circuit_breaker_triggered"],
        true
    );
    assert!(
        sim_all["pronoun_enforcement"]["circuit_breaker_reason"]
            .as_str()
            .is_some()
    );
    assert_eq!(sim_all["pronoun_enforcement"]["would_send_dms"], 0);
    assert_eq!(
        sim_all["pronoun_enforcement"]["would_post_mod_log_cards"],
        1
    );

    // 3. Audit-only mode: 0 DMs, 0 mod-log cards, circuit breaker not tripped.
    let (st_sim_aud, sim_aud) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/sweeps",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "approval_enabled": true,
            "approval_member_role_id": role_member.to_string(),
            "approval_unapproved_role_id": role_muted.to_string(),
            "approval_existing_member_policy": "audit_only"
        })),
    )
    .await;
    assert_eq!(st_sim_aud, StatusCode::OK);
    assert_eq!(sim_aud["pronoun_enforcement"]["would_send_dms"], 0);
    assert_eq!(
        sim_aud["pronoun_enforcement"]["would_post_mod_log_cards"],
        0
    );
    assert_eq!(
        sim_aud["pronoun_enforcement"]["circuit_breaker_triggered"],
        false
    );

    // ── C. Single-Member & Persona Simulator ──────────────────────────────────

    let (st_mem_vet, mem_vet) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/member",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "persona": "veteran_no_pronouns",
            "scenario": "enforcement_sweep",
            "draft_config": {
                "approval_enabled": true,
                "approval_member_role_id": role_member.to_string(),
                "approval_existing_member_policy": "new_joins_only",
                "approval_grandfathered_before": cutoff_1d_ago
            }
        })),
    )
    .await;
    assert_eq!(st_mem_vet, StatusCode::OK, "body={mem_vet}");
    assert_eq!(mem_vet["outcome_badge"], "protected");
    assert_eq!(mem_vet["subject"]["is_real_member"], false);

    let (st_mem_join, mem_join) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/member",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "persona": "newcomer_no_pronouns",
            "scenario": "join",
            "draft_config": {
                "approval_enabled": true,
                "approval_member_role_id": role_member.to_string()
            }
        })),
    )
    .await;
    assert_eq!(st_mem_join, StatusCode::OK);
    assert_eq!(mem_join["outcome_badge"], "waiting_room");
    assert!(!mem_join["discord_previews"].as_array().unwrap().is_empty());

    let (st_mem_real, mem_real) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/member",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "user_id": restricted_uid.to_string(),
            "scenario": "supporter_claim",
            "draft_config": {
                "approval_enabled": true,
                "restricted_role_ids": [role_muted.to_string()]
            }
        })),
    )
    .await;
    assert_eq!(st_mem_real, StatusCode::OK, "body={mem_real}");
    assert_eq!(mem_real["subject"]["is_real_member"], true);
    assert_eq!(mem_real["outcome_badge"], "blocked");
    assert_eq!(
        mem_real["command_access"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["command"] == "/supporter")
            .unwrap()["allowed"],
        false
    );

    // HARD SAFETY GUARANTEE: ZERO Discord mutations happened across ALL staging & simulation calls!
    let pre_golive_reqs = mock.recorded_requests();
    let pre_golive_mutations: Vec<_> = pre_golive_reqs
        .iter()
        .filter(|r| matches!(r.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"))
        .collect();
    assert!(
        pre_golive_mutations.is_empty(),
        "Rehearsal staging & simulation MUST perform zero Discord writes, got: {pre_golive_mutations:?}"
    );

    // Two dashboard requests cannot dispatch the same set of Discord actions.
    let lock = db::rehearsal::try_lock_plan(&pool, gid)
        .await
        .unwrap()
        .unwrap();
    let (busy, _) =
        review_and_apply(&router, &admin_cookie, gid, json!({"apply_staged":true})).await;
    assert_eq!(busy, StatusCode::CONFLICT);
    drop(lock);

    // A public channel appeared under the staged name after preview. No settings or
    // Discord messages may target it. A failed step stays visible and blocks cutover.
    let stale_plan =
        reviewed_payload(&router, &admin_cookie, gid, json!({"apply_staged":true})).await;
    let collision = "stg_private_collision";
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: collision,
            guild_id: gid,
            action_type: "create_channel",
            purpose: "mod_log",
            setting_key: Some("mod_log_channel_id"),
            display_name: "general",
            payload: &json!({"name":"general", "kind":"text","privacy_preset":"staff_only"}),
            preview_summary: "Staff log",
            permission_summary: &[],
            created_by: None,
        },
        false,
    )
    .await
    .unwrap();
    // No step may run under a stale review, including an implicit apply-all.
    for payload in [stale_plan, json!({})] {
        let (status, _) = send_json(
            &router,
            Method::POST,
            "/api/rehearsal/go-live",
            Some(&admin_cookie),
            Some(gid),
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
    assert!(
        !mock
            .recorded_requests()
            .iter()
            .any(|r| matches!(r.method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE"))
    );
    let single_step = json!({"apply_staged":true, "staged_ids":[collision],
        "disable_rehearsal_mode":false,"complete_setup":false,"run_instant_cutoff":false});
    let (status, result) = review_and_apply(&router, &admin_cookie, gid, single_step.clone()).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["failed_count"], 1);
    assert!(
        result["steps"][0]["message"]
            .as_str()
            .unwrap()
            .contains("privacy")
    );
    let (status, plan) = send_json(
        &router,
        Method::GET,
        "/api/rehearsal/status",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        plan["staged_actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == collision && row["status"] == "failed")
    );
    let (status, _) = review_and_apply(
        &router,
        &admin_cookie,
        gid,
        json!({"apply_staged":false,"disable_rehearsal_mode":true}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The guild listing still matches the plan, but #general has since become public.
    mock.clear_requests();
    let private = api::routes::build_channel_provision_overwrites(
        gid,
        bot_uid,
        "mod_log",
        ChannelType::Text,
        "staff_only",
        &[],
        None,
        None,
        None,
        RECOMMENDED_BOT_PERMISSIONS_FLAGS,
    )
    .unwrap();
    let snapshot = mock_discord_channel(
        gid,
        ch_general,
        ChannelType::Text,
        "general",
        None,
        1,
        private,
    );
    mock.set_next_channel_list(gid, vec![snapshot]);
    let (status, result) = review_and_apply(&router, &admin_cookie, gid, single_step.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["steps"][0]["status"], "failed");
    assert!(result["steps"][0]["resource_id"].is_null());
    assert_eq!(state.guild_config(gid).await.mod_log_channel_id, None);
    let requests = mock.recorded_requests();
    let channel_path = format!("/api/v10/channels/{ch_general}");
    assert!(requests.iter().any(|r| r.path == channel_path));
    assert!(requests.iter().all(|r| r.method == "GET"));

    // A crash after the durable claim leaves uncertain Discord delivery. Even with a
    // released plan lock, the next run must not dispatch the action a second time.
    assert!(
        db::rehearsal::claim_staged_action(&pool, gid, collision)
            .await
            .unwrap()
    );
    assert!(
        !db::rehearsal::claim_staged_action(&pool, gid, collision)
            .await
            .unwrap()
    );
    let (status, _) = review_and_apply(&router, &admin_cookie, gid, single_step).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (removed, _) = send_json(
        &router,
        Method::DELETE,
        &format!("/api/rehearsal/staged/{collision}"),
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(removed, StatusCode::OK);

    // ── D. Dependency-Ordered Go-Live Execution ───────────────────────────────

    let (st_gl, gl_body) = review_and_apply(
        &router,
        &admin_cookie,
        gid,
        json!({
            "apply_staged": true,
            "run_instant_cutoff": true,
            "member_role_id": role_member.to_string(),
            "unapproved_role_id": role_syn,
            "disable_rehearsal_mode": true,
            "complete_setup": true
        }),
    )
    .await;
    assert_eq!(st_gl, StatusCode::OK, "body={gl_body}");
    assert_eq!(gl_body["ok"], true);
    assert_eq!(gl_body["failed_count"], 0);
    assert_eq!(gl_body["rehearsal_mode"], false);
    assert_eq!(gl_body["setup_completed"], true);
    assert!(gl_body["cutoff_before"].as_str().is_some());
    assert!(
        gl_body["marked_approved_count"].as_u64().unwrap() >= 30,
        "expected existing cached members marked approved: {gl_body}"
    );

    let steps = gl_body["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 5, "steps={steps:?}");
    // Verify strict dependency order: category -> roles -> channel -> panel
    assert_eq!(steps[0]["action_type"], "create_category");
    assert_eq!(steps[0]["status"], "applied");
    let created_cat_id = steps[0]["resource_id"].as_str().unwrap().to_string();

    assert_eq!(steps[1]["action_type"], "create_role");
    assert_eq!(steps[2]["action_type"], "create_role");
    let waiting_step = steps.iter().find(|s| s["label"] == "@Waiting").unwrap();
    assert_eq!(waiting_step["status"], "applied");
    let created_waiting_role_id = waiting_step["resource_id"].as_str().unwrap().to_string();

    let member_step = steps.iter().find(|s| s["label"] == "@Member").unwrap();
    assert_eq!(member_step["status"], "reused_existing");
    assert_eq!(member_step["resource_id"], role_member.to_string());

    assert_eq!(steps[3]["action_type"], "create_channel");
    assert_eq!(steps[3]["status"], "applied");
    let created_wr_ch_id = steps[3]["resource_id"].as_str().unwrap().to_string();

    assert_eq!(steps[4]["action_type"], "post_panel");
    assert_eq!(steps[4]["status"], "applied");
    assert_eq!(steps[4]["resource_id"], created_wr_ch_id);
    let recorded_message: String = sqlx::query_scalar(
        "SELECT panel_message_id FROM rehearsal_staged_actions WHERE guild_id=$1 AND id=$2",
    )
    .bind(gid as i64)
    .bind(steps[4]["id"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(steps[4]["panel_message_id"], recorded_message);
    assert_ne!(recorded_message, created_wr_ch_id);

    // Inspect the actual Discord POST /channels payload for `#waiting-room` to prove
    // `staged:<cat>` and `staged:<role>` were rewritten to their newly created real snowflakes!
    let discord_reqs = mock.recorded_requests();
    let wr_create_req = discord_reqs
        .iter()
        .find(|r| {
            r.method == "POST"
                && r.path == format!("/api/v10/guilds/{gid}/channels")
                && r.body.get("name").and_then(|v| v.as_str()) == Some("waiting-room")
        })
        .expect("waiting-room channel creation POST");
    assert_eq!(
        wr_create_req.body["parent_id"].as_str(),
        Some(created_cat_id.as_str()),
        "staged parent_id must be rewritten to created category snowflake"
    );
    let overwrites = wr_create_req.body["permission_overwrites"]
        .as_array()
        .expect("atomic overwrites array");
    assert!(
        overwrites
            .iter()
            .any(|ow| ow["id"].as_str() == Some(created_waiting_role_id.as_str())),
        "staged unapproved_role_id must be rewritten into atomic permission_overwrites: {overwrites:?}"
    );

    // Verify starter panel was posted to the newly created waiting-room channel!
    assert!(
        discord_reqs.iter().any(|r| {
            r.method == "POST" && r.path == format!("/api/v10/channels/{created_wr_ch_id}/messages")
        }),
        "expected starter panel POST to newly created waiting-room channel"
    );

    // Verify DB guild config now has all real bindings, grandfather cutoff, setup completed, and rehearsal_mode=false!
    let final_cfg = state.guild_config(gid).await;
    assert!(!final_cfg.rehearsal_mode);
    assert!(final_cfg.is_setup_completed());
    assert!(final_cfg.approval_grandfathered_before.is_some());
    assert_eq!(
        final_cfg
            .approval_waiting_room_channel_id
            .map(|v| v.to_string()),
        Some(created_wr_ch_id)
    );
    assert_eq!(
        final_cfg.approval_unapproved_role_id.map(|v| v.to_string()),
        Some(created_waiting_role_id)
    );
    assert_eq!(final_cfg.approval_member_role_id, Some(role_member));
    // Persist the Discord role before binding its setting. A failed database write
    // may be retried even when the plan explicitly allows duplicate role names.
    let retry_id = "stg_binding_retry";
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: retry_id,
            guild_id: gid,
            action_type: "create_role",
            purpose: "welcome_new_in_town",
            setting_key: Some("welcome_new_in_town_role_id"),
            display_name: "Retry role",
            payload: &json!({"name":"Retry role", "allow_duplicate":true}),
            preview_summary: "Bind newcomer role",
            permission_summary: &[],
            created_by: None,
        },
        false,
    )
    .await
    .unwrap();
    sqlx::query(
        "ALTER TABLE guild_settings ADD CONSTRAINT test_reject_binding
        CHECK (welcome_new_in_town_role_id IS NULL) NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    let request = json!({"apply_staged":true, "staged_ids":[retry_id],
        "disable_rehearsal_mode":false,"complete_setup":false,"run_instant_cutoff":false});
    let (status, first) = review_and_apply(&router, &admin_cookie, gid, request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["steps"][0]["status"], "failed", "{first}");
    let created = first["steps"][0]["resource_id"].as_str().unwrap();
    sqlx::query("ALTER TABLE guild_settings DROP CONSTRAINT test_reject_binding")
        .execute(&pool)
        .await
        .unwrap();
    mock.clear_requests();
    let (status, second) = review_and_apply(&router, &admin_cookie, gid, request).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["ok"], true, "{second}");
    assert_eq!(second["steps"][0]["resource_id"], created);
    assert!(
        !mock
            .recorded_requests()
            .iter()
            .any(|r| r.method == "POST" && r.path.ends_with("/roles"))
    );

    // A successful panel delivery with an unavailable final checkpoint must never replay.
    let panel_id = "stg_panel_checkpoint";
    db::rehearsal::create_staged_action(
        &pool,
        &db::rehearsal::NewStagedAction {
            id: panel_id,
            guild_id: gid,
            action_type: "post_panel",
            purpose: "waiting_room",
            setting_key: None,
            display_name: "Waiting room message",
            payload: &json!({"channel_id":wr_syn}),
            preview_summary: "Post waiting room panel",
            permission_summary: &[],
            created_by: None,
        },
        false,
    )
    .await
    .unwrap();
    sqlx::query(
        "ALTER TABLE rehearsal_staged_actions ADD CONSTRAINT test_incomplete_panel
        CHECK (id <> 'stg_panel_checkpoint' OR status <> 'applied')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let request = json!({"apply_staged":true, "staged_ids":[panel_id],
        "disable_rehearsal_mode":false,"complete_setup":false,"run_instant_cutoff":false});
    mock.clear_requests();
    let (status, body) = review_and_apply(&router, &admin_cookie, gid, request.clone()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let (status, body) = review_and_apply(&router, &admin_cookie, gid, request).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        mock.recorded_requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path.ends_with("/messages"))
            .count(),
        1
    );
}

#[tokio::test]
async fn rehearsal_shadow_log_multi_category_filter_and_blocked_severity_alias() {
    assert_eq!(
        db::rehearsal::normalize_shadow_severity("blocked"),
        "circuit_breaker"
    );
    assert_eq!(
        db::rehearsal::normalize_shadow_severity(" BLOCKED "),
        "circuit_breaker"
    );
    assert_eq!(
        db::rehearsal::normalize_shadow_severity("circuit_breaker"),
        "circuit_breaker"
    );
    assert_eq!(db::rehearsal::normalize_shadow_severity("action"), "action");
    assert_eq!(
        db::rehearsal::normalize_shadow_severity("warning"),
        "warning"
    );
    assert_eq!(db::rehearsal::normalize_shadow_severity("unknown"), "info");

    let pool = test_pool().await;
    let gid = GUILD_A;
    db::guilds::upsert_guild(&pool, gid, "Filter Guild", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("DISCORD_CLIENT_ID".into(), "123456789012345678".into());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let admin_cookie = create_admin_cookie(&state, "sess-reh-filters", ADMIN_UID, gid).await;
    let router = api::build_router(state.clone());

    for (et, sev, sum) in [
        ("member_join", "action", "Member joined shadow log"),
        ("nickname_update", "info", "Nickname edited shadow log"),
        ("pronoun_enforcement", "warning", "Pronoun sweep shadow log"),
        (
            "missed_join_reconcile",
            "blocked",
            "Reconcile circuit breaker tripped",
        ),
        ("welcome_checkin", "info", "Welcome check-in DM shadow log"),
        (
            "welcome_graduation",
            "action",
            "Welcome graduation suggestion shadow log",
        ),
        ("automod_trigger", "warning", "Automod rule shadow log"),
    ] {
        db::rehearsal::record_shadow_event(
            &pool,
            &NewShadowEvent {
                guild_id: gid,
                event_type: et,
                severity: sev,
                actor_user_id: Some(MEMBER_UID),
                actor_username: Some("sam"),
                channel_id: None,
                summary: sum,
                planned_actions: json!([sum]),
                blocked_reason: if sev == "blocked" {
                    Some("Exceeded safety threshold")
                } else {
                    None
                },
            },
        )
        .await
        .unwrap();
    }

    // Multi-category pills used by ShadowLogTab.jsx must all return matching rows.
    for (query_val, expected_types) in [
        (
            "member_join,nickname_update",
            vec!["member_join", "nickname_update"],
        ),
        (
            "pronoun_enforcement,missed_join_reconcile",
            vec!["missed_join_reconcile", "pronoun_enforcement"],
        ),
        (
            " welcome_checkin , , welcome_graduation ",
            vec!["welcome_checkin", "welcome_graduation"],
        ),
    ] {
        let encoded = query_val.replace(' ', "%20");
        let (st, body) = send_json(
            &router,
            Method::GET,
            &format!("/api/rehearsal/events?event_type={encoded}&limit=20&offset=0"),
            Some(&admin_cookie),
            Some(gid),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "query={query_val} body={body}");
        assert_eq!(body["total"], expected_types.len() as i64, "body={body}");
        let mut actual_types: Vec<String> = body["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event_type"].as_str().unwrap().to_string())
            .collect();
        actual_types.sort();
        assert_eq!(actual_types, expected_types);
    }

    // Event logged with severity="blocked" is stored as canonical "circuit_breaker" and matches both filters.
    for sev_query in ["circuit_breaker", "blocked"] {
        let (st, body) = send_json(
            &router,
            Method::GET,
            &format!("/api/rehearsal/events?severity={sev_query}"),
            Some(&admin_cookie),
            Some(gid),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "sev={sev_query} body={body}");
        assert_eq!(body["total"], 1, "body={body}");
        assert_eq!(body["events"][0]["event_type"], "missed_join_reconcile");
        assert_eq!(body["events"][0]["severity"], "circuit_breaker");
    }

    let (st_status, status_body) = send_json(
        &router,
        Method::GET,
        "/api/rehearsal/status",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(st_status, StatusCode::OK, "body={status_body}");
    assert_eq!(
        status_body["shadow_summary"]["by_severity"]["circuit_breaker"],
        1
    );
}

#[tokio::test]
async fn rehearsal_private_category_staging_cutoff_clearing_welcome_days_and_staged_grandfather_roles()
 {
    let pool = test_pool().await;
    let gid = GUILD_A;
    db::guilds::upsert_guild(&pool, gid, "Edge Case Guild", None, true)
        .await
        .unwrap();

    // Backdate guilds.joined_at to 30 days ago so clearing an explicit 1-day-ago cutoff
    // exposes members who joined 10 days ago while still protecting 60-day veterans.
    let joined_30d_ago = (Utc::now() - Duration::days(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    sqlx::query("UPDATE guilds SET joined_at = $2 WHERE guild_id = $1")
        .bind(gid as i64)
        .bind(&joined_30d_ago)
        .execute(&pool)
        .await
        .unwrap();

    let bot_uid: u64 = 1_560_000_000_000_000_001;
    let owner_uid: u64 = 1_560_000_000_000_000_002;
    let role_bot: u64 = 1_570_000_000_000_000_050;
    let role_admin: u64 = 1_570_000_000_000_000_060;
    let role_mod: u64 = 1_570_000_000_000_000_020;
    let role_member: u64 = 1_570_000_000_000_000_010;
    let role_unapp: u64 = 1_570_000_000_000_000_011;
    let role_nit: u64 = 1_570_000_000_000_000_012;

    let vet_uid: u64 = 1_580_000_000_000_000_001;
    let mid_uid: u64 = 1_580_000_000_000_000_002;
    let grad_uid: u64 = 1_580_000_000_000_000_003;
    let fall_uid: u64 = 1_580_000_000_000_000_004;

    let members = vec![
        mock_member_with_joined(gid, bot_uid, "community-bot", &[role_bot], 100),
        mock_member_with_joined(gid, owner_uid, "server-owner", &[], 400),
        mock_member_with_joined(gid, ADMIN_UID, "guild-admin", &[role_admin], 300),
        mock_member_with_joined(gid, vet_uid, "AncientVet", &[role_member], 60),
        mock_member_with_joined(gid, mid_uid, "MidJoinNoPronouns", &[role_member], 10),
        mock_member_with_joined(
            gid,
            grad_uid,
            "ActiveNewbie (he/him)",
            &[role_member, role_nit],
            5,
        ),
        mock_member_with_joined(
            gid,
            fall_uid,
            "QuietNewbie (she/her)",
            &[role_member, role_nit],
            10,
        ),
    ];

    sqlx::query(
        "INSERT INTO activity (guild_id, user_id, message_count, created_at, updated_at) VALUES ($1, $2, 60, utc_now_iso(), utc_now_iso())",
    )
    .bind(gid as i64)
    .bind(grad_uid as i64)
    .execute(&pool)
    .await
    .unwrap();

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Edge Case Guild".to_string(),
            owner_id: owner_uid,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    gid,
                    gid,
                    "@everyone",
                    0,
                    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                    false,
                ),
                mock_discord_role(gid, role_member, "Member", 5, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_unapp,
                    "Unapproved",
                    6,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(gid, role_nit, "New In Town", 7, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_mod,
                    "Moderator",
                    15,
                    Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot,
                    "Community Bot",
                    30,
                    RECOMMENDED_BOT_PERMISSIONS_FLAGS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Server Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members,
            channels: vec![],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("DISCORD_CLIENT_ID".into(), "123456789012345678".into());
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie = create_admin_cookie(&state, "sess-reh-edges", ADMIN_UID, gid).await;
    let router = api::build_router(state.clone());

    // ── #6 (BE): Stage a staff_only category using ONLY privacy_preset:"staff_only" ──
    let (st_cat, cat_body) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/staged",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "action_type": "create_category",
            "purpose": "custom",
            "payload": {
                "name": "Staff Operations",
                "privacy_preset": "staff_only",
                "staff_role_ids": [role_mod.to_string()]
            }
        })),
    )
    .await;
    assert_eq!(st_cat, StatusCode::CREATED, "body={cat_body}");
    let private_cat_id = cat_body["staged_action"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(cat_body["channel"]["is_private"], true);
    assert_eq!(
        cat_body["staged_action"]["payload"]["private_to_staff"],
        true
    );
    assert_eq!(
        cat_body["staged_action"]["payload"]["privacy_preset"],
        "staff_only"
    );
    assert!(
        cat_body["staged_action"]["preview_summary"]
            .as_str()
            .unwrap()
            .contains("private staff category")
    );
    let cat_perms = cat_body["staged_action"]["permission_summary"]
        .as_array()
        .unwrap();
    assert!(
        cat_perms
            .iter()
            .any(|b| b.as_str().unwrap_or("").contains("Hidden from @everyone")),
        "expected private staff category permission summary: {cat_perms:?}"
    );
    assert!(
        cat_perms
            .iter()
            .any(|b| b.as_str().unwrap_or("").contains("@Moderator")),
        "expected staff role label in category permission summary: {cat_perms:?}"
    );

    // ── #8 (BE): Staged role IDs in grandfather preview, set_cutoff_only, and grant_member_role ──
    let (st_prev_cutoff, prev_cutoff_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather/preview",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "mode": "set_cutoff_only",
            "member_role_id": "staged:stg_future_member",
            "unapproved_role_id": "staged:stg_future_waiting"
        })),
    )
    .await;
    assert_eq!(st_prev_cutoff, StatusCode::OK, "body={prev_cutoff_body}");
    assert_eq!(prev_cutoff_body["mode"], "set_cutoff_only");
    assert!(prev_cutoff_body["affected_members"].as_u64().unwrap() >= 4);

    let (st_prev_grant, prev_grant_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather/preview",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "mode": "grant_member_role",
            "member_role_id": "staged:stg_future_member",
            "unapproved_role_id": "staged:stg_future_waiting"
        })),
    )
    .await;
    assert_eq!(st_prev_grant, StatusCode::OK, "body={prev_grant_body}");
    assert_eq!(prev_grant_body["hierarchy_ok"], false);

    // grant_member_role execution with a staged role ID returns a clear friendly 400 error.
    let (st_exec_grant, exec_grant_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "mode": "grant_member_role",
            "member_role_id": "staged:stg_future_member",
            "unapproved_role_id": "staged:stg_future_waiting"
        })),
    )
    .await;
    assert_eq!(
        st_exec_grant,
        StatusCode::BAD_REQUEST,
        "body={exec_grant_body}"
    );
    assert!(
        exec_grant_body["error"]
            .as_str()
            .unwrap_or("")
            .contains("staged role"),
        "expected friendly staged-role 400 error: {exec_grant_body}"
    );

    // set_cutoff_only execution cleanly ignores staged role IDs and succeeds with 200 OK.
    let cutoff_1d_ago = (Utc::now() - Duration::days(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let (st_exec_cutoff, exec_cutoff_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "mode": "set_cutoff_only",
            "member_role_id": "staged:stg_future_member",
            "unapproved_role_id": "staged:stg_future_waiting",
            "cutoff_before": cutoff_1d_ago,
            "policy": "new_joins_only"
        })),
    )
    .await;
    assert_eq!(st_exec_cutoff, StatusCode::OK, "body={exec_cutoff_body}");
    assert_eq!(exec_cutoff_body["ok"], true);
    assert_eq!(exec_cutoff_body["cutoff_before"], cutoff_1d_ago);

    // ── #9 (BE) & #10 (BE): Explicit null / "" cutoff clearing + Welcome Wagon joined_days_ago ──
    let base_sim_payload = |cutoff_field: Option<Value>| {
        let mut obj = json!({
            "approval_enabled": true,
            "approval_member_role_id": role_member.to_string(),
            "approval_unapproved_role_id": role_unapp.to_string(),
            "approval_existing_member_policy": "new_joins_only",
            "welcome_wagon_enabled": true,
            "welcome_new_in_town_role_id": role_nit.to_string(),
            "welcome_graduation_threshold": 50
        });
        if let Some(val) = cutoff_field {
            obj["approval_grandfathered_before"] = val;
        }
        obj
    };

    // Omitting approval_grandfathered_before preserves the saved 1-day-ago cutoff (protects both 60d vet and 10d mid member).
    let (st_keep, sim_keep) = send_json(
        &router,
        Method::POST,
        "/api/rehearsal/simulate/sweeps",
        Some(&admin_cookie),
        Some(gid),
        Some(base_sim_payload(None)),
    )
    .await;
    assert_eq!(st_keep, StatusCode::OK, "body={sim_keep}");
    assert_eq!(sim_keep["pronoun_enforcement"]["grandfathered_skipped"], 2);
    assert_eq!(sim_keep["pronoun_enforcement"]["would_revert_count"], 0);

    // Verify #10 (BE): WelcomeWagonSampleDto includes joined_days_ago alongside joined_at.
    let ww_samples = sim_keep["welcome_wagon"]["samples"].as_array().unwrap();
    assert_eq!(ww_samples.len(), 2, "samples={ww_samples:?}");
    let grad_sample = ww_samples
        .iter()
        .find(|s| s["action"] == "suggest_graduation")
        .expect("suggest_graduation sample");
    assert!(grad_sample["joined_at"].as_str().is_some());
    assert_eq!(grad_sample["joined_days_ago"], 5);
    let fall_sample = ww_samples
        .iter()
        .find(|s| s["action"] == "flag_falling_off")
        .expect("flag_falling_off sample");
    assert!(fall_sample["joined_at"].as_str().is_some());
    assert_eq!(fall_sample["joined_days_ago"], 10);

    // Explicit null AND explicit "" both clear the saved 1-day-ago cutoff during simulation
    // (falling back to guilds.joined_at = 30d ago -> 10d mid member is no longer grandfathered).
    for clear_val in [Value::Null, Value::String(String::new())] {
        let (st_clear, sim_clear) = send_json(
            &router,
            Method::POST,
            "/api/rehearsal/simulate/sweeps",
            Some(&admin_cookie),
            Some(gid),
            Some(base_sim_payload(Some(clear_val.clone()))),
        )
        .await;
        assert_eq!(
            st_clear,
            StatusCode::OK,
            "clear_val={clear_val} body={sim_clear}"
        );
        assert_eq!(
            sim_clear["pronoun_enforcement"]["grandfathered_skipped"], 1,
            "clear_val={clear_val} body={sim_clear}"
        );
        assert_eq!(
            sim_clear["pronoun_enforcement"]["would_revert_count"], 1,
            "clear_val={clear_val} body={sim_clear}"
        );
    }

    // ── #6 (BE) Go Live: private staff_only category preserves private overwrites in Discord POST ──
    mock.clear_requests();
    let (st_gl, gl_body) = review_and_apply(
        &router,
        &admin_cookie,
        gid,
        json!({
            "apply_staged": true,
            "staged_ids": [private_cat_id],
            "run_instant_cutoff": false,
            "disable_rehearsal_mode": false,
            "complete_setup": false
        }),
    )
    .await;
    assert_eq!(st_gl, StatusCode::OK, "body={gl_body}");
    assert_eq!(gl_body["ok"], true);
    assert_eq!(gl_body["failed_count"], 0);
    assert_eq!(gl_body["steps"][0]["status"], "applied");

    let discord_reqs = mock.recorded_requests();
    let cat_req = discord_reqs
        .iter()
        .find(|r| {
            r.method == "POST"
                && r.path == format!("/api/v10/guilds/{gid}/channels")
                && r.body.get("name").and_then(|v| v.as_str()) == Some("Staff Operations")
        })
        .expect("private category Discord POST");
    assert_eq!(cat_req.body["type"], 4, "expected Discord category type 4");
    let cat_ows = cat_req.body["permission_overwrites"]
        .as_array()
        .expect("private category must include atomic permission_overwrites");
    let everyone_ow = cat_ows
        .iter()
        .find(|ow| ow["id"].as_str() == Some(gid.to_string().as_str()))
        .expect("@everyone deny overwrite");
    let everyone_deny: u64 = everyone_ow["deny"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    assert_ne!(
        everyone_deny & Permissions::VIEW_CHANNEL.bits(),
        0,
        "private category must deny VIEW_CHANNEL to @everyone: {cat_ows:?}"
    );
    assert!(
        cat_ows
            .iter()
            .any(|ow| ow["id"].as_str() == Some(role_mod.to_string().as_str())),
        "private category must grant access to staff role: {cat_ows:?}"
    );
    assert!(
        cat_ows
            .iter()
            .any(|ow| ow["id"].as_str() == Some(bot_uid.to_string().as_str())),
        "private category must grant access to bot user: {cat_ows:?}"
    );
}
