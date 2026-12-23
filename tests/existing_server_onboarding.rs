mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::channel::{ChannelType, PermissionOverwrite, PermissionOverwriteType};
use serenity::model::id::RoleId;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::api::auth::{RECOMMENDED_BOT_PERMISSIONS, RECOMMENDED_BOT_PERMISSIONS_FLAGS};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::onboarding::OnboardingError;
use wlm_discord_bot::db::onboarding::backfill::NewBackfillJob;
use wlm_discord_bot::state::AppState;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_member_session_cookie,
    create_signed_session_cookie, mock_discord_channel, mock_discord_member, mock_discord_role,
    test_pool,
};

async fn create_admin_cookie_for_guild(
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

const PRIMARY_GUILD_ID: u64 = 1_400_000_000_000_000_001;
const SECONDARY_GUILD_ID: u64 = 1_400_000_000_000_000_002;
const ADMIN_USER_ID: u64 = 1_400_000_000_000_000_901;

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

#[test]
fn recommended_bot_permissions_bitmask_is_exact_and_minimal() {
    assert_eq!(
        RECOMMENDED_BOT_PERMISSIONS,
        RECOMMENDED_BOT_PERMISSIONS_FLAGS.bits()
    );
    let p = RECOMMENDED_BOT_PERMISSIONS_FLAGS;

    for required in [
        Permissions::KICK_MEMBERS,
        Permissions::BAN_MEMBERS,
        Permissions::MANAGE_CHANNELS,
        Permissions::ADD_REACTIONS,
        Permissions::VIEW_AUDIT_LOG,
        Permissions::VIEW_CHANNEL,
        Permissions::SEND_MESSAGES,
        Permissions::MANAGE_MESSAGES,
        Permissions::EMBED_LINKS,
        Permissions::ATTACH_FILES,
        Permissions::READ_MESSAGE_HISTORY,
        Permissions::USE_EXTERNAL_EMOJIS,
        Permissions::USE_EXTERNAL_STICKERS,
        Permissions::CHANGE_NICKNAME,
        Permissions::MANAGE_NICKNAMES,
        Permissions::MANAGE_ROLES,
        Permissions::MANAGE_WEBHOOKS,
        Permissions::MANAGE_THREADS,
        Permissions::CREATE_PUBLIC_THREADS,
        Permissions::CREATE_PRIVATE_THREADS,
        Permissions::SEND_MESSAGES_IN_THREADS,
        Permissions::MODERATE_MEMBERS,
    ] {
        assert!(p.contains(required), "missing required bit {required:?}");
    }

    for forbidden in [
        Permissions::ADMINISTRATOR,
        Permissions::CONNECT,
        Permissions::SPEAK,
        Permissions::MOVE_MEMBERS,
        Permissions::USE_VAD,
        Permissions::MANAGE_GUILD_EXPRESSIONS,
    ] {
        assert!(!p.contains(forbidden), "unexpected bit {forbidden:?}");
    }
}

#[tokio::test]
async fn new_non_primary_guild_gets_safe_opt_in_defaults_and_explicit_setup_completion() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, PRIMARY_GUILD_ID, "Primary HQ", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, PRIMARY_GUILD_ID)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, SECONDARY_GUILD_ID, "Existing 2500 Guild", None, true)
        .await
        .unwrap();

    // New non-primary guild feature settings default safely to opt-in (disabled).
    let qa_sec = db::qa::get_settings(&pool, SECONDARY_GUILD_ID)
        .await
        .unwrap();
    assert!(!qa_sec.enabled);
    assert!(!qa_sec.public_web_enabled);

    let sug_sec = db::suggestions::get_settings(&pool, SECONDARY_GUILD_ID)
        .await
        .unwrap();
    assert!(!sug_sec.enabled);

    let ask_sec = db::ask_mod::get_settings(&pool, SECONDARY_GUILD_ID)
        .await
        .unwrap();
    assert!(!ask_sec.enabled);

    let xp_sec = db::xp_ledger::get_xp_settings(&pool, SECONDARY_GUILD_ID)
        .await
        .unwrap();
    assert!(!xp_sec.message_xp_enabled);

    // Primary guild retains backwards-compatible defaults.
    let qa_pri = db::qa::get_settings(&pool, PRIMARY_GUILD_ID).await.unwrap();
    assert!(qa_pri.enabled);

    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), PRIMARY_GUILD_ID.to_string());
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
    let admin_cookie = create_admin_cookie_for_guild(
        &state,
        "sess-onb-sec-admin",
        ADMIN_USER_ID,
        SECONDARY_GUILD_ID,
    )
    .await;
    let router = api::build_router(state.clone());

    // Initial config on secondary guild has safe opt-in defaults and setup_completed == false.
    let (st, cfg) = send_json(
        &router,
        Method::GET,
        "/api/config",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg["setup_completed"], false);
    assert_eq!(cfg["onboarding_mode"], "existing_server");
    assert_eq!(cfg["approval_existing_member_policy"], "new_joins_only");
    assert_eq!(cfg["tomato_enabled"], false);
    assert_eq!(cfg["sam_enabled"], false);
    assert_eq!(cfg["level_up_announcements"], false);

    // Partial PUT /api/config omitting level_up_announcements, threshold, and pronoun_regex
    // MUST NOT flip level_up_announcements to true and MUST NOT mark setup_completed!
    let (st_partial, cfg_after_partial) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "mod_log_channel_id": "150000000000000001",
            "organization_name": "Cedar Grove Community",
            "restricted_role_ids": ["150000000000000099"],
            "tomato_enabled": true,
            "sam_enabled": false,
            "approval_existing_member_policy": "audit_only"
        })),
    )
    .await;
    assert_eq!(st_partial, StatusCode::OK, "body={cfg_after_partial}");
    assert_eq!(cfg_after_partial["level_up_announcements"], false);
    assert_eq!(cfg_after_partial["welcome_graduation_threshold"], 50);
    assert_eq!(cfg_after_partial["setup_completed"], false);
    assert!(cfg_after_partial["setup_completed_at"].is_null());
    assert_eq!(
        cfg_after_partial["organization_name"],
        "Cedar Grove Community"
    );
    assert_eq!(
        cfg_after_partial["approval_existing_member_policy"],
        "audit_only"
    );
    assert_eq!(
        cfg_after_partial["restricted_role_ids"],
        json!(["150000000000000099"])
    );
    assert_eq!(cfg_after_partial["tomato_enabled"], true);
    assert_eq!(cfg_after_partial["sam_enabled"], false);

    // Role collision (unapproved == member) must be rejected with 400.
    let (st_collide, collide_body) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "approval_unapproved_role_id": "150000000000000010",
            "approval_member_role_id": "150000000000000010"
        })),
    )
    .await;
    assert_eq!(st_collide, StatusCode::BAD_REQUEST, "body={collide_body}");

    // Explicit POST /api/onboarding/complete marks setup_completed_at and updates onboarding_mode.
    let (st_done, done_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/complete",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({ "onboarding_mode": "new_server" })),
    )
    .await;
    assert_eq!(st_done, StatusCode::OK, "body={done_body}");
    assert_eq!(done_body["ok"], true);
    assert_eq!(done_body["setup_completed"], true);
    assert!(done_body["setup_completed_at"].is_string());
    assert_eq!(done_body["onboarding_mode"], "new_server");

    // Verify GET /api/config now reports setup_completed = true.
    let (st_cfg2, cfg2) = send_json(
        &router,
        Method::GET,
        "/api/config",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_cfg2, StatusCode::OK);
    assert_eq!(cfg2["setup_completed"], true);
    assert_eq!(cfg2["onboarding_mode"], "new_server");
}

