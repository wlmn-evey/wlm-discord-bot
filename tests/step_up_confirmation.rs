mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::channel::ChannelType;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_member_session_cookie,
    create_signed_session_cookie, mock_discord_channel, mock_discord_member, mock_discord_role,
    test_pool,
};
use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::AdminAuditFilter;
use wlm_discord_bot::db::privacy::{self, PrivacyScope};
use wlm_discord_bot::db::step_up::{self, StepUpAction, StepUpError};
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 1_382_491_029_384_800_101;
const GUILD_B: u64 = 1_382_491_029_384_800_102;
const ADMIN_1_UID: u64 = 900_000_000_000_800_001;
const ADMIN_2_UID: u64 = 900_000_000_000_800_002;
const MOD_UID: u64 = 900_000_000_000_800_003;
const MEMBER_UID: u64 = 900_000_000_000_800_004;

fn build_test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert("ALLOWED_GUILD_IDS".into(), format!("{GUILD_A},{GUILD_B}"));
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-step-up-confirm-0123456789abcdef0123456789".into(),
    );
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn send_req(
    router: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    step_up_token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if let Some(tok) = step_up_token {
        builder = builder.header(STEP_UP_TOKEN_HEADER, tok);
    }
    let req = match body {
        Some(json_val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, parsed)
}

async fn request_step_up_via_api(
    router: &axum::Router,
    uri: &str,
    cookie: &str,
    action_type: &str,
    target_id: &str,
) -> String {
    let (status, body) = send_req(
        router,
        Method::POST,
        uri,
        Some(cookie),
        None,
        Some(json!({
            "action_type": action_type,
            "target_id": target_id,
        })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "step-up request should succeed: {body}"
    );
    assert_eq!(body["action_type"], action_type);
    assert_eq!(body["target_id"], target_id);
    assert_eq!(body["ttl_seconds"], 300);
    assert_eq!(body["header_name"], "X-WLM-Step-Up-Token");
    body["confirmation_token"]
        .as_str()
        .expect("confirmation_token string")
        .to_string()
}

#[tokio::test]
async fn step_up_issuance_enforces_admin_rbac_sha256_hashing_audit_and_rate_limit() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Step-Up Guild A", None, true)
        .await
        .unwrap();
    let state = build_test_state(pool.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "su-adm-1", ADMIN_1_UID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "su-mod-1", MOD_UID, false, true, false).await;
    let member_cookie =
        create_signed_member_session_cookie(&state, "su-mem-1", MEMBER_UID, true).await;

    let router = api::build_router(state);
    let payload = json!({
        "action_type": "role_delete",
        "target_id": "200000000000000010",
    });

    // Unauthenticated, Member, and Moderator callers are rejected.
    let (st_unauth, _) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        None,
        None,
        Some(payload.clone()),
    )
    .await;
    assert_eq!(st_unauth, StatusCode::UNAUTHORIZED);

    let (st_member, _) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        Some(&member_cookie),
        None,
        Some(payload.clone()),
    )
    .await;
    assert_eq!(st_member, StatusCode::FORBIDDEN);

    let (st_mod, _) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        Some(&mod_cookie),
        None,
        Some(payload.clone()),
    )
    .await;
    assert_eq!(st_mod, StatusCode::FORBIDDEN);

    // Invalid action_type and malformed target_id return 400.
    let (st_bad_action, bad_action_body) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        Some(&admin_cookie),
        None,
        Some(json!({ "action_type": "unknown_action", "target_id": "123456789012345678" })),
    )
    .await;
    assert_eq!(st_bad_action, StatusCode::BAD_REQUEST);
    assert_eq!(bad_action_body["code"], "invalid_action_type");

    let (st_bad_target, bad_target_body) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        Some(&admin_cookie),
        None,
        Some(json!({ "action_type": "role_delete", "target_id": "not-a-snowflake" })),
    )
    .await;
    assert_eq!(st_bad_target, StatusCode::BAD_REQUEST);
    assert_eq!(bad_target_body["code"], "invalid_target_id");

    // Admin request succeeds and stores ONLY SHA-256 hash in PostgreSQL (never plaintext).
    let raw_token = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "role_delete",
        "200000000000000010",
    )
    .await;
    assert_eq!(raw_token.len(), 64);

    let expected_hash = step_up::hash_step_up_token(&raw_token);
    let stored_hashes: Vec<String> = sqlx::query_scalar(
        "SELECT token_hash FROM step_up_confirmation_tokens WHERE guild_id = $1",
    )
    .bind(GUILD_A as i64)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(stored_hashes, vec![expected_hash.clone()]);
    assert!(
        !stored_hashes.contains(&raw_token),
        "plaintext step-up token must NEVER be persisted in PostgreSQL"
    );

    // Audit log records request without leaking plaintext token or hash.
    let (audit_rows, _, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            category: Some("security"),
            action: Some("security.step_up_requested"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(audit_rows.len(), 1);
    let audit_serialized = format!("{:?}", audit_rows[0]);
    assert!(!audit_serialized.contains(&raw_token));
    assert!(!audit_serialized.contains(&expected_hash));

    // Rate limiting kicks in after 15 requests per 5-minute window.
    // (1 valid + 2 bad-input requests already consumed 3 slots, so 12 more succeed and the next hits 429.)
    for _ in 0..12 {
        let (st, _) = send_req(
            &router,
            Method::POST,
            "/api/admin/step-up/request",
            Some(&admin_cookie),
            None,
            Some(payload.clone()),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st_rl, rl_body) = send_req(
        &router,
        Method::POST,
        "/api/admin/step-up/request",
        Some(&admin_cookie),
        None,
        Some(payload),
    )
    .await;
    assert_eq!(st_rl, StatusCode::TOO_MANY_REQUESTS, "{rl_body}");
    assert_eq!(rl_body["code"], "rate_limited");
}

#[tokio::test]
async fn step_up_enforces_single_use_concurrent_race_binding_and_ttl_expiry() {
    let pool = test_pool().await;
    let now = Utc::now();

    // 1. Cross-guild, cross-actor, cross-action, and cross-target binding rejections.
    let challenge = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        StepUpAction::RoleDelete,
        "200000000000000099",
        now,
    )
    .await
    .unwrap();

    // Wrong guild
    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_B,
            ADMIN_1_UID,
            StepUpAction::RoleDelete,
            "200000000000000099",
            &challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));

    // Wrong actor
    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_A,
            ADMIN_2_UID,
            StepUpAction::RoleDelete,
            "200000000000000099",
            &challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));

    // Wrong action_type
    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_A,
            ADMIN_1_UID,
            StepUpAction::ChannelDelete,
            "200000000000000099",
            &challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));

    // Wrong target_id
    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_A,
            ADMIN_1_UID,
            StepUpAction::RoleDelete,
            "200000000000000088",
            &challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));

    // Exact match succeeds once; immediate replay fails.
    let consumed = step_up::consume_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        StepUpAction::RoleDelete,
        "200000000000000099",
        &challenge.confirmation_token,
        now,
    )
    .await
    .expect("exact matching token should succeed once");
    assert_eq!(consumed.action_type, StepUpAction::RoleDelete);
    assert_eq!(consumed.target_id, "200000000000000099");

    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_A,
            ADMIN_1_UID,
            StepUpAction::RoleDelete,
            "200000000000000099",
            &challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));

    // 2. Concurrent replay race: 8 parallel consumers racing on one token -> strictly 1 winner.
    let race_challenge = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        StepUpAction::SessionRevoke,
        "900000000000800099",
        now,
    )
    .await
    .unwrap();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let p = pool.clone();
        let tok = race_challenge.confirmation_token.clone();
        handles.push(tokio::spawn(async move {
            step_up::consume_step_up_token(
                &p,
                GUILD_A,
                ADMIN_1_UID,
                StepUpAction::SessionRevoke,
                "900000000000800099",
                &tok,
                now,
            )
            .await
            .is_ok()
        }));
    }
    let mut successes = 0usize;
    for h in handles {
        if h.await.unwrap() {
            successes += 1;
        }
    }
    assert_eq!(
        successes, 1,
        "atomic single-use consumption must allow strictly one winner under concurrent replay"
    );

    // 3. TTL expiry rejection (issued 6 minutes ago, TTL is 5 minutes).
    let expired_challenge = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        StepUpAction::PrivacyErasure,
        "77",
        now - Duration::minutes(6),
    )
    .await
    .unwrap();
    assert!(matches!(
        step_up::consume_step_up_token(
            &pool,
            GUILD_A,
            ADMIN_1_UID,
            StepUpAction::PrivacyErasure,
            "77",
            &expired_challenge.confirmation_token,
            now,
        )
        .await,
        Err(StepUpError::InvalidOrExpired)
    ));
}

