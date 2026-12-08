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
    MockDiscordGuildSpec, MockDiscordServer, create_signed_session_cookie, mock_discord_channel,
    mock_discord_member, mock_discord_role, test_pool,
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
            "welcome_new_in_town_role_id": created_role_id,
            "approval_unapproved_role_id": role_admin.to_string()
        })),
    )
    .await;
    assert_eq!(st_cfg_save, StatusCode::OK, "body={cfg_save}");
    // Picking role_admin (above bot) emits a non-blocking hierarchy warning!
    let warnings = cfg_save["warnings"].as_array().unwrap();
    assert!(
        warnings.iter().any(|w| w
            .as_str()
            .unwrap_or("")
            .contains("above the bot's highest role")),
        "expected hierarchy warning for role above bot, got {warnings:?}"
    );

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