#[tokio::test]
async fn discovery_provisioning_validation_grandfathering_and_backfill_jobs_work() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, SECONDARY_GUILD_ID, "Big Community", None, true)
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
    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-disc", ADMIN_USER_ID, SECONDARY_GUILD_ID)
            .await;
    let router = api::build_router(state.clone());

    // 1. Discovery endpoint returns all 27 slots + preflight with updated reinvite_url.
    let (st_disc, disc) = send_json(
        &router,
        Method::GET,
        "/api/onboarding/discovery",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK, "body={disc}");
    assert_eq!(disc["guild_id"], SECONDARY_GUILD_ID.to_string());
    assert_eq!(disc["suggestions"].as_object().unwrap().len(), 27);
    let reinvite = disc["preflight"]["reinvite_url"].as_str().unwrap();
    assert!(
        reinvite.contains(&format!("permissions={RECOMMENDED_BOT_PERMISSIONS}")),
        "expected updated permissions in reinvite_url, got {reinvite}"
    );
    assert!(disc["modules"].as_array().unwrap().len() >= 10);

    // 2. Metadata endpoint supports ?fresh=true and includes enriched capability fields.
    let (st_meta, meta) = send_json(
        &router,
        Method::GET,
        "/api/guild/metadata?fresh=true",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK);
    assert!(meta.get("bot_top_role_position").is_some());
    assert!(meta.get("bot_ceiling_compressed").is_some());
    assert!(meta.get("bot_permissions").is_some());
    assert!(meta.get("has_community").is_some());
    assert!(meta.get("has_news_feature").is_some());
    assert!(meta.get("member_count").is_some());

    // 3. Provisioning endpoints validate statelessly (400) before requiring Discord connection (503).
    let (st_bad_ch, _) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "purpose": "mod_log",
            "name": "mod-log",
            "kind": "voice"
        })),
    )
    .await;
    assert_eq!(st_bad_ch, StatusCode::BAD_REQUEST);

    let (st_bad_preset, _) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "purpose": "mod_log",
            "name": "mod-log",
            "kind": "text",
            "privacy_preset": "unknown_preset"
        })),
    )
    .await;
    assert_eq!(st_bad_preset, StatusCode::BAD_REQUEST);

    let (st_offline_ch, _) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "purpose": "mod_log",
            "name": "mod-log",
            "kind": "text",
            "privacy_preset": "staff_only",
            "bind_to_setting": true
        })),
    )
    .await;
    assert_eq!(st_offline_ch, StatusCode::SERVICE_UNAVAILABLE);

    let (st_bad_role, _) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/role",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "purpose": "approval_member",
            "name": "@everyone"
        })),
    )
    .await;
    assert_eq!(st_bad_role, StatusCode::BAD_REQUEST);

    // 4. Grandfather preview & set_cutoff_only execution (supporting `strategy` alias!).
    let (st_prev, prev) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather/preview",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "strategy": "set_cutoff_only",
            "cutoff_before": "2026-12-08T00:00:00Z"
        })),
    )
    .await;
    assert_eq!(st_prev, StatusCode::OK, "body={prev}");
    assert_eq!(prev["mode"], "set_cutoff_only");
    assert_eq!(prev["strategy"], "set_cutoff_only");
    assert_eq!(prev["cutoff_before"], "2026-12-08T00:00:00Z");
    assert_eq!(prev["estimated_duration_seconds"], 0);
    assert_eq!(prev["hierarchy_ok"], true);
    assert!(prev.get("skipped_staff").is_some());

    let (st_exec, exec) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "strategy": "set_cutoff_only",
            "cutoff_before": "2026-12-08T00:00:00Z",
            "policy": "new_joins_only"
        })),
    )
    .await;
    assert_eq!(st_exec, StatusCode::OK, "body={exec}");
    assert_eq!(exec["ok"], true);
    assert_eq!(exec["policy"], "new_joins_only");

    let refreshed = state.guild_config(SECONDARY_GUILD_ID).await;
    assert_eq!(
        refreshed.approval_grandfathered_before.as_deref(),
        Some("2026-12-08T00:00:00Z")
    );
    assert_eq!(refreshed.approval_existing_member_policy, "new_joins_only");

    // 5. Backfill job DB guard (single active job per guild) + GET/DELETE endpoints + bulk approval.
    let job1 = db::onboarding::backfill::create_job(
        &pool,
        &NewBackfillJob {
            id: "bf_test_job_1",
            guild_id: SECONDARY_GUILD_ID,
            job_type: "grant_member_role",
            role_id: 150000000000000055,
            cutoff_before: Some("2026-12-08T00:00:00Z"),
            total_targets: 500,
            created_by: Some("1400000000000000901"),
        },
    )
    .await
    .unwrap();
    assert_eq!(job1.status, "running");

    // Second concurrent running job for the same guild must fail with Conflict!
    let dup = db::onboarding::backfill::create_job(
        &pool,
        &NewBackfillJob {
            id: "bf_test_job_2",
            guild_id: SECONDARY_GUILD_ID,
            job_type: "grant_member_role",
            role_id: 150000000000000055,
            cutoff_before: Some("2026-12-08T00:00:00Z"),
            total_targets: 500,
            created_by: Some("1400000000000000901"),
        },
    )
    .await;
    assert!(matches!(dup, Err(OnboardingError::Conflict(_))));

    let (st_get_job, get_job) = send_json(
        &router,
        Method::GET,
        "/api/onboarding/grandfather/bf_test_job_1",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_get_job, StatusCode::OK);
    assert_eq!(get_job["total_targets"], 500);
    assert_eq!(get_job["status"], "running");

    let (st_del_job, del_job) = send_json(
        &router,
        Method::DELETE,
        "/api/onboarding/grandfather/bf_test_job_1",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_del_job, StatusCode::OK);
    assert_eq!(del_job["cancelled"], true);
    assert_eq!(del_job["job"]["status"], "cancelled");

    // Bulk approval marks users approved in one SQL query.
    let rows_affected = db::onboarding::backfill::bulk_mark_users_approved(
        &pool,
        SECONDARY_GUILD_ID,
        &[10_001, 10_002, 10_003],
    )
    .await
    .unwrap();
    assert_eq!(rows_affected, 3);
    let approved_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE guild_id = $1 AND is_approved = TRUE")
            .bind(SECONDARY_GUILD_ID as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(approved_count, 3);

    // 6. Pronoun regex tester accepts `pronoun_regex` alias and returns coverage fields.
    let (st_re, re_body) = send_json(
        &router,
        Method::POST,
        "/api/config/test-pronoun-regex",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "pronoun_regex": r"\([^()]*\/[^()]*\)",
            "dry_run_guild": true,
            "candidate_member_role_id": "150000000000000055",
            "scope": "all_non_staff"
        })),
    )
    .await;
    assert_eq!(st_re, StatusCode::OK, "body={re_body}");
    assert_eq!(re_body["valid"], true);
    assert!(re_body.get("total_non_staff_humans").is_some());
    assert!(re_body.get("holding_member_role").is_some());
    assert!(re_body.get("missing_member_role").is_some());
    assert!(re_body.get("grandfathered_count").is_some());
}