#[tokio::test]
async fn step_up_guards_privacy_erasure_and_admin_session_revocation_end_to_end() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Guard Guild A", None, true)
        .await
        .unwrap();
    let state = build_test_state(pool.clone());

    let admin_cookie =
        create_signed_session_cookie(&state, "su-guard-adm", ADMIN_1_UID, true, true, true).await;

    // Seed member XP and verified erasure DSR.
    db::levels::set_user_xp(&pool, MEMBER_UID, GUILD_A, 250)
        .await
        .unwrap();
    let (dsr, _) = privacy::submit_dsr(
        &pool,
        GUILD_A,
        MEMBER_UID,
        Some("member_one"),
        "erasure",
        Some("Please erase my data"),
    )
    .await
    .unwrap();
    privacy::verify_dsr_identity_with_audit(&pool, GUILD_A, dsr.id, ADMIN_1_UID)
        .await
        .unwrap();

    let router = api::build_router(state);

    // 1a. Non-destructive erasure preview (confirm=false) works WITHOUT step-up.
    let (st_preview, preview_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=false", dsr.id),
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_preview, StatusCode::OK, "{preview_body}");
    assert_eq!(preview_body["executed"], false);

    // 1b. Destructive erasure (confirm=true) without token -> 428 step_up_required, data intact.
    let (st_req, req_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr.id),
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(st_req, StatusCode::PRECONDITION_REQUIRED, "{req_body}");
    assert_eq!(req_body["code"], "step_up_required");
    assert_eq!(req_body["action_type"], "privacy_erasure");
    assert_eq!(req_body["target_id"], dsr.id.to_string());
    assert!(
        db::levels::get_user(&pool, MEMBER_UID, GUILD_A)
            .await
            .unwrap()
            .is_some(),
        "member XP must remain untouched when step-up is missing"
    );

    // 1c. Invalid token -> 409 step_up_invalid + security.step_up_rejected audit log.
    let (st_bad, bad_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr.id),
        Some(&admin_cookie),
        Some("invalid-token-0000"),
        None,
    )
    .await;
    assert_eq!(st_bad, StatusCode::CONFLICT, "{bad_body}");
    assert_eq!(bad_body["code"], "step_up_invalid");

    // 1d. Valid step-up token -> 200 OK, member erased, security.step_up_confirmed logged.
    let erase_token = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "privacy_erasure",
        &dsr.id.to_string(),
    )
    .await;
    let (st_ok, ok_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/admin/privacy/dsrs/{}/execute?confirm=true", dsr.id),
        Some(&admin_cookie),
        Some(&erase_token),
        None,
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "{ok_body}");
    assert_eq!(ok_body["executed"], true);
    assert!(
        db::levels::get_user(&pool, MEMBER_UID, GUILD_A)
            .await
            .unwrap()
            .is_none()
    );

    // 2. Session revocation: re-create a victim session, require step-up, execute, reject replay.
    let victim_raw_sid = "su-guard-victim-2";
    let _victim_cookie = create_signed_session_cookie(
        &build_test_state(pool.clone()),
        victim_raw_sid,
        MEMBER_UID,
        false,
        true,
        false,
    )
    .await;

    let (st_sess_req, sess_req_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/admin/sessions/user/{MEMBER_UID}"),
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        st_sess_req,
        StatusCode::PRECONDITION_REQUIRED,
        "{sess_req_body}"
    );
    assert_eq!(sess_req_body["code"], "step_up_required");
    assert_eq!(sess_req_body["action_type"], "session_revoke");
    assert_eq!(sess_req_body["target_id"], MEMBER_UID.to_string());
    assert!(
        db::sessions::get_active_session(&pool, victim_raw_sid)
            .await
            .unwrap()
            .is_some()
    );

    let revoke_token = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "session_revoke",
        &MEMBER_UID.to_string(),
    )
    .await;
    let (st_sess_ok, sess_ok_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/admin/sessions/user/{MEMBER_UID}"),
        Some(&admin_cookie),
        Some(&revoke_token),
        None,
    )
    .await;
    assert_eq!(st_sess_ok, StatusCode::OK, "{sess_ok_body}");
    assert_eq!(sess_ok_body["revoked_count"], 1);
    assert!(
        db::sessions::get_active_session(&pool, victim_raw_sid)
            .await
            .unwrap()
            .is_none()
    );

    // Replaying the consumed revoke_token is rejected with 409 step_up_invalid.
    let (st_replay, replay_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/admin/sessions/user/{MEMBER_UID}"),
        Some(&admin_cookie),
        Some(&revoke_token),
        None,
    )
    .await;
    assert_eq!(st_replay, StatusCode::CONFLICT, "{replay_body}");
    assert_eq!(replay_body["code"], "step_up_invalid");

    // Verify audit entries exist and never contain plaintext tokens.
    let (confirmed_rows, _, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            category: Some("security"),
            action: Some("security.step_up_confirmed"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(confirmed_rows.len(), 2);
    let confirmed_json = format!("{confirmed_rows:?}");
    assert!(!confirmed_json.contains(&erase_token));
    assert!(!confirmed_json.contains(&revoke_token));

    let (rejected_rows, _, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            category: Some("security"),
            action: Some("security.step_up_rejected"),
            limit: 20,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(rejected_rows.len(), 2);
}

#[tokio::test]
async fn step_up_guards_role_studio_and_channels_studio_without_breaking_non_destructive_edits() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Studios Guild A", None, true)
        .await
        .unwrap();

    let bot_uid: u64 = 888_000_000_000_800_001;
    let role_bot: u64 = 888_000_000_000_800_010;
    let role_admin: u64 = 888_000_000_000_800_011;
    let role_regular: u64 = 888_000_000_000_800_012;
    let ch_delete_target: u64 = 888_000_000_000_800_020;

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: GUILD_A,
            name: "Studios Guild A".to_string(),
            owner_id: ADMIN_1_UID,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    GUILD_A,
                    GUILD_A,
                    "@everyone",
                    0,
                    Permissions::VIEW_CHANNEL,
                    false,
                ),
                mock_discord_role(
                    GUILD_A,
                    role_regular,
                    "Community Helper",
                    5,
                    Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    GUILD_A,
                    role_admin,
                    "Guild Admin",
                    30,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
                mock_discord_role(
                    GUILD_A,
                    role_bot,
                    "WLM Bot",
                    50,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(GUILD_A, bot_uid, "wlm-bot", &[role_bot]),
                mock_discord_member(GUILD_A, ADMIN_1_UID, "admin1", &[role_admin]),
            ],
            channels: vec![mock_discord_channel(
                GUILD_A,
                ch_delete_target,
                ChannelType::Text,
                "retire-me",
                None,
                1,
                vec![],
            )],
        }],
    )
    .await;

    let state = build_test_state(pool.clone());
    mock.attach_to(&state).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "su-studios-adm", ADMIN_1_UID, true, true, true).await;
    let router = api::build_router(state);

    // 1. Non-destructive PATCH /api/roles/{role_regular} (rename only) succeeds WITHOUT step-up.
    let (st_rename, rename_body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{role_regular}"),
        Some(&admin_cookie),
        None,
        Some(json!({ "name": "Community Guide" })),
    )
    .await;
    assert_eq!(st_rename, StatusCode::OK, "{rename_body}");

    // 2. Granting ADMINISTRATOR via PATCH /api/roles/{role_regular} requires step-up (428).
    mock.clear_requests();
    let (st_admin_428, admin_428_body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{role_regular}"),
        Some(&admin_cookie),
        None,
        Some(json!({
            "permissions": Permissions::ADMINISTRATOR.bits().to_string(),
            "confirm_administrator": true,
        })),
    )
    .await;
    assert_eq!(
        st_admin_428,
        StatusCode::PRECONDITION_REQUIRED,
        "{admin_428_body}"
    );
    assert_eq!(admin_428_body["code"], "step_up_required");
    assert_eq!(admin_428_body["action_type"], "role_grant_administrator");
    assert_eq!(admin_428_body["target_id"], role_regular.to_string());
    assert!(
        !mock.recorded_requests().iter().any(|r| r.method == "PATCH"),
        "missing step-up must block Discord PATCH"
    );

    let grant_tok = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "role_grant_administrator",
        &role_regular.to_string(),
    )
    .await;
    let (st_admin_ok, admin_ok_body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{role_regular}"),
        Some(&admin_cookie),
        Some(&grant_tok),
        Some(json!({
            "permissions": Permissions::ADMINISTRATOR.bits().to_string(),
            "confirm_administrator": true,
        })),
    )
    .await;
    assert_eq!(st_admin_ok, StatusCode::OK, "{admin_ok_body}");

    // 3. Creating a new role with ADMINISTRATOR requires step-up with target "create:<name>".
    let (st_create_428, create_428_body) = send_req(
        &router,
        Method::POST,
        "/api/roles",
        Some(&admin_cookie),
        None,
        Some(json!({
            "name": "Elevated Steward",
            "permissions": Permissions::ADMINISTRATOR.bits().to_string(),
            "confirm_administrator": true,
        })),
    )
    .await;
    assert_eq!(
        st_create_428,
        StatusCode::PRECONDITION_REQUIRED,
        "{create_428_body}"
    );
    assert_eq!(create_428_body["action_type"], "role_grant_administrator");
    assert_eq!(create_428_body["target_id"], "create:Elevated Steward");

    let create_tok = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "role_grant_administrator",
        "create:Elevated Steward",
    )
    .await;
    let (st_create_ok, create_ok_body) = send_req(
        &router,
        Method::POST,
        "/api/roles",
        Some(&admin_cookie),
        Some(&create_tok),
        Some(json!({
            "name": "Elevated Steward",
            "permissions": Permissions::ADMINISTRATOR.bits().to_string(),
            "confirm_administrator": true,
        })),
    )
    .await;
    assert_eq!(st_create_ok, StatusCode::CREATED, "{create_ok_body}");

    // 4. Deleting a role requires step-up (428 -> request -> 200 OK).
    mock.clear_requests();
    let (st_rdel_428, rdel_428_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/roles/{role_regular}?confirm=true"),
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        st_rdel_428,
        StatusCode::PRECONDITION_REQUIRED,
        "{rdel_428_body}"
    );
    assert_eq!(rdel_428_body["code"], "step_up_required");
    assert_eq!(rdel_428_body["action_type"], "role_delete");
    assert_eq!(rdel_428_body["target_id"], role_regular.to_string());
    assert!(
        !mock
            .recorded_requests()
            .iter()
            .any(|r| r.method == "DELETE")
    );

    let rdel_tok = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "role_delete",
        &role_regular.to_string(),
    )
    .await;
    let (st_rdel_ok, rdel_ok_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/roles/{role_regular}?confirm=true"),
        Some(&admin_cookie),
        Some(&rdel_tok),
        None,
    )
    .await;
    assert_eq!(st_rdel_ok, StatusCode::OK, "{rdel_ok_body}");
    assert_eq!(rdel_ok_body["ok"], true);

    // 5. Deleting a channel requires step-up (428 -> request -> 200 OK).
    mock.clear_requests();
    let (st_cdel_428, cdel_428_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/channels/{ch_delete_target}?confirm=true"),
        Some(&admin_cookie),
        None,
        None,
    )
    .await;
    assert_eq!(
        st_cdel_428,
        StatusCode::PRECONDITION_REQUIRED,
        "{cdel_428_body}"
    );
    assert_eq!(cdel_428_body["code"], "step_up_required");
    assert_eq!(cdel_428_body["action_type"], "channel_delete");
    assert_eq!(cdel_428_body["target_id"], ch_delete_target.to_string());
    assert!(
        !mock
            .recorded_requests()
            .iter()
            .any(|r| r.method == "DELETE")
    );

    let cdel_tok = request_step_up_via_api(
        &router,
        "/api/admin/step-up/request",
        &admin_cookie,
        "channel_delete",
        &ch_delete_target.to_string(),
    )
    .await;
    let (st_cdel_ok, cdel_ok_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/channels/{ch_delete_target}?confirm=true"),
        Some(&admin_cookie),
        Some(&cdel_tok),
        None,
    )
    .await;
    assert_eq!(st_cdel_ok, StatusCode::OK, "{cdel_ok_body}");
    assert_eq!(cdel_ok_body["ok"], true);
}