#[tokio::test]
async fn xp_level_rewards_crud_pagination_checkin_settings_and_debranding_work() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, SECONDARY_GUILD_ID, "Pinewood Guild", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-extras", ADMIN_USER_ID, SECONDARY_GUILD_ID)
            .await;
    let router = api::build_router(state.clone());

    // 1. XP Level Rewards CRUD
    let (st_list0, list0) = send_json(
        &router,
        Method::GET,
        "/api/xp/level-rewards",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_list0, StatusCode::OK);
    assert_eq!(list0["rewards"].as_array().unwrap().len(), 0);

    // Invalid level 1 rejected
    let (st_bad_lvl, _) = send_json(
        &router,
        Method::PUT,
        "/api/xp/level-rewards",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({ "level": 1, "role_id": "150000000000000077", "bonus_coins": 50 })),
    )
    .await;
    assert_eq!(st_bad_lvl, StatusCode::BAD_REQUEST);

    // @everyone role rejected
    let (st_everyone, _) = send_json(
        &router,
        Method::PUT,
        "/api/xp/level-rewards",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "level": 5,
            "role_id": SECONDARY_GUILD_ID.to_string(),
            "bonus_coins": 50
        })),
    )
    .await;
    assert_eq!(st_everyone, StatusCode::BAD_REQUEST);

    // Valid reward upsert succeeds
    let (st_put, put_body) = send_json(
        &router,
        Method::PUT,
        "/api/xp/level-rewards",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "level": 5,
            "role_id": "150000000000000077",
            "bonus_coins": 125
        })),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK, "body={put_body}");
    assert_eq!(put_body["ok"], true);
    assert_eq!(put_body["reward"]["level"], 5);
    assert_eq!(put_body["reward"]["role_id"], "150000000000000077");
    assert_eq!(put_body["reward"]["bonus_coins"], 125);

    // Delete succeeds, second delete returns 404
    let (st_del1, del1) = send_json(
        &router,
        Method::DELETE,
        "/api/xp/level-rewards/5",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_del1, StatusCode::OK);
    assert_eq!(del1["deleted"], true);

    let (st_del2, _) = send_json(
        &router,
        Method::DELETE,
        "/api/xp/level-rewards/5",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_del2, StatusCode::NOT_FOUND);

    // 2. Pagination on welcome-queue & waiting-room
    db::settings::upsert_guild_settings(
        &pool,
        SECONDARY_GUILD_ID,
        &db::settings::UpdateGuildSettings {
            welcome_wagon_enabled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(SECONDARY_GUILD_ID);
    for uid in [20_001i64, 20_002, 20_003] {
        sqlx::query(
            "INSERT INTO welcome_queue_items (guild_id, user_id, status, approved_at, notes, updated_at)
             VALUES ($1, $2, 'pending', '2026-12-08T00:00:00Z', $3, '2026-12-08T00:00:00Z')",
        )
        .bind(SECONDARY_GUILD_ID as i64)
        .bind(uid)
        .bind(if uid == 20_002 { "alpha-note" } else { "other" })
        .execute(&pool)
        .await
        .unwrap();
    }
    let (st_q, q_body) = send_json(
        &router,
        Method::GET,
        "/api/welcome-wagon/queue?limit=2&offset=0",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_q, StatusCode::OK, "body={q_body}");
    assert_eq!(q_body["total"], 3);
    assert_eq!(q_body["limit"], 2);
    assert_eq!(q_body["offset"], 0);
    assert_eq!(q_body["items"].as_array().unwrap().len(), 2);

    let (st_q_search, q_search) = send_json(
        &router,
        Method::GET,
        "/api/welcome-wagon/queue?q=alpha-note",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_q_search, StatusCode::OK);
    assert_eq!(q_search["total"], 1);
    assert_eq!(q_search["items"][0]["user_id"], "20002");

    let (st_wr, wr_body) = send_json(
        &router,
        Method::GET,
        "/api/welcome-wagon/waiting-room?limit=25&offset=0",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        None,
    )
    .await;
    assert_eq!(st_wr, StatusCode::OK);
    assert_eq!(wr_body["total"], 0);
    assert_eq!(wr_body["limit"], 25);
    assert_eq!(wr_body["offset"], 0);

    // 3. Check-in settings saves cleanly in headless mode (require_live_cache = false)
    let (st_ck, ck_body) = send_json(
        &router,
        Method::PUT,
        "/api/welcome-wagon/checkins/settings",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({
            "checkin_dms_enabled": false,
            "checkin_delays_hours": [48],
            "checkin_templates": ["Hi there!"],
            "falling_off_enabled": false,
            "falling_off_days": 7,
            "falling_off_channel_id": "150000000000000088"
        })),
    )
    .await;
    assert_eq!(st_ck, StatusCode::OK, "body={ck_body}");
    assert_eq!(ck_body["falling_off_channel_id"], "150000000000000088");

    // 4. De-branding: public privacy policy reflects guild name / organization_name instead of WLMN!
    let (st_pol1, pol1) = send_json(
        &router,
        Method::GET,
        &format!("/api/public/privacy/policy?guild_id={SECONDARY_GUILD_ID}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st_pol1, StatusCode::OK);
    assert_eq!(pol1["organization"], "Pinewood Guild");
    assert!(
        !pol1.to_string().contains("Wanna Learn More Network"),
        "policy must not hardcode WLMN for unrelated guilds: {pol1}"
    );

    // Updating guild organization_name dynamically updates the privacy policy.
    let (st_org, _) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(SECONDARY_GUILD_ID),
        Some(json!({ "organization_name": "Pinewood Learning Collective" })),
    )
    .await;
    assert_eq!(st_org, StatusCode::OK);

    let (st_pol2, pol2) = send_json(
        &router,
        Method::GET,
        &format!("/api/public/privacy/policy?guild_id={SECONDARY_GUILD_ID}"),
        None,
        None,
        None,
    )
    .await;
    assert_eq!(st_pol2, StatusCode::OK);
    assert_eq!(pol2["organization"], "Pinewood Learning Collective");
}

#[tokio::test]
async fn online_discord_discovery_provisioning_conflicts_community_gate_and_fresh_metadata_work() {
    let pool = test_pool().await;
    let gid = SECONDARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Existing Live Guild", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 1_410_000_000_000_000_001;
    let owner_uid: u64 = 1_410_000_000_000_000_002;
    let member_1_uid: u64 = 1_410_000_000_000_000_101;
    let member_2_uid: u64 = 1_410_000_000_000_000_102;

    let role_bot_top: u64 = 1_420_000_000_000_000_050;
    let role_admin: u64 = 1_420_000_000_000_000_060;
    let role_mod: u64 = 1_420_000_000_000_000_020;
    let role_member: u64 = 1_420_000_000_000_000_010;
    let ch_mod_log: u64 = 1_430_000_000_000_000_001;
    let ch_general: u64 = 1_430_000_000_000_000_002;

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Existing Live Guild".to_string(),
            owner_id: owner_uid,
            // Deliberately omit "COMMUNITY" to verify forum community_required gate!
            features: vec![],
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
                    role_mod,
                    "🛡️ Moderator",
                    15,
                    Permissions::MODERATE_MEMBERS | Permissions::MANAGE_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot_top,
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
            members: vec![
                mock_discord_member(gid, bot_uid, "community-bot", &[role_bot_top]),
                mock_discord_member(gid, owner_uid, "server-owner", &[]),
                mock_discord_member(gid, ADMIN_USER_ID, "guild-admin", &[role_admin]),
                mock_discord_member(gid, member_1_uid, "Alex (they/them)", &[role_member]),
                mock_discord_member(gid, member_2_uid, "Jordan", &[]),
            ],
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

    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-live", ADMIN_USER_ID, gid).await;
    let router = api::build_router(state.clone());

    // 1. Live Discovery matches `#📋│mod-log`, `@Member`, and `@🛡️ Moderator` + detects roles above bot!
    let (st_disc, disc) = send_json(
        &router,
        Method::GET,
        "/api/onboarding/discovery",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(st_disc, StatusCode::OK, "body={disc}");
    assert_eq!(disc["preflight"]["has_community"], false);
    assert_eq!(disc["preflight"]["bot_top_role_position"], 30);
    assert_eq!(disc["preflight"]["roles_above_bot_count"], 1);
    assert_eq!(
        disc["suggestions"]["mod_log_channel_id"]["top_suggestion"]["id"],
        ch_mod_log.to_string()
    );
    assert_eq!(
        disc["suggestions"]["approval_member_role_id"]["top_suggestion"]["id"],
        role_member.to_string()
    );
    assert_eq!(
        disc["suggestions"]["flag_moderator_role_ids"]["top_suggestion"]["id"],
        role_mod.to_string()
    );

    // 2. Provisioning duplicate normalized channel name ("mod-log" vs "📋│mod-log") -> 409 Conflict!
    let (st_dup_ch, dup_ch) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "mod_log",
            "name": "mod-log",
            "kind": "text",
            "privacy_preset": "staff_only"
        })),
    )
    .await;
    assert_eq!(st_dup_ch, StatusCode::CONFLICT, "body={dup_ch}");
    assert_eq!(dup_ch["code"], "channel_already_exists");
    assert_eq!(dup_ch["existing_channel"]["id"], ch_mod_log.to_string());

    // 3. Provisioning Forum channel on non-Community guild -> 400 community_required with fallback_kind="text"!
    let (st_comm, comm_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "qa_forum",
            "name": "community-qa",
            "kind": "forum"
        })),
    )
    .await;
    assert_eq!(st_comm, StatusCode::BAD_REQUEST, "body={comm_body}");
    assert_eq!(comm_body["code"], "community_required");
    assert_eq!(comm_body["fallback_kind"], "text");

    // 4. Provisioning missing channel #waiting-room with bind_to_setting=true -> 201 Created & binds DB!
    let (st_ch_ok, ch_ok) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "waiting_room",
            "name": "waiting-room",
            "kind": "text",
            "privacy_preset": "waiting_room_gated",
            "staff_role_ids": [role_mod.to_string()],
            "member_role_id": role_member.to_string(),
            "bind_to_setting": true
        })),
    )
    .await;
    assert_eq!(st_ch_ok, StatusCode::CREATED, "body={ch_ok}");
    assert_eq!(ch_ok["ok"], true);
    assert_eq!(ch_ok["bound_setting"], "approval_waiting_room_channel_id");
    let created_ch_id = ch_ok["channel"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        state
            .guild_config(gid)
            .await
            .approval_waiting_room_channel_id
            .map(|id| id.to_string())
            .as_deref(),
        Some(created_ch_id.as_str())
    );

    // 5. Provisioning duplicate role ("member" vs "Member") -> 409 Conflict!
    let (st_dup_role, dup_role) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/role",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "approval_member",
            "name": "member"
        })),
    )
    .await;
    assert_eq!(st_dup_role, StatusCode::CONFLICT, "body={dup_role}");
    assert_eq!(dup_role["code"], "role_already_exists");
    assert_eq!(dup_role["existing_role"]["id"], role_member.to_string());

    // 6. Provisioning missing role "New In Town" with bind_to_setting=true -> 201 Created & binds DB!
    let (st_role_ok, role_ok) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/role",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "welcome_new_in_town",
            "name": "New In Town",
            "bind_to_setting": true
        })),
    )
    .await;
    assert_eq!(st_role_ok, StatusCode::CREATED, "body={role_ok}");
    assert_eq!(role_ok["ok"], true);
    assert_eq!(role_ok["bound_setting"], "welcome_new_in_town_role_id");
    let created_role_id = role_ok["role"]["id"].as_str().unwrap().to_string();

    // 7. Immediate PUT /api/config referencing the newly provisioned channel & role succeeds
    // even before Gateway cache updates (REST fallback eliminates TOCTOU 400)!
    let (st_cfg_save, cfg_save) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "approval_waiting_room_channel_id": created_ch_id,
            "approval_member_role_id": role_member.to_string(),
            "welcome_new_in_town_role_id": created_role_id
        })),
    )
    .await;
    assert_eq!(st_cfg_save, StatusCode::OK, "body={cfg_save}");
    let (status, detail) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({ "approval_unapproved_role_id": role_admin.to_string() })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={detail}");

    // 8. GET /api/guild/metadata?fresh=true immediately includes the newly created channel & role!
    let (st_fresh, fresh) = send_json(
        &router,
        Method::GET,
        "/api/guild/metadata?fresh=true",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(st_fresh, StatusCode::OK);
    assert!(
        fresh["channels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == created_ch_id)
    );
    assert!(
        fresh["roles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == created_role_id)
    );
}

fn overwrite_has_bits(
    ows: &[Value],
    target_id: u64,
    kind_num: u64,
    field: &str,
    bits: Permissions,
) -> bool {
    ows.iter().any(|ow| {
        let id_match = ow.get("id").and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| v.as_u64())
        }) == Some(target_id);
        let type_match = ow.get("type").and_then(Value::as_u64) == Some(kind_num);
        let field_bits = ow
            .get(field)
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| s.parse::<u64>().ok())
                    .or_else(|| v.as_u64())
            })
            .map(Permissions::from_bits_truncate)
            .unwrap_or_else(Permissions::empty);
        id_match && type_match && field_bits.contains(bits)
    })
}

#[tokio::test]
async fn empty_staff_role_ids_falls_back_to_guild_moderators_and_parent_category_guards_work() {
    let pool = test_pool().await;
    let gid = SECONDARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Guard Test Guild", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 1_510_000_000_000_000_001;
    let owner_uid: u64 = 1_510_000_000_000_000_002;
    let role_mod: u64 = 1_520_000_000_000_000_020;
    let role_bot_top: u64 = 1_520_000_000_000_000_050;
    let role_admin: u64 = 1_520_000_000_000_000_060;

    let cat_private_no_bot: u64 = 1_530_000_000_000_000_001;
    let cat_full: u64 = 1_530_000_000_000_000_002;

    // Seed a private category with NO bot member overwrite and a full category with 50 children.
    let mut channels = vec![
        mock_discord_channel(
            gid,
            cat_private_no_bot,
            ChannelType::Category,
            "Private Staff",
            None,
            0,
            vec![
                PermissionOverwrite {
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                    kind: PermissionOverwriteType::Role(RoleId::new(gid)),
                },
                PermissionOverwrite {
                    allow: Permissions::VIEW_CHANNEL
                        | Permissions::SEND_MESSAGES
                        | Permissions::READ_MESSAGE_HISTORY,
                    deny: Permissions::empty(),
                    kind: PermissionOverwriteType::Role(RoleId::new(role_mod)),
                },
            ],
        ),
        mock_discord_channel(
            gid,
            cat_full,
            ChannelType::Category,
            "Full Category",
            None,
            1,
            vec![],
        ),
    ];
    for i in 0..50u64 {
        channels.push(mock_discord_channel(
            gid,
            1_530_000_000_000_001_000 + i,
            ChannelType::Text,
            &format!("full-child-{i}"),
            Some(cat_full),
            (i + 1) as u16,
            vec![],
        ));
    }

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Guard Test Guild".to_string(),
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
                    role_bot_top,
                    "Community Bot",
                    30,
                    RECOMMENDED_BOT_PERMISSIONS_FLAGS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(gid, bot_uid, "community-bot", &[role_bot_top]),
                mock_discord_member(gid, owner_uid, "server-owner", &[]),
                mock_discord_member(gid, ADMIN_USER_ID, "guild-admin", &[role_admin]),
            ],
            channels,
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-guards", ADMIN_USER_ID, gid).await;
    let router = api::build_router(state.clone());

    // Save guild moderator role in DB config so empty staff_role_ids: [] can fall back to it.
    let (st_cfg, cfg_body) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "flag_moderator_role_ids": [role_mod.to_string()]
        })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK, "body={cfg_body}");

    // 1. Item #5: Explicit empty `staff_role_ids: []` must fall back to gcfg.flag_moderator_role_ids!
    mock.clear_requests();
    let (st_ch, ch_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "ask_mod_staff_alert",
            "name": "ask-mod-alerts",
            "kind": "text",
            "privacy_preset": "staff_only",
            "staff_role_ids": []
        })),
    )
    .await;
    assert_eq!(st_ch, StatusCode::CREATED, "body={ch_body}");
    let create_reqs: Vec<_> = mock
        .recorded_requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/channels"))
        .collect();
    assert_eq!(create_reqs.len(), 1);
    let ows = create_reqs[0].body["permission_overwrites"]
        .as_array()
        .expect("permission_overwrites array");
    assert!(
        overwrite_has_bits(ows, gid, 0, "deny", Permissions::VIEW_CHANNEL),
        "@everyone must be denied VIEW_CHANNEL: {ows:?}"
    );
    assert!(
        overwrite_has_bits(
            ows,
            role_mod,
            0,
            "allow",
            Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES
                | Permissions::READ_MESSAGE_HISTORY
        ),
        "saved moderator role must be allowed when staff_role_ids is []: {ows:?}"
    );
    assert!(
        overwrite_has_bits(ows, bot_uid, 1, "allow", Permissions::VIEW_CHANNEL),
        "bot must have explicit allow overwrite: {ows:?}"
    );

    // 2. Item #10: Reusing an existing category that already has MAX_CATEGORY_CHILDREN (50) returns 400!
    mock.clear_requests();
    let (st_full, full_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "custom",
            "name": "overflow-channel",
            "kind": "text",
            "privacy_preset": "inherit_category",
            "create_parent_category": {
                "name": "Full Category",
                "private_to_staff": false
            }
        })),
    )
    .await;
    assert_eq!(st_full, StatusCode::BAD_REQUEST, "body={full_body}");
    assert!(
        full_body["error"].as_str().unwrap_or("").contains("50"),
        "expected 50-channel category limit error, got {full_body}"
    );
    assert!(
        mock.recorded_requests()
            .iter()
            .all(|r| !(r.method == "POST" && r.path.ends_with("/channels"))),
        "must not mutate Discord when reused category is at 50-channel limit"
    );

    // 3. Item #10: Reusing an existing private category (without bot overwrite) under `inherit_category`
    // computes overwrites AFTER resolving parent_id and injects bot non-lockout overwrite!
    mock.clear_requests();
    let (st_reuse, reuse_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "custom",
            "name": "staff-notes",
            "kind": "text",
            "privacy_preset": "inherit_category",
            "create_parent_category": {
                "name": "Private Staff",
                "private_to_staff": true
            }
        })),
    )
    .await;
    assert_eq!(st_reuse, StatusCode::CREATED, "body={reuse_body}");
    assert!(reuse_body["created_category"].is_null());
    assert_eq!(
        reuse_body["channel"]["parent_id"],
        cat_private_no_bot.to_string()
    );
    assert_eq!(reuse_body["channel"]["bot_can_view"], true);
    let reuse_posts: Vec<_> = mock
        .recorded_requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/channels"))
        .collect();
    assert_eq!(reuse_posts.len(), 1);
    let reuse_ows = reuse_posts[0].body["permission_overwrites"]
        .as_array()
        .expect("inherited permission_overwrites");
    assert!(
        overwrite_has_bits(reuse_ows, gid, 0, "deny", Permissions::VIEW_CHANNEL),
        "must inherit @everyone deny VIEW_CHANNEL: {reuse_ows:?}"
    );
    assert!(
        overwrite_has_bits(reuse_ows, bot_uid, 1, "allow", Permissions::VIEW_CHANNEL),
        "must inject bot non-lockout overwrite when reusing private category: {reuse_ows:?}"
    );

    // 4. Item #10: Creating a brand-new private parent category + `inherit_category` computes final
    // channel overwrites from the newly created category (including fallback staff role + bot allow).
    mock.clear_requests();
    let (st_new_cat, new_cat_body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "custom",
            "name": "new-staff-feed",
            "kind": "text",
            "privacy_preset": "inherit_category",
            "staff_role_ids": [],
            "create_parent_category": {
                "name": "Brand New Staff",
                "private_to_staff": true
            }
        })),
    )
    .await;
    assert_eq!(st_new_cat, StatusCode::CREATED, "body={new_cat_body}");
    let created_cat_id = new_cat_body["created_category"]["id"]
        .as_str()
        .expect("created_category.id");
    assert_eq!(new_cat_body["created_category"]["is_private"], true);
    assert_eq!(new_cat_body["channel"]["parent_id"], created_cat_id);
    assert_eq!(new_cat_body["channel"]["is_private"], true);
    assert_eq!(new_cat_body["channel"]["bot_can_view"], true);

    let new_cat_posts: Vec<_> = mock
        .recorded_requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path.ends_with("/channels"))
        .collect();
    assert_eq!(new_cat_posts.len(), 2);
    let child_ows = new_cat_posts[1].body["permission_overwrites"]
        .as_array()
        .expect("child inherited overwrites");
    assert!(overwrite_has_bits(
        child_ows,
        gid,
        0,
        "deny",
        Permissions::VIEW_CHANNEL
    ));
    assert!(overwrite_has_bits(
        child_ows,
        role_mod,
        0,
        "allow",
        Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES
    ));
    assert!(overwrite_has_bits(
        child_ows,
        bot_uid,
        1,
        "allow",
        Permissions::VIEW_CHANNEL
    ));
}