#[tokio::test]
async fn step_up_gdpr_export_erasure_retention_backup_exclusion_and_xp_reset_compat() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Privacy Guild A", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Privacy Guild B", None, false)
        .await
        .unwrap();

    let now = Utc::now();

    // Seed tokens:
    // - active token by ADMIN_1 in GUILD_A
    // - active token by ADMIN_1 in GUILD_B
    // - session_revoke token targeting MEMBER_UID by ADMIN_2 in GUILD_A
    // - used token in GUILD_A (for retention pruning)
    // - expired token in GUILD_A (for retention pruning)
    let active_a = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        StepUpAction::RoleDelete,
        "200000000000000101",
        now,
    )
    .await
    .unwrap();
    let _active_b = step_up::issue_step_up_token(
        &pool,
        GUILD_B,
        ADMIN_1_UID,
        StepUpAction::ChannelDelete,
        "200000000000000102",
        now,
    )
    .await
    .unwrap();
    let _target_member_a = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_2_UID,
        StepUpAction::SessionRevoke,
        &MEMBER_UID.to_string(),
        now,
    )
    .await
    .unwrap();
    let used_a = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_2_UID,
        StepUpAction::ChannelDelete,
        "200000000000000103",
        now,
    )
    .await
    .unwrap();
    step_up::consume_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_2_UID,
        StepUpAction::ChannelDelete,
        "200000000000000103",
        &used_a.confirmation_token,
        now,
    )
    .await
    .unwrap();
    let _expired_a = step_up::issue_step_up_token(
        &pool,
        GUILD_A,
        ADMIN_2_UID,
        StepUpAction::RoleDelete,
        "200000000000000104",
        now - Duration::minutes(10),
    )
    .await
    .unwrap();

    // 1. GDPR export for ADMIN_1 in GUILD_A includes step_up_confirmation_tokens metadata
    //    WITHOUT token_hash or plaintext token.
    let scope_a = PrivacyScope::for_guild(&pool, GUILD_A).await.unwrap();
    let export_a = privacy::export_member_data_scoped(&pool, ADMIN_1_UID, &scope_a)
        .await
        .unwrap();
    let exported_tokens = export_a.sections["step_up_confirmation_tokens"]
        .as_array()
        .expect("step_up_confirmation_tokens section in GDPR export");
    assert_eq!(exported_tokens.len(), 1);
    assert_eq!(exported_tokens[0]["action_type"], "role_delete");
    assert_eq!(exported_tokens[0]["target_id"], "200000000000000101");
    assert!(
        exported_tokens[0].get("token_hash").is_none(),
        "token_hash must NEVER be exported in GDPR export"
    );
    let export_str = serde_json::to_string(&export_a).unwrap();
    assert!(!export_str.contains(&active_a.confirmation_token));
    assert!(!export_str.contains(&step_up::hash_step_up_token(&active_a.confirmation_token)));

    // 2. GDPR retention in GUILD_A prunes used & expired tokens while keeping active unused tokens.
    privacy::run_retention_cleanup(&pool, GUILD_A, None)
        .await
        .unwrap();
    let remaining_a: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE guild_id = $1")
            .bind(GUILD_A as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        remaining_a, 2,
        "only active_a and target_member_a should remain after retention prunes used and expired rows"
    );

    // 3. GDPR erasure for MEMBER_UID in GUILD_A deletes session_revoke token targeting MEMBER_UID.
    let member_preview = privacy::preview_member_erasure_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    let member_step_up_preview = member_preview
        .steps
        .iter()
        .find(|s| s.category == "step_up_confirmation_tokens")
        .expect("step_up_confirmation_tokens step in erasure preview");
    assert_eq!(member_step_up_preview.row_count, 1);

    privacy::execute_member_erasure_scoped(&pool, MEMBER_UID, &scope_a)
        .await
        .unwrap();
    let remaining_member_target: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE guild_id = $1 AND target_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(MEMBER_UID.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(remaining_member_target, 0);

    // 4. GDPR erasure for ADMIN_1 in GUILD_A removes GUILD_A token while leaving GUILD_B intact.
    privacy::execute_member_erasure_scoped(&pool, ADMIN_1_UID, &scope_a)
        .await
        .unwrap();
    let admin1_guild_a: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE guild_id = $1 AND actor_user_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(ADMIN_1_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let admin1_guild_b: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM step_up_confirmation_tokens WHERE guild_id = $1 AND actor_user_id = $2",
    )
    .bind(GUILD_B as i64)
    .bind(ADMIN_1_UID as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(admin1_guild_a, 0);
    assert_eq!(admin1_guild_b, 1);

    // 5. Backup exclusion: step_up_confirmation_tokens is in BACKUP_EXCLUDED_TABLES & omitted from JSON backup.
    assert!(
        db::BACKUP_EXCLUDED_TABLES.contains(&"step_up_confirmation_tokens"),
        "step_up_confirmation_tokens must be in BACKUP_EXCLUDED_TABLES"
    );
    assert!(
        !db::BACKUP_TABLES.contains(&"step_up_confirmation_tokens"),
        "step_up_confirmation_tokens must NEVER be in BACKUP_TABLES"
    );
    let backup_path = std::env::temp_dir().join(format!(
        "wlm-step-up-backup-{}-{:x}.json",
        std::process::id(),
        rand::random::<u32>()
    ));
    db::create_online_backup(&pool, &backup_path).await.unwrap();
    let raw_backup = std::fs::read_to_string(&backup_path).unwrap();
    let _ = std::fs::remove_file(&backup_path);
    let backup_json: Value = serde_json::from_str(&raw_backup).unwrap();
    assert!(
        backup_json["tables"]
            .get("step_up_confirmation_tokens")
            .is_none(),
        "logical backup must omit step_up_confirmation_tokens"
    );

    // 6. Existing xp_guild_reset_tokens two-step guild XP reset flow remains untouched and functional.
    db::levels::set_user_xp(&pool, MEMBER_UID, GUILD_A, 500)
        .await
        .unwrap();
    let xp_preview =
        db::xp_ledger::create_guild_reset_preview(&pool, GUILD_A, ADMIN_1_UID, Utc::now())
            .await
            .unwrap();
    let xp_exec = db::xp_ledger::execute_guild_reset(
        &pool,
        GUILD_A,
        ADMIN_1_UID,
        &xp_preview.confirmation_token,
        "Step-up regression check",
        Utc::now(),
    )
    .await
    .unwrap();
    assert_eq!(xp_exec.users_reset, 1);
    assert_eq!(xp_exec.total_xp_cleared, 500);
}