#[tokio::test]
async fn create_parent_category_enforces_bot_manage_roles_and_cat_diff_before_discord_mutation() {
    let pool = test_pool().await;
    let gid = SECONDARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Limited Bot Guild", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 1_540_000_000_000_000_001;
    let owner_uid: u64 = 1_540_000_000_000_000_002;
    let role_mod: u64 = 1_550_000_000_000_000_020;
    let role_bot_no_manage_roles: u64 = 1_550_000_000_000_000_050;
    let role_admin: u64 = 1_550_000_000_000_000_060;

    // Bot has MANAGE_CHANNELS + VIEW_CHANNEL + SEND_MESSAGES but deliberately LACKS MANAGE_ROLES!
    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Limited Bot Guild".to_string(),
            owner_id: owner_uid,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(gid, gid, "@everyone", 0, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_mod,
                    "Moderator",
                    15,
                    Permissions::MODERATE_MEMBERS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot_no_manage_roles,
                    "Limited Bot",
                    30,
                    Permissions::MANAGE_CHANNELS
                        | Permissions::VIEW_CHANNEL
                        | Permissions::SEND_MESSAGES
                        | Permissions::READ_MESSAGE_HISTORY,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(gid, bot_uid, "limited-bot", &[role_bot_no_manage_roles]),
                mock_discord_member(gid, owner_uid, "server-owner", &[]),
                mock_discord_member(gid, ADMIN_USER_ID, "guild-admin", &[role_admin]),
            ],
            channels: vec![],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-bot-guard", ADMIN_USER_ID, gid).await;
    let router = api::build_router(state.clone());

    mock.clear_requests();
    let (st, body) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "purpose": "custom",
            "name": "secret-log",
            "kind": "text",
            "privacy_preset": "inherit_category",
            "staff_role_ids": [role_mod.to_string()],
            "create_parent_category": {
                "name": "New Private Staff",
                "private_to_staff": true
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 not 502: {body}");
    assert!(
        mock.recorded_requests()
            .iter()
            .all(|r| !(r.method == "POST" && r.path.ends_with("/channels"))),
        "must not POST to Discord when bot lacks MANAGE_ROLES for parent category"
    );

    // Also test a bot that HAS MANAGE_ROLES + MANAGE_CHANNELS + VIEW_CHANNEL but LACKS SEND_MESSAGES
    // (which is required by cat_diff for staff_only overwrites).
    let gid2 = PRIMARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid2, "Partial Perms Bot Guild", None, true)
        .await
        .unwrap();
    let mock2 = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid2,
            name: "Partial Perms Bot Guild".to_string(),
            owner_id: owner_uid,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(gid2, gid2, "@everyone", 0, Permissions::empty(), false),
                mock_discord_role(
                    gid2,
                    role_mod,
                    "Moderator",
                    15,
                    Permissions::MODERATE_MEMBERS,
                    false,
                ),
                mock_discord_role(
                    gid2,
                    role_bot_no_manage_roles,
                    "Partial Bot",
                    30,
                    Permissions::MANAGE_CHANNELS
                        | Permissions::MANAGE_ROLES
                        | Permissions::VIEW_CHANNEL,
                    false,
                ),
                mock_discord_role(
                    gid2,
                    role_admin,
                    "Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(gid2, bot_uid, "partial-bot", &[role_bot_no_manage_roles]),
                mock_discord_member(gid2, owner_uid, "server-owner", &[]),
                mock_discord_member(gid2, ADMIN_USER_ID, "guild-admin", &[role_admin]),
            ],
            channels: vec![],
        }],
    )
    .await;
    mock2.attach_to(&state).await;
    let admin_cookie_2 =
        create_admin_cookie_for_guild(&state, "sess-onb-bot-guard-2", ADMIN_USER_ID, gid2).await;

    mock2.clear_requests();
    let (st2, body2) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/provision/channel",
        Some(&admin_cookie_2),
        Some(gid2),
        Some(json!({
            "purpose": "custom",
            "name": "secret-log-2",
            "kind": "text",
            "privacy_preset": "inherit_category",
            "staff_role_ids": [role_mod.to_string()],
            "create_parent_category": {
                "name": "New Private Staff 2",
                "private_to_staff": true
            }
        })),
    )
    .await;
    assert_eq!(
        st2,
        StatusCode::FORBIDDEN,
        "expected 403 for cat_diff violation: {body2}"
    );
    assert!(
        mock2
            .recorded_requests()
            .iter()
            .all(|r| !(r.method == "POST" && r.path.ends_with("/channels"))),
        "must not POST to Discord when bot lacks permission bits in cat_diff"
    );
}

#[tokio::test]
async fn grandfather_preview_and_execute_respect_unapproved_role_id_and_exclude_unapproved_role_alias()
 {
    let pool = test_pool().await;
    let gid = SECONDARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Grandfather Alias Guild", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 1_610_000_000_000_000_001;
    let owner_uid: u64 = 1_610_000_000_000_000_002;
    let m_existing: u64 = 1_610_000_000_000_000_101;
    let m_waiting: u64 = 1_610_000_000_000_000_102;
    let m_approved: u64 = 1_610_000_000_000_000_103;

    let role_unapproved: u64 = 1_620_000_000_000_000_005;
    let role_member: u64 = 1_620_000_000_000_000_010;
    let role_bot_top: u64 = 1_620_000_000_000_000_050;
    let role_admin: u64 = 1_620_000_000_000_000_060;

    // Deliberately do NOT save approval_unapproved_role_id in DB; pass it as an unsaved candidate!
    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Grandfather Alias Guild".to_string(),
            owner_id: owner_uid,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(gid, gid, "@everyone", 0, Permissions::VIEW_CHANNEL, false),
                mock_discord_role(
                    gid,
                    role_unapproved,
                    "Waiting Gate",
                    4,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_member,
                    "Community Member",
                    5,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot_top,
                    "Community Bot",
                    30,
                    RECOMMENDED_BOT_PERMISSIONS_FLAGS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(gid, bot_uid, "community-bot", &[role_bot_top]),
                mock_discord_member(gid, owner_uid, "server-owner", &[]),
                mock_discord_member(gid, ADMIN_USER_ID, "guild-admin", &[role_admin]),
                mock_discord_member(gid, m_existing, "Existing Member", &[]),
                mock_discord_member(gid, m_waiting, "Waiting Member", &[role_unapproved]),
                mock_discord_member(gid, m_approved, "Already Member", &[role_member]),
            ],
            channels: vec![],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-gf-alias", ADMIN_USER_ID, gid).await;
    let router = api::build_router(state.clone());

    // 1. Preview with unsaved `unapproved_role_id` + `exclude_unapproved_role: true` skips m_waiting.
    let (st_p1, p1) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather/preview",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "strategy": "grant_member_role",
            "member_role_id": role_member.to_string(),
            "unapproved_role_id": role_unapproved.to_string(),
            "exclude_unapproved_role": true
        })),
    )
    .await;
    assert_eq!(st_p1, StatusCode::OK, "body={p1}");
    assert_eq!(p1["hierarchy_ok"], true);
    assert_eq!(p1["skipped_unapproved"], 1);
    assert_eq!(p1["already_have_role"], 1);
    assert_eq!(p1["affected_members"], 1);

    // 2. Preview with `exclude_unapproved_role: false` alias includes m_waiting!
    let (st_p2, p2) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather/preview",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "strategy": "grant_member_role",
            "member_role_id": role_member.to_string(),
            "unapproved_role_id": role_unapproved.to_string(),
            "exclude_unapproved_role": false
        })),
    )
    .await;
    assert_eq!(st_p2, StatusCode::OK, "body={p2}");
    assert_eq!(p2["skipped_unapproved"], 0);
    assert_eq!(p2["affected_members"], 2);

    // 3. Execute instant cutoff with unsaved `unapproved_role_id` + `exclude_unapproved_role: true`
    // marks only m_existing + m_approved (2), excluding m_waiting!
    let (st_ex, ex) = send_json(
        &router,
        Method::POST,
        "/api/onboarding/grandfather",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "strategy": "set_cutoff_only",
            "member_role_id": role_member.to_string(),
            "unapproved_role_id": role_unapproved.to_string(),
            "exclude_unapproved_role": true
        })),
    )
    .await;
    assert_eq!(st_ex, StatusCode::OK, "body={ex}");
    assert_eq!(ex["marked_approved_count"], 2);
}

#[tokio::test]
async fn guild_role_meta_staff_tag_and_member_donation_status_names_are_returned() {
    let pool = test_pool().await;
    let gid = PRIMARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Maple Creek Discord", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, gid).await.unwrap();

    let bot_uid: u64 = 1_710_000_000_000_000_001;
    let owner_uid: u64 = 1_710_000_000_000_000_002;
    let member_uid: u64 = 1_710_000_000_000_000_101;

    let role_unapproved: u64 = 1_720_000_000_000_000_001;
    let role_new_in_town: u64 = 1_720_000_000_000_000_002;
    let role_member: u64 = 1_720_000_000_000_000_003;
    let role_welcome_wagon: u64 = 1_720_000_000_000_000_004;
    let role_mod: u64 = 1_720_000_000_000_000_005;
    let role_splatted: u64 = 1_720_000_000_000_000_006;
    let role_plain: u64 = 1_720_000_000_000_000_007;
    let role_bot_top: u64 = 1_720_000_000_000_000_050;
    let role_admin: u64 = 1_720_000_000_000_000_060;

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Maple Creek Discord".to_string(),
            owner_id: owner_uid,
            features: vec![],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(gid, gid, "@everyone", 0, Permissions::VIEW_CHANNEL, false),
                mock_discord_role(
                    gid,
                    role_unapproved,
                    "Front Porch",
                    2,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_new_in_town,
                    "Fresh Faces",
                    3,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_member,
                    "Neighbors",
                    4,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_welcome_wagon,
                    "Greeters",
                    5,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_mod,
                    "Stewards",
                    6,
                    Permissions::MODERATE_MEMBERS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_splatted,
                    "Tomato Target",
                    7,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(gid, role_plain, "Book Club", 8, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_bot_top,
                    "Community Bot",
                    30,
                    RECOMMENDED_BOT_PERMISSIONS_FLAGS,
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_admin,
                    "Admin",
                    40,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(gid, bot_uid, "community-bot", &[role_bot_top]),
                mock_discord_member(gid, owner_uid, "server-owner", &[]),
                mock_discord_member(gid, ADMIN_USER_ID, "guild-admin", &[role_admin]),
                mock_discord_member(gid, member_uid, "regular-member", &[role_member]),
            ],
            channels: vec![],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), gid.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    let admin_cookie =
        create_admin_cookie_for_guild(&state, "sess-onb-meta-admin", ADMIN_USER_ID, gid).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "sess-onb-meta-member", member_uid, true).await;
    let member_hashed = db::sessions::hash_session_token("sess-onb-meta-member");
    db::sessions::upsert_session_guild_access(
        &pool,
        &member_hashed,
        gid,
        false,
        false,
        false,
        true,
    )
    .await
    .unwrap();

    let router = api::build_router(state.clone());

    // Configure custom mapped roles (Item #12).
    let (st_cfg, cfg_body) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({
            "approval_unapproved_role_id": role_unapproved.to_string(),
            "welcome_new_in_town_role_id": role_new_in_town.to_string(),
            "approval_member_role_id": role_member.to_string(),
            "welcome_wagon_role_id": role_welcome_wagon.to_string(),
            "flag_moderator_role_ids": [role_mod.to_string()],
            "tomato_splatted_role_id": role_splatted.to_string()
        })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK, "body={cfg_body}");

    // 1. Item #12: GET /api/guild/metadata exposes staff_tag on every mapped role!
    let (st_meta, meta) = send_json(
        &router,
        Method::GET,
        "/api/guild/metadata?fresh=true",
        Some(&admin_cookie),
        Some(gid),
        None,
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK, "body={meta}");
    let roles = meta["roles"].as_array().expect("roles array");
    let tag_for = |rid: u64| -> Option<String> {
        let rid_str = rid.to_string();
        roles
            .iter()
            .find(|r| r["id"].as_str() == Some(rid_str.as_str()))
            .and_then(|r| r["staff_tag"].as_str().map(str::to_string))
    };
    assert_eq!(tag_for(role_unapproved).as_deref(), Some("unapproved"));
    assert_eq!(tag_for(role_new_in_town).as_deref(), Some("new_in_town"));
    assert_eq!(tag_for(role_member).as_deref(), Some("member"));
    assert_eq!(
        tag_for(role_welcome_wagon).as_deref(),
        Some("welcome_wagon")
    );
    assert_eq!(tag_for(role_mod).as_deref(), Some("moderator"));
    assert_eq!(tag_for(role_splatted).as_deref(), Some("splatted"));
    assert_eq!(tag_for(role_plain), None);

    // 2. Item #13: GET /api/member/donations/status returns guild_name and organization_name!
    let (st_don1, don1) = send_json(
        &router,
        Method::GET,
        &format!("/api/member/donations/status?guild_id={gid}"),
        Some(&member_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_don1, StatusCode::OK, "body={don1}");
    assert_eq!(don1["guild_id"], gid.to_string());
    assert_eq!(don1["guild_name"], "Maple Creek Discord");
    assert_eq!(don1["organization_name"], "Maple Creek Discord");

    // Updating organization_name in config updates organization_name while preserving guild_name.
    let (st_org, org_body) = send_json(
        &router,
        Method::PUT,
        "/api/config",
        Some(&admin_cookie),
        Some(gid),
        Some(json!({ "organization_name": "Maple Creek Mutual Aid" })),
    )
    .await;
    assert_eq!(st_org, StatusCode::OK, "body={org_body}");

    let (st_don2, don2) = send_json(
        &router,
        Method::GET,
        &format!("/api/member/donations/status?guild_id={gid}"),
        Some(&member_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_don2, StatusCode::OK, "body={don2}");
    assert_eq!(don2["guild_name"], "Maple Creek Discord");
    assert_eq!(don2["organization_name"], "Maple Creek Mutual Aid");
}

#[tokio::test]
async fn audit_only_skips_live_join_onboarding_and_instant_cutoff_grants_veteran_access_and_supporter_role()
 {
    use chrono::{Duration, Utc};
    use serenity::model::Timestamp;
    use serenity::model::id::GuildId;
    use wlm_discord_bot::bot::approval::{
        OnboardOutcome, is_member_approved_for_community, onboard_unapproved_member,
    };
    use wlm_discord_bot::bot::donations::roles::grant_supporter_role_and_notify;
    use wlm_discord_bot::db::donations::DonationSettingsUpdate;
    use wlm_discord_bot::db::settings::UpdateGuildSettings;

    let pool = test_pool().await;
    let gid = SECONDARY_GUILD_ID;
    db::guilds::upsert_guild(&pool, gid, "Veteran Community", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, gid).await.unwrap();

    let bot_uid: u64 = 1_430_000_000_000_000_001;
    let owner_uid: u64 = 1_430_000_000_000_000_002;
    let veteran_uid: u64 = 1_430_000_000_000_000_010;
    let unapproved_veteran_uid: u64 = 1_430_000_000_000_000_011;
    let newcomer_uid: u64 = 1_430_000_000_000_000_012;

    let role_bot_top: u64 = 1_430_000_000_000_000_190;
    let role_supporter: u64 = 1_430_000_000_000_000_120;
    let role_vip: u64 = 1_430_000_000_000_000_115;
    let role_member: u64 = 1_430_000_000_000_000_110;
    let role_unapproved: u64 = 1_430_000_000_000_000_105;
    let ch_waiting_room: u64 = 1_430_000_000_000_000_201;

    let now = Utc::now();
    let cutoff = now - Duration::days(1);
    let veteran_ts =
        Timestamp::from_unix_timestamp((cutoff - Duration::days(30)).timestamp()).unwrap();
    let newcomer_ts =
        Timestamp::from_unix_timestamp((cutoff + Duration::minutes(10)).timestamp()).unwrap();

    let mut veteran = mock_discord_member(gid, veteran_uid, "veteran", &[role_vip]);
    veteran.joined_at = Some(veteran_ts);
    let mut unapproved_veteran = mock_discord_member(
        gid,
        unapproved_veteran_uid,
        "unapproved-vet",
        &[role_unapproved],
    );
    unapproved_veteran.joined_at = Some(veteran_ts);
    let mut newcomer = mock_discord_member(gid, newcomer_uid, "newcomer", &[]);
    newcomer.joined_at = Some(newcomer_ts);

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: gid,
            name: "Veteran Community".into(),
            owner_id: owner_uid,
            rules_channel_id: None,
            features: vec!["COMMUNITY".into()],
            roles: vec![
                mock_discord_role(gid, gid, "@everyone", 0, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_unapproved,
                    "Unapproved",
                    1,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(gid, role_member, "Member", 2, Permissions::empty(), false),
                mock_discord_role(gid, role_vip, "VIP", 3, Permissions::empty(), false),
                mock_discord_role(
                    gid,
                    role_supporter,
                    "Supporter",
                    5,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    gid,
                    role_bot_top,
                    "WLMNOP",
                    50,
                    Permissions::ADMINISTRATOR,
                    true,
                ),
            ],
            members: vec![
                mock_discord_member(gid, bot_uid, "wlm-bot", &[role_bot_top]),
                veteran.clone(),
                unapproved_veteran.clone(),
                newcomer.clone(),
            ],
            channels: vec![mock_discord_channel(
                gid,
                ch_waiting_room,
                ChannelType::Text,
                "waiting-room",
                None,
                0,
                vec![],
            )],
        }],
    )
    .await;

    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), gid.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    mock.attach_to(&state).await;

    // 1. Configure Waiting Room in `audit_only` mode: live join must be Skipped with ZERO API calls.
    db::settings::upsert_guild_settings(
        &pool,
        gid,
        &UpdateGuildSettings {
            approval_enabled: Some(true),
            approval_waiting_room_channel_id: Some(ch_waiting_room),
            approval_unapproved_role_id: Some(role_unapproved),
            approval_member_role_id: Some(role_member),
            approval_existing_member_policy: Some("audit_only".to_string()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(gid);
    assert!(state.guild_config(gid).await.approval_ready());

    let handle = mock.handle();
    let audit_outcome = onboard_unapproved_member(
        &handle.http,
        &handle.cache,
        &newcomer,
        &state,
        "Live join in audit_only mode",
    )
    .await;
    assert_eq!(audit_outcome, OnboardOutcome::Skipped);
    assert!(
        mock.recorded_requests().is_empty(),
        "audit_only must perform zero Discord API mutations on live join: {:?}",
        mock.recorded_requests()
    );

    // 2. Switch to Instant Cutoff (`new_joins_only` + explicit `approval_grandfathered_before`):
    db::settings::upsert_guild_settings(
        &pool,
        gid,
        &UpdateGuildSettings {
            approval_enabled: Some(true),
            approval_waiting_room_channel_id: Some(ch_waiting_room),
            approval_unapproved_role_id: Some(role_unapproved),
            approval_member_role_id: Some(role_member),
            approval_existing_member_policy: Some("new_joins_only".to_string()),
            approval_grandfathered_before: Some(Some(cutoff.to_rfc3339())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(gid);
    let gcfg = state.guild_config(gid).await;

    // Community access gate honors grandfathering cutoff without weakening @Unapproved / post-cutoff blocks.
    assert!(
        is_member_approved_for_community(
            &handle.cache,
            GuildId::new(gid),
            &veteran,
            &state.config,
            &gcfg
        )
        .is_ok()
    );
    assert!(
        is_member_approved_for_community(
            &handle.cache,
            GuildId::new(gid),
            &unapproved_veteran,
            &state.config,
            &gcfg,
        )
        .is_err()
    );
    assert!(
        is_member_approved_for_community(
            &handle.cache,
            GuildId::new(gid),
            &newcomer,
            &state.config,
            &gcfg
        )
        .is_err()
    );

    // @Supporter role grant succeeds for grandfathered veteran, defers @Unapproved & post-cutoff newcomer.
    let donation_settings = db::donations::upsert_settings(
        &pool,
        gid,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: "https://givebutter.com/example".to_string(),
            supporter_role_id: Some(role_supporter),
            alert_channel_id: None,
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: false,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();
    let hash_secret = "existing-server-onboarding-supporter-test-secret-0123456789";
    let vet_link = db::donations::create_or_reactivate_admin_link(
        &pool,
        gid,
        veteran_uid,
        "veteran@example.org",
        owner_uid,
        true,
        hash_secret,
    )
    .await
    .unwrap();
    let unapp_link = db::donations::create_or_reactivate_admin_link(
        &pool,
        gid,
        unapproved_veteran_uid,
        "unapproved-vet@example.org",
        owner_uid,
        true,
        hash_secret,
    )
    .await
    .unwrap();
    let new_link = db::donations::create_or_reactivate_admin_link(
        &pool,
        gid,
        newcomer_uid,
        "newcomer@example.org",
        owner_uid,
        true,
        hash_secret,
    )
    .await
    .unwrap();

    assert!(
        grant_supporter_role_and_notify(
            &state,
            gid,
            veteran_uid,
            vet_link.link.id,
            &donation_settings,
            "Grandfathered veteran supporter grant",
        )
        .await
    );
    assert!(
        !grant_supporter_role_and_notify(
            &state,
            gid,
            unapproved_veteran_uid,
            unapp_link.link.id,
            &donation_settings,
            "Unapproved veteran must stay deferred",
        )
        .await
    );
    assert!(
        !grant_supporter_role_and_notify(
            &state,
            gid,
            newcomer_uid,
            new_link.link.id,
            &donation_settings,
            "Post-cutoff newcomer must stay deferred",
        )
        .await
    );

    // Live join onboarding in `new_joins_only` assigns @Unapproved cleanly.
    mock.clear_requests();
    let live_outcome = onboard_unapproved_member(
        &handle.http,
        &handle.cache,
        &newcomer,
        &state,
        "Live join in new_joins_only mode",
    )
    .await;
    assert_eq!(live_outcome, OnboardOutcome::Applied);
    assert!(
        mock.recorded_requests().iter().any(|r| {
            r.method == "PUT"
                && r.path
                    .contains(&format!("/members/{newcomer_uid}/roles/{role_unapproved}"))
        }),
        "new_joins_only should assign @Unapproved on live join"
    );
}

#[tokio::test]
async fn claim_verification_email_uses_claiming_guild_organization_name_not_primary() {
    use axum::Json;
    use axum::routing::post;
    use wlm_discord_bot::bot::donations::email::send_claim_verification_email;
    use wlm_discord_bot::db::settings::UpdateGuildSettings;

    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, PRIMARY_GUILD_ID, "Primary HQ Server", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, PRIMARY_GUILD_ID)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, SECONDARY_GUILD_ID, "Cedar Grove Server", None, true)
        .await
        .unwrap();

    db::settings::upsert_guild_settings(
        &pool,
        PRIMARY_GUILD_ID,
        &UpdateGuildSettings {
            organization_name: Some(Some("Primary Network HQ".to_string())),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::settings::upsert_guild_settings(
        &pool,
        SECONDARY_GUILD_ID,
        &UpdateGuildSettings {
            organization_name: Some(Some("Cedar Grove Mutual Aid".to_string())),
            ..Default::default()
        },
    )
    .await
    .unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let mock_resend = axum::Router::new().route(
        "/emails",
        post(move |Json(payload): Json<Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(payload);
                (StatusCode::OK, Json(json!({ "id": "re_guild_org_1" })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let _mock_server = common::AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_resend).await;
    }));

    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), PRIMARY_GUILD_ID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-sha512-derivation".into(),
    );
    env.insert("RESEND_API_KEY".into(), "re_test_key".into());
    env.insert("RESEND_API_BASE_URL".into(), format!("http://{mock_addr}"));
    env.insert(
        "DONATION_EMAIL_FROM".into(),
        "Supporters <supporters@example.org>".into(),
    );
    let mut state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();

    // Claiming from SECONDARY_GUILD_ID must use Cedar Grove Mutual Aid (never Primary Network HQ!).
    let provider = send_claim_verification_email(
        &state,
        SECONDARY_GUILD_ID,
        "member@example.org",
        "654321",
        15,
    )
    .await
    .unwrap();
    assert_eq!(provider, "resend");

    let secondary_email = rx.recv().await.expect("secondary guild email captured");
    let subject = secondary_email["subject"].as_str().unwrap();
    let text = secondary_email["text"].as_str().unwrap();
    let html = secondary_email["html"].as_str().unwrap();
    assert!(
        subject.contains("Cedar Grove Mutual Aid"),
        "expected secondary org in subject, got: {subject}"
    );
    assert!(
        text.contains("Cedar Grove Mutual Aid") && html.contains("Cedar Grove Mutual Aid"),
        "expected secondary org in body: text={text}"
    );
    assert!(
        !subject.contains("Primary Network HQ")
            && !text.contains("Primary Network HQ")
            && !html.contains("Primary Network HQ"),
        "primary guild org leaked into secondary guild verification email: {secondary_email}"
    );

    // Claiming from PRIMARY_GUILD_ID still resolves Primary Network HQ cleanly.
    send_claim_verification_email(
        &state,
        PRIMARY_GUILD_ID,
        "primary@example.org",
        "123456",
        15,
    )
    .await
    .unwrap();
    let primary_email = rx.recv().await.expect("primary guild email captured");
    assert!(
        primary_email["subject"]
            .as_str()
            .unwrap()
            .contains("Primary Network HQ")
    );
}

#[tokio::test]
async fn handoff_rolls_back_approvals_cutoff_and_live_mode_together() {
    let pool = test_pool().await;
    let gid = 718;
    db::settings::set_rehearsal_mode(&pool, gid, true)
        .await
        .unwrap();
    let members = [750_u64, 751];
    let cutoff = Some(("2026-12-11T00:00:00Z", "new_joins_only", &members[..]));
    for (table, rule) in [
        ("users", "CHECK (user_id <> 751)"),
        (
            "guilds",
            "CHECK (guild_id <> 718 OR setup_completed_at IS NULL)",
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} ADD CONSTRAINT fail_handoff {rule}"
        )))
        .execute(&pool)
        .await
        .unwrap();
        db::onboarding::backfill::commit_handoff(&pool, gid, cutoff, true, true)
            .await
            .expect_err("a rejected write must abort cutover");
        let settings = db::settings::get_guild_settings(&pool, gid)
            .await
            .unwrap()
            .unwrap();
        assert!(settings.rehearsal_mode);
        assert!(settings.approval_grandfathered_before.is_none());
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE guild_id=718 AND is_approved")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(count, 0);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER TABLE {table} DROP CONSTRAINT fail_handoff"
        )))
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(
        db::onboarding::backfill::commit_handoff(&pool, gid, cutoff, true, true)
            .await
            .unwrap(),
        2
    );
    let settings = db::settings::get_guild_settings(&pool, gid)
        .await
        .unwrap()
        .unwrap();
    assert!(!settings.rehearsal_mode);
    assert!(settings.approval_grandfathered_before.is_some());
    assert!(
        db::guilds::get_guild(&pool, gid)
            .await
            .unwrap()
            .unwrap()
            .setup_completed_at
            .is_some()
    );
}

#[tokio::test]
async fn backfill_restores_confirmed_work_without_regrant_or_overwriting_cancellation() {
    use db::onboarding::backfill::{self, GrantOutcome};
    let pool = test_pool().await;
    let gid = 725;
    let members: Vec<_> = (1001..=1021_u64).collect();
    let job = NewBackfillJob {
        id: "test_resume",
        guild_id: gid,
        job_type: "grant_member_role",
        role_id: 3000,
        cutoff_before: Some("2026-12-11T00:00:00Z"),
        total_targets: 21,
        created_by: None,
    };
    backfill::enqueue_backfill(&pool, &job, "new_joins_only", &members, true, None)
        .await
        .unwrap();
    sqlx::query("ALTER TABLE users ADD CONSTRAINT reject_one CHECK (user_id <> 1011)")
        .execute(&pool)
        .await
        .unwrap();
    for user in &members {
        let target = backfill::claim_target(&pool).await.unwrap().unwrap();
        assert_eq!(target.user_id, *user as i64);
        assert!(backfill::can_dispatch(&pool, &target).await.unwrap());
        if *user == 1011 {
            backfill::record_target(&pool, &target, GrantOutcome::Granted)
                .await
                .expect_err("approval failed");
        } else {
            assert!(
                backfill::record_target(&pool, &target, GrantOutcome::Granted)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
    let running = backfill::get_job(&pool, gid, job.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(running.pending_approvals, 1);
    assert_eq!(
        (
            running.status.as_str(),
            running.processed,
            running.succeeded
        ),
        ("running", 20, 20)
    );
    assert!(backfill::claim_target(&pool).await.unwrap().is_none());
    sqlx::query("ALTER TABLE users DROP CONSTRAINT reject_one")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE onboarding_backfill_targets SET lease_until=NOW() - INTERVAL '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let recovered = backfill::claim_target(&pool).await.unwrap().unwrap();
    assert_eq!(recovered.user_id, 1011);
    assert!(recovered.role_confirmed);
    assert!(!backfill::can_dispatch(&pool, &recovered).await.unwrap());
    let finished = backfill::record_target(&pool, &recovered, GrantOutcome::Granted)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            finished.status.as_str(),
            finished.processed,
            finished.succeeded
        ),
        ("completed", 21, 21)
    );
    let approved: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE guild_id=725 AND is_approved")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(approved, 21);
    assert!(
        backfill::record_target(&pool, &recovered, GrantOutcome::Granted)
            .await
            .unwrap()
            .is_none()
    );

    let job = NewBackfillJob {
        id: "test_cancel",
        total_targets: 3,
        ..job
    };
    backfill::enqueue_backfill(
        &pool,
        &job,
        "new_joins_only",
        &[2010, 2011, 2012],
        true,
        None,
    )
    .await
    .unwrap();
    let erased = backfill::claim_target(&pool).await.unwrap().unwrap();
    let delivered = backfill::claim_target(&pool).await.unwrap().unwrap();
    backfill::cancel_job(&pool, gid, job.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!backfill::can_dispatch(&pool, &delivered).await.unwrap());
    db::privacy::execute_member_erasure(&pool, erased.user_id as u64)
        .await
        .unwrap();
    backfill::record_target(&pool, &erased, GrantOutcome::Granted)
        .await
        .unwrap();
    backfill::record_target(&pool, &delivered, GrantOutcome::Granted)
        .await
        .unwrap();
    assert!(
        backfill::finish_job(&pool, job.id, "completed", 3, 3, 0, 0, None)
            .await
            .unwrap()
            .is_none()
    );
    let final_job = backfill::get_job(&pool, gid, job.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (final_job.status.as_str(), final_job.succeeded),
        ("cancelled", 1)
    );
    let users: Vec<i64> =
        sqlx::query_scalar("SELECT user_id FROM users WHERE guild_id=725 AND user_id>=2010")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(users, vec![delivered.user_id]);
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM onboarding_backfill_targets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending, 0);
}
