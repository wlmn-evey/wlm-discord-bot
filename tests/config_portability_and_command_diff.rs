mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::ChannelType;
use serenity::model::id::ApplicationId;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::bot::command_diff::{
    CommandChoiceSpec, CommandOptionSpec, CommandSpec, diff_command_specs, render_diff_v2_card,
    specs_from_poise_commands,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::{AppState, DiscordHandle};

use common::{
    AbortOnDrop, MockDiscordGuildSpec, MockDiscordServer, create_signed_session_cookie,
    mock_discord_channel, mock_discord_member, mock_discord_role, test_pool,
};

async fn body_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "expected valid JSON response ({err}), got: {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

async fn body_string(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8_lossy(&bytes).into_owned()
}

// ── 1. Pure Slash Command Diff Engine & Components V2 Preview ────────────────

#[test]
fn command_diff_detects_added_removed_changed_and_unchanged_and_renders_v2_card() {
    // Verify compiled all_commands() includes /sync with optional `dry_run` boolean parameter
    let compiled_all = specs_from_poise_commands(&wlm_discord_bot::bot::all_commands());
    let sync_spec = compiled_all
        .iter()
        .find(|s| s.name == "sync" && s.kind == "chat_input")
        .expect("/sync must exist in compiled all_commands()");
    let dry_run_opt = sync_spec
        .options
        .iter()
        .find(|o| o.name == "dry_run")
        .expect("/sync must expose dry_run option");
    assert_eq!(dry_run_opt.kind, "boolean");
    assert!(!dry_run_opt.required);

    // Build synthetic compiled vs. live sets covering add, remove, change (with nested subcommand
    // options, choices, required flag, permissions, and description), and unchanged.
    let unchanged_ping = CommandSpec {
        name: "ping".to_string(),
        kind: "chat_input".to_string(),
        description: "Check bot latency".to_string(),
        default_member_permissions: None,
        options: Vec::new(),
    };

    let live_mod = CommandSpec {
        name: "moderate".to_string(),
        kind: "chat_input".to_string(),
        description: "Moderation tools".to_string(),
        default_member_permissions: Some(Permissions::MODERATE_MEMBERS.bits()),
        options: vec![CommandOptionSpec {
            name: "warn".to_string(),
            kind: "sub_command".to_string(),
            description: "Warn a member".to_string(),
            required: false,
            autocomplete: false,
            choices: Vec::new(),
            options: vec![CommandOptionSpec {
                name: "severity".to_string(),
                kind: "string".to_string(),
                description: "Severity".to_string(),
                required: false,
                autocomplete: false,
                choices: vec![CommandChoiceSpec {
                    name: "Low".to_string(),
                    value: "low".to_string(),
                }],
                options: Vec::new(),
                channel_types: Vec::new(),
                min_value: None,
                max_value: None,
                min_length: None,
                max_length: None,
            }],
            channel_types: Vec::new(),
            min_value: None,
            max_value: None,
            min_length: None,
            max_length: None,
        }],
    };

    let mut compiled_mod = live_mod.clone();
    compiled_mod.description = "Staff moderation tools".to_string();
    compiled_mod.default_member_permissions = Some(Permissions::ADMINISTRATOR.bits());
    compiled_mod.options[0].options[0].required = true;
    compiled_mod.options[0].options[0]
        .choices
        .push(CommandChoiceSpec {
            name: "High".to_string(),
            value: "high".to_string(),
        });

    let live_removed = CommandSpec {
        name: "old_cmd".to_string(),
        kind: "chat_input".to_string(),
        description: "Retired command".to_string(),
        default_member_permissions: None,
        options: Vec::new(),
    };

    let compiled_added = CommandSpec {
        name: "brand_new".to_string(),
        kind: "chat_input".to_string(),
        description: "Fresh command".to_string(),
        default_member_permissions: None,
        options: Vec::new(),
    };

    let report = diff_command_specs(
        &[unchanged_ping.clone(), compiled_mod, compiled_added],
        &[unchanged_ping, live_mod, live_removed],
    );

    assert!(!report.summary.in_sync);
    assert_eq!(report.summary.compiled_count, 3);
    assert_eq!(report.summary.live_count, 3);
    assert_eq!(report.summary.added_count, 1);
    assert_eq!(report.summary.removed_count, 1);
    assert_eq!(report.summary.changed_count, 1);
    assert_eq!(report.summary.unchanged_count, 1);
    assert_eq!(report.added[0].name, "brand_new");
    assert_eq!(report.removed[0].name, "old_cmd");
    assert_eq!(report.unchanged, vec!["/ping"]);

    let changed_fields: Vec<&str> = report.changed[0]
        .changes
        .iter()
        .map(|c| c.field.as_str())
        .collect();
    assert!(changed_fields.contains(&"description"));
    assert!(changed_fields.contains(&"default_member_permissions"));
    assert!(changed_fields.contains(&"options.warn.options.severity.required"));
    assert!(changed_fields.contains(&"options.warn.options.severity.choices"));

    // Components V2 card renders cleanly with explicit non-color status glyphs and no em dashes
    let v2_card = render_diff_v2_card(&report);
    let card_json = serde_json::to_string(&v2_card).unwrap();
    assert!(card_json.contains("Slash Command Sync Preview"));
    assert!(card_json.contains("➕"));
    assert!(card_json.contains("✏️"));
    assert!(card_json.contains("➖"));
    assert!(!card_json.contains('—'));

    let in_sync_report = diff_command_specs(&compiled_all, &compiled_all);
    assert!(in_sync_report.summary.in_sync);
    let sync_card_json = serde_json::to_string(&render_diff_v2_card(&in_sync_report)).unwrap();
    assert!(sync_card_json.contains("✅"));
    assert!(sync_card_json.contains("In sync"));
}

// ── 2. Bot Owner GET /api/owner/commands/diff Endpoint ───────────────────────

#[tokio::test]
async fn owner_command_diff_api_handles_rbac_offline_and_live_mock_discord() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_410_000_000_000_000_001;
    let owner_uid: u64 = 5001;
    let admin_uid: u64 = 5002;
    let app_id: u64 = 999_000_000_000_000_010;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("BOT_OWNER_IDS".into(), owner_uid.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-owner-diff-test".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let owner_cookie =
        create_signed_session_cookie(&state, "sess-owner-diff", owner_uid, true, true, true).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-admin-diff", admin_uid, true, true, true).await;
    let router = api::build_router(state.clone());

    // 1. Non-owner admin must be rejected with 403 Forbidden
    let forbidden = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/owner/commands/diff")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    // 2. Offline bot returns 200 OK with bot_connected=false and clear notice
    let offline_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/owner/commands/diff")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline_resp.status(), StatusCode::OK);
    let offline_json = body_json(offline_resp).await;
    assert_eq!(offline_json["bot_connected"], false);
    assert!(offline_json["compiled_count"].as_u64().unwrap() > 10);
    assert!(offline_json["diff"].is_null());
    assert!(
        offline_json["notice"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("offline")
    );

    // 3. Connected bot against mock Discord REST returning live global commands
    let recorded: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let mock_live_commands = json!([
        {
            "id": "100000000000000001",
            "type": 1,
            "application_id": app_id.to_string(),
            "name": "ping",
            "description": "Check if the bot is awake and see its ping",
            "options": [],
            "version": "1"
        },
        {
            "id": "100000000000000002",
            "type": 1,
            "application_id": app_id.to_string(),
            "name": "sync",
            "description": "Outdated sync description",
            "default_member_permissions": "8",
            "options": [],
            "version": "1"
        },
        {
            "id": "100000000000000003",
            "type": 1,
            "application_id": app_id.to_string(),
            "name": "retired_legacy_cmd",
            "description": "Should show up in removed",
            "options": [],
            "version": "1"
        }
    ]);

    type MockCmdState = (Arc<Mutex<Vec<(String, String)>>>, Value);

    let rec_clone = recorded.clone();
    let payload_clone = mock_live_commands.clone();
    let mock_router = Router::new()
        .route(
            "/api/v10/applications/{app_id}/commands",
            get(
                move |AxumState((rec, payload)): AxumState<MockCmdState>| async move {
                    rec.lock()
                        .unwrap()
                        .push(("GET".to_string(), "/commands".to_string()));
                    (StatusCode::OK, Json(payload))
                },
            ),
        )
        .fallback(
            |AxumState((rec, _)): AxumState<MockCmdState>, req: axum::extract::Request| async move {
                rec.lock()
                    .unwrap()
                    .push((req.method().to_string(), req.uri().path().to_string()));
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "unexpected Discord HTTP call during dry-run diff",
                )
            },
        )
        .with_state((rec_clone, payload_clone));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let _server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    }));

    let token: serenity::prelude::Token = "Bot.test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .application_id(ApplicationId::new(app_id))
            .client(client)
            .proxy(format!("http://{addr}"))
            .ratelimiter_disabled(true)
            .build(),
    );
    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            app_id,
            DiscordHandle {
                http,
                cache: Arc::new(Cache::default()),
            },
        )
        .await;

    let live_resp = router
        .oneshot(
            Request::builder()
                .uri("/api/owner/commands/diff")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live_resp.status(), StatusCode::OK);
    let live_json = body_json(live_resp).await;
    assert_eq!(live_json["bot_connected"], true);

    let diff = &live_json["diff"];
    assert_eq!(diff["summary"]["in_sync"], false);
    assert_eq!(diff["summary"]["removed_count"], 1);
    assert_eq!(diff["removed"][0]["name"], "retired_legacy_cmd");
    assert_eq!(diff["summary"]["unchanged_count"], 1);
    assert_eq!(diff["unchanged"][0], "/ping");
    assert_eq!(diff["summary"]["changed_count"], 1);
    assert_eq!(diff["changed"][0]["name"], "sync");
    assert!(diff["summary"]["added_count"].as_u64().unwrap() > 10);

    // Strictly read-only: only the single GET /commands call was made
    let calls = recorded.lock().unwrap().clone();
    assert_eq!(calls, vec![("GET".to_string(), "/commands".to_string())]);
}

// ── 3, 4 & 5. Portable Guild Config Export, Preview & Transactional Import ───

#[tokio::test]
async fn portable_config_export_scrubs_secrets_and_pii_and_includes_reference_names() {
    let pool = test_pool().await;
    let guild_a: u64 = 1_420_000_000_000_000_001;
    let bot_uid: u64 = 1_420_000_000_000_000_999;

    let ch_mod_log: u64 = 1_420_000_000_000_010_001;
    let ch_forum: u64 = 1_420_000_000_000_010_002;
    let ch_general: u64 = 1_420_000_000_000_010_003;
    let cat_archive: u64 = 1_420_000_000_000_010_004;
    let role_mod: u64 = 1_420_000_000_000_020_001;
    let role_member: u64 = 1_420_000_000_000_020_002;
    let role_reward: u64 = 1_420_000_000_000_020_003;
    let secret_staff_uid: u64 = 1_420_000_000_000_099_777;
    let member_pii_uid: u64 = 1_420_000_000_000_088_666;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_a.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "super-secret-session-signing-key-never-export-this-value".into(),
    );
    env.insert("PUBLIC_QA_API_KEY".into(), "secret-qa-api-key-98765".into());

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let mock_discord = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: guild_a,
            name: "Source Workshop".to_string(),
            owner_id: 7001,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    guild_a,
                    guild_a,
                    "@everyone",
                    0,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_a,
                    role_mod,
                    "Moderator",
                    8,
                    Permissions::MODERATE_MEMBERS,
                    false,
                ),
                mock_discord_role(
                    guild_a,
                    role_member,
                    "Member",
                    5,
                    Permissions::SEND_MESSAGES,
                    false,
                ),
                mock_discord_role(
                    guild_a,
                    role_reward,
                    "Regular",
                    3,
                    Permissions::empty(),
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(guild_a, bot_uid, "wlm-test-bot", &[]),
                mock_discord_member(guild_a, 7001, "guild-owner", &[]),
                mock_discord_member(guild_a, 7002, "guild-mod", &[role_mod]),
            ],
            channels: vec![
                mock_discord_channel(
                    guild_a,
                    cat_archive,
                    ChannelType::Category,
                    "Archive",
                    None,
                    0,
                    vec![],
                ),
                mock_discord_channel(
                    guild_a,
                    ch_mod_log,
                    ChannelType::Text,
                    "mod-log",
                    None,
                    1,
                    vec![],
                ),
                mock_discord_channel(
                    guild_a,
                    ch_forum,
                    ChannelType::Forum,
                    "qa-forum",
                    None,
                    2,
                    vec![],
                ),
                mock_discord_channel(
                    guild_a,
                    ch_general,
                    ChannelType::Text,
                    "general",
                    None,
                    3,
                    vec![],
                ),
            ],
        }],
    )
    .await;
    mock_discord.attach_to(&state).await;

    // Seed config tables AND sensitive secret/PII tables
    db::settings::upsert_guild_settings(
        &pool,
        guild_a,
        &db::settings::UpdateGuildSettings {
            approval_enabled: Some(true),
            approval_member_role_id: Some(role_member),
            flag_moderator_role_ids: Some(vec![role_mod.to_string()]),
            flag_notify_user_ids: Some(vec![secret_staff_uid.to_string()]),
            welcome_graduation_threshold: Some(65),
            pronoun_regex: Some(r"\([^/\)]+/[^/\)]+\)".to_string()),
            mod_log_channel_id: Some(ch_mod_log),
            level_up_announcements: true,
            sam_excluded_category_ids: Some(vec![cat_archive.to_string()]),
            organization_name: Some(Some("Source Workshop Org".to_string())),
            rehearsal_mode: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::settings::set_bot_nickname(&pool, guild_a, Some("Workshop Helper"))
        .await
        .unwrap();

    db::levels::upsert_level_role_reward(&pool, guild_a, 10, role_reward, 250)
        .await
        .unwrap();
    db::xp_ledger::upsert_role_multiplier(&pool, guild_a, role_reward, 1.5)
        .await
        .unwrap();
    db::qa::settings::upsert_settings(
        &pool,
        guild_a,
        &db::qa::settings::QaSettingsUpdate {
            enabled: true,
            public_web_enabled: false,
            mod_alert_channel_id: Some(ch_mod_log),
            helper_channel_id: Some(ch_general),
            helper_role_id: Some(role_mod),
            default_forum_channel_id: Some(ch_forum),
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: true,
            xp_accepted_answer: 40,
            xp_highly_voted_question: 15,
            xp_highly_voted_answer: 25,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 5,
            questions_per_day: 4,
            answers_per_day: 12,
        },
    )
    .await
    .unwrap();
    db::automod::create_rule(
        &pool,
        guild_a,
        secret_staff_uid,
        &db::automod::AutomodRuleInput {
            name: "No Scams".to_string(),
            rule_type: "keyword".to_string(),
            pattern: "free nitro".to_string(),
            config_json: json!({}),
            tier: "soft".to_string(),
            action: "warn".to_string(),
            action_duration_minutes: None,
            track: "content".to_string(),
            exempt_channel_ids: vec![ch_mod_log.to_string()],
            exempt_role_ids: vec![role_mod.to_string()],
            enabled: true,
        },
    )
    .await
    .unwrap();

    // Seed secret/PII rows that MUST NEVER appear in portable export
    let rampage_id: i64 = sqlx::query_scalar(
        "INSERT INTO goose_rampages (guild_id, goose_name, harvester_id, channel_id, started_at, expires_at, next_action_at) VALUES ($1, 'Sir Honks', $2, $3, utc_now_iso(), utc_now_iso(), utc_now_iso()) RETURNING id",
    )
    .bind(guild_a as i64)
    .bind(secret_staff_uid as i64)
    .bind(ch_general as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO goose_rampage_webhooks (rampage_id, webhook_id, webhook_token) VALUES ($1, 12345, 'SUPER_SECRET_WEBHOOK_TOKEN_XYZ')",
    )
    .bind(rampage_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO xp_guild_reset_tokens (token, guild_id, requested_by, affected_users, total_xp, expires_at) VALUES ('SECRET_XP_RESET_TOKEN_ABC', $1, $2, 1, 50, utc_now_iso())",
    )
    .bind(guild_a as i64)
    .bind(secret_staff_uid as i64)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO member_notes (guild_id, user_id, author_id, content) VALUES ($1, $2, $3, 'CONFIDENTIAL_PRIVATE_STAFF_NOTE_999')",
    )
    .bind(guild_a as i64)
    .bind(member_pii_uid as i64)
    .bind(secret_staff_uid as i64)
    .execute(&pool)
    .await
    .unwrap();

    let admin_cookie = create_signed_session_cookie(
        &state,
        "SECRET_SESSION_COOKIE_ID_999",
        7001,
        true,
        true,
        true,
    )
    .await;
    let mod_only_cookie =
        create_signed_session_cookie(&state, "sess-mod-only", 7002, false, true, false).await;
    let router = api::build_router(state.clone());

    // Non-admin moderator must receive 403 Forbidden
    let mod_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config/export")
                .header(header::COOKIE, &mod_only_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_resp.status(), StatusCode::FORBIDDEN);

    // Admin export succeeds with attachment header and scrubbed payload
    let export_resp = router
        .oneshot(
            Request::builder()
                .uri("/api/config/export")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_resp.status(), StatusCode::OK);
    let disp = export_resp
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(disp.contains("wlm-guild-config-source-workshop"));

    let raw_text = body_string(export_resp).await;
    // Strictly scrub secrets, sessions, webhooks, API keys, member PII, and private notes
    for forbidden in [
        "super-secret-session-signing-key",
        "secret-qa-api-key-98765",
        "SUPER_SECRET_WEBHOOK_TOKEN_XYZ",
        "SECRET_XP_RESET_TOKEN_ABC",
        "SECRET_SESSION_COOKIE_ID_999",
        "CONFIDENTIAL_PRIVATE_STAFF_NOTE_999",
        &secret_staff_uid.to_string(),
        &member_pii_uid.to_string(),
        "flag_notify_user_ids",
        "rehearsal_mode",
        "Workshop Helper",
    ] {
        assert!(
            !raw_text.contains(forbidden),
            "exported config leaked forbidden secret/PII string: {forbidden}"
        );
    }

    let exported: Value = serde_json::from_str(&raw_text).unwrap();
    assert_eq!(exported["format"], "wlm-guild-config-v1");
    assert_eq!(exported["source_guild_name"], "Source Workshop");
    assert_eq!(
        exported["discord_reference_names"]["channels"][ch_mod_log.to_string()],
        "#mod-log"
    );
    assert_eq!(
        exported["discord_reference_names"]["categories"][cat_archive.to_string()],
        "Archive"
    );
    assert_eq!(
        exported["discord_reference_names"]["roles"][role_mod.to_string()],
        "@Moderator"
    );
    assert_eq!(
        exported["guild_settings"]["welcome_graduation_threshold"],
        65
    );
    assert_eq!(exported["qa"]["xp_accepted_answer"], 40);
    assert_eq!(exported["automod"]["rules"][0]["name"], "No Scams");
    assert!(exported["automod"]["rules"][0].get("created_by").is_none());
}

#[tokio::test]
async fn portable_config_import_preview_and_apply_validate_refs_respect_rehearsal_and_audit() {
    let pool = test_pool().await;
    let target_guild: u64 = 1_430_000_000_000_000_002;
    let bot_uid: u64 = 1_430_000_000_000_000_999;

    // Target guild's live channels & roles
    let valid_text_ch: u64 = 1_430_000_000_000_010_101;
    let valid_forum_ch: u64 = 1_430_000_000_000_010_102;
    let valid_cat: u64 = 1_430_000_000_000_010_103;
    let bot_top_role: u64 = 1_430_000_000_000_020_100;
    let valid_role_a: u64 = 1_430_000_000_000_020_101;
    let valid_role_b: u64 = 1_430_000_000_000_020_102;
    let valid_role_xp_reward: u64 = 1_430_000_000_000_020_103;
    let valid_role_self: u64 = 1_430_000_000_000_020_104;

    // Foreign/missing IDs from another server
    let missing_ch: u64 = 1_499_000_000_000_010_999;
    let missing_role: u64 = 1_499_000_000_000_020_999;
    let preserved_notify_uid: u64 = 1_430_000_000_000_077_777;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), target_guild.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-import-apply-test".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let mock_discord = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id: target_guild,
            name: "Target Community".to_string(),
            owner_id: 8001,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    target_guild,
                    target_guild,
                    "@everyone",
                    0,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    target_guild,
                    bot_top_role,
                    "WLM Bot",
                    20,
                    Permissions::MANAGE_ROLES,
                    false,
                ),
                mock_discord_role(
                    target_guild,
                    valid_role_a,
                    "Community Mod",
                    8,
                    Permissions::MODERATE_MEMBERS,
                    false,
                ),
                mock_discord_role(
                    target_guild,
                    valid_role_b,
                    "Verified",
                    4,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    target_guild,
                    valid_role_xp_reward,
                    "Level 5 Regular",
                    3,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    target_guild,
                    valid_role_self,
                    "Woodworking",
                    2,
                    Permissions::empty(),
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(target_guild, bot_uid, "wlm-test-bot", &[bot_top_role]),
                mock_discord_member(target_guild, 8001, "target-owner", &[]),
            ],
            channels: vec![
                mock_discord_channel(
                    target_guild,
                    valid_cat,
                    ChannelType::Category,
                    "Staff",
                    None,
                    0,
                    vec![],
                ),
                mock_discord_channel(
                    target_guild,
                    valid_text_ch,
                    ChannelType::Text,
                    "staff-log",
                    Some(valid_cat),
                    1,
                    vec![],
                ),
                mock_discord_channel(
                    target_guild,
                    valid_forum_ch,
                    ChannelType::Forum,
                    "help-forum",
                    None,
                    2,
                    vec![],
                ),
            ],
        }],
    )
    .await;
    mock_discord.attach_to(&state).await;

    // Enable Rehearsal Mode and configure an existing flag_notify_user_id on target guild
    db::settings::upsert_guild_settings(
        &pool,
        target_guild,
        &db::settings::UpdateGuildSettings {
            welcome_graduation_threshold: Some(50),
            pronoun_regex: Some(r"\([^/\)]+/[^/\)]+\)".to_string()),
            flag_notify_user_ids: Some(vec![preserved_notify_uid.to_string()]),
            rehearsal_mode: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(target_guild);

    let admin_cookie =
        create_signed_session_cookie(&state, "sess-import-admin", 8001, true, true, true).await;
    let router = api::build_router(state.clone());

    // 1. Reject bad format version
    let bad_fmt = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": { "format": "wlm-guild-config-v99" } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_fmt.status(), StatusCode::BAD_REQUEST);

    // 2. Reject @everyone role ID
    let everyone_role_err = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "config": {
                            "format": "wlm-guild-config-v1",
                            "qa": {
                                "enabled": true,
                                "public_web_enabled": false,
                                "helper_role_id": target_guild.to_string(),
                                "forum_sync_enabled": false,
                                "forum_auto_archive_on_close": false,
                                "escalation_enabled": true,
                                "xp_awards_enabled": true,
                                "xp_accepted_answer": 25,
                                "xp_highly_voted_question": 10,
                                "xp_highly_voted_answer": 15,
                                "highly_voted_question_threshold": 5,
                                "highly_voted_answer_threshold": 5,
                                "questions_per_day": 5,
                                "answers_per_day": 10
                            }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(everyone_role_err.status(), StatusCode::BAD_REQUEST);

    // 3. Build rich multi-section portable payload containing BOTH valid target IDs AND missing IDs
    let import_config = json!({
        "format": "wlm-guild-config-v1",
        "source_guild_name": "Template Guild",
        "discord_reference_names": {
            "channels": {
                missing_ch.to_string(): "#old-sam-digest",
                valid_text_ch.to_string(): "#staff-log",
                valid_forum_ch.to_string(): "#help-forum"
            },
            "categories": {
                valid_cat.to_string(): "Staff"
            },
            "roles": {
                missing_role.to_string(): "@DeletedVIP",
                valid_role_a.to_string(): "@Community Mod",
                valid_role_b.to_string(): "@Verified"
            }
        },
        "guild_settings": {
            "organization_name": "Imported Network",
            "onboarding_mode": "existing_server",
            "approval_enabled": true,
            "approval_existing_member_policy": "new_joins_only",
            "approval_member_role_id": valid_role_b.to_string(),
            "pronoun_regex": "\\([^/\\)]+/[^/\\)]+\\)",
            "pronoun_format_hint": "Name (pronouns)",
            "welcome_wagon_enabled": true,
            "welcome_graduation_threshold": 80,
            "mod_log_channel_id": valid_text_ch.to_string(),
            "flag_moderator_role_ids": [valid_role_a.to_string(), missing_role.to_string()],
            "level_up_announcements": true,
            "sam_enabled": true,
            "sam_report_channel_id": missing_ch.to_string(),
            "sam_digest_cadence": "weekly",
            "sam_excluded_category_ids": [valid_cat.to_string()],
            "busy_mode": "gentle"
        },
        "xp": {
            "settings": {
                "message_xp_enabled": true,
                "message_xp_min": 10,
                "message_xp_max": 20,
                "message_cooldown_seconds": 45,
                "message_min_length": 3,
                "message_daily_cap": 1200,
                "voice_xp_enabled": true,
                "voice_xp_per_interval": 15,
                "voice_interval_minutes": 5,
                "voice_daily_cap": 400,
                "voice_min_channel_members": 2,
                "reaction_xp_enabled": false,
                "reaction_xp_min": 2,
                "reaction_xp_max": 5,
                "reaction_cooldown_seconds": 30,
                "reaction_daily_cap": 200,
                "admin_daily_award_cap": 25000,
                "excluded_role_ids": [missing_role.to_string()]
            },
            "level_rewards": [
                { "level": 5, "role_id": valid_role_xp_reward.to_string(), "bonus_coins": 150 },
                { "level": 20, "role_id": missing_role.to_string(), "bonus_coins": 500 }
            ],
            "role_multipliers": [
                { "role_id": valid_role_a.to_string(), "multiplier": 1.75 }
            ]
        },
        "qa": {
            "enabled": true,
            "public_web_enabled": true,
            "mod_alert_channel_id": valid_text_ch.to_string(),
            "helper_channel_id": valid_text_ch.to_string(),
            "helper_role_id": valid_role_a.to_string(),
            "default_forum_channel_id": valid_forum_ch.to_string(),
            "forum_sync_enabled": true,
            "forum_auto_archive_on_close": true,
            "escalation_enabled": true,
            "xp_awards_enabled": true,
            "xp_accepted_answer": 50,
            "xp_highly_voted_question": 20,
            "xp_highly_voted_answer": 30,
            "highly_voted_question_threshold": 5,
            "highly_voted_answer_threshold": 5,
            "questions_per_day": 5,
            "answers_per_day": 15
        },
        "suggestions": {
            "enabled": true,
            "require_approval": true,
            "board_channel_id": valid_forum_ch.to_string(),
            "mod_alert_channel_id": valid_text_ch.to_string(),
            "auto_create_discussion_thread": true,
            "allow_anonymous": true,
            "suggestions_per_day": 4
        },
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": valid_text_ch.to_string(),
            "staff_alert_channel_id": valid_text_ch.to_string(),
            "ping_role_ids": [valid_role_a.to_string()],
            "max_open_per_user": 3,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome to Ask a Mod!",
            "dm_on_close": true
        },
        "automod": {
            "rules": [
                {
                    "name": "Block Invite Spam",
                    "rule_type": "keyword",
                    "pattern": "discord.gg/scam",
                    "config_json": {},
                    "tier": "shadow",
                    "action": "warn",
                    "action_duration_minutes": null,
                    "track": "content",
                    "exempt_channel_ids": [valid_text_ch.to_string()],
                    "exempt_role_ids": [valid_role_a.to_string()],
                    "enabled": true
                }
            ],
            "escalation_tiers": [
                {
                    "track": "content",
                    "tier_order": 1,
                    "severity_threshold": 3.0,
                    "recommended_action": "timeout",
                    "duration_minutes": 30,
                    "label": "Tier 1 Cooldown"
                }
            ]
        },
        "safety_flags": {
            "daily_flag_cap": 7,
            "velocity_escalation_enabled": true,
            "velocity_window_minutes": 10,
            "velocity_threshold": 4,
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
            "dm_on_restriction_change": true
        },
        "goose": {
            "enabled": true,
            "channel_id": valid_text_ch.to_string(),
            "spawn_chance": 0.15,
            "base_duration_minutes": 120,
            "max_duration_minutes": 360,
            "feed_cooldown_seconds": 180,
            "action_interval_min_minutes": 5,
            "action_interval_max_minutes": 15,
            "ammo_expiry_hours": 72,
            "footprints_enabled": true,
            "new_member_bonus_enabled": true
        },
        "public_leaderboard": {
            "enabled": true,
            "show_xp": true,
            "show_tomato": false
        },
        "checkins": {
            "checkin_dms_enabled": true,
            "checkin_delays_hours": [24, 96],
            "checkin_templates": ["Hello from {guild_name}!"],
            "falling_off_enabled": true,
            "falling_off_days": 10,
            "falling_off_channel_id": valid_text_ch.to_string()
        },
        "birthdays": {
            "scheduled_announcements_enabled": true,
            "birthday_announcements_enabled": true,
            "birthday_channel_id": valid_text_ch.to_string(),
            "guild_timezone": "America/New_York",
            "birthday_announce_hour": 10,
            "birthday_message_template": "Happy birthday {mentions}!"
        },
        "self_roles": [
            {
                "name": "Interests",
                "description": "Pick your hobbies",
                "selection_mode": "multi",
                "max_selections": 3,
                "sort_order": 1,
                "is_enabled": true,
                "options": [
                    {
                        "role_id": valid_role_self.to_string(),
                        "label": "Verified Hobby",
                        "description": "Valid role",
                        "emoji": "🎨",
                        "sort_order": 0
                    },
                    {
                        "role_id": missing_role.to_string(),
                        "label": "Missing Hobby",
                        "description": "Missing role",
                        "emoji": null,
                        "sort_order": 1
                    }
                ]
            }
        ],
        "census": {
            "settings": {
                "enabled": true,
                "prompt_in_welcome_dm": true,
                "intro_text": "Tell us about yourself!"
            },
            "categories": [
                {
                    "name": "Experience",
                    "prompt": "How long have you been crafting?",
                    "selection_mode": "single",
                    "max_selections": 1,
                    "sort_order": 0,
                    "is_enabled": true,
                    "options": [
                        {
                            "label": "Newcomer",
                            "description": "Just starting",
                            "emoji": null,
                            "role_id": valid_role_self.to_string(),
                            "sort_order": 0
                        },
                        {
                            "label": "Veteran",
                            "description": "Years of practice",
                            "emoji": null,
                            "role_id": missing_role.to_string(),
                            "sort_order": 1
                        }
                    ]
                }
            ]
        }
    });

    // 4. Dry-run preview with skip_missing flags all missing channel/role refs & performs ZERO DB writes
    let preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "config": import_config,
                        "missing_ref_policy": "skip_missing"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_resp.status(), StatusCode::OK);
    let preview_json = body_json(preview_resp).await;
    assert_eq!(preview_json["valid"], true);
    assert_eq!(preview_json["can_apply"], true);
    assert_eq!(preview_json["discord_cache_available"], true);
    assert_eq!(preview_json["rehearsal_mode"], true);
    let missing_refs = preview_json["missing_discord_refs"].as_array().unwrap();
    assert!(
        missing_refs.len() >= 5,
        "expected missing channel and role refs across sections, got: {missing_refs:?}"
    );
    let missing_ch_str = missing_ch.to_string();
    let missing_role_str = missing_role.to_string();
    assert!(missing_refs.iter().any(|r| {
        r["id"].as_str() == Some(missing_ch_str.as_str()) && r["expected_name"] == "#old-sam-digest"
    }));
    assert!(missing_refs.iter().any(|r| {
        r["id"].as_str() == Some(missing_role_str.as_str()) && r["expected_name"] == "@DeletedVIP"
    }));

    // Verify ZERO DB writes happened during preview
    let before_gs = db::settings::get_guild_settings(&pool, target_guild)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before_gs.welcome_graduation_threshold, Some(50));
    let (audit_before,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1")
            .bind(target_guild as i64)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audit_before, 0);

    // 5. Reject policy blocks apply with 400 and writes NOTHING to DB
    let reject_apply = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "config": import_config,
                        "missing_ref_policy": "reject"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reject_apply.status(), StatusCode::BAD_REQUEST);
    let reject_body = body_json(reject_apply).await;
    assert_eq!(reject_body["code"], "missing_discord_refs");

    // 6. Apply with skip_missing succeeds transactionally, invalidates cache, preserves rehearsal
    //    mode & flag_notify_user_ids, sends ZERO Discord REST mutations, and logs admin audit entry
    mock_discord.clear_requests();
    let pre_import_rules =
        wlm_discord_bot::bot::automod::get_cached_enabled_rules(&state, target_guild)
            .await
            .unwrap();
    assert!(pre_import_rules.is_empty());
    let apply_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "config": import_config,
                        "missing_ref_policy": "skip_missing"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(apply_resp.status(), StatusCode::OK);
    assert!(
        !wlm_discord_bot::bot::automod::get_cached_enabled_rules(&state, target_guild)
            .await
            .unwrap()
            .is_empty()
    );
    let apply_json = body_json(apply_resp).await;
    assert_eq!(apply_json["ok"], true);
    assert_eq!(apply_json["rehearsal_mode"], true);
    assert!(apply_json["changes_applied"].as_u64().unwrap() > 10);
    assert!(
        !apply_json["skipped_discord_refs"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Zero Discord HTTP mutations under Rehearsal Mode (or ever during import)
    assert!(
        mock_discord
            .recorded_requests()
            .iter()
            .all(|request| request.method == "GET"),
        "config import must never mutate Discord directly"
    );

    // Verify DB persistence & cache invalidation across all sections
    let cached_gcfg = state.guild_config(target_guild).await;
    assert_eq!(cached_gcfg.welcome_graduation_threshold, 80);
    assert_eq!(cached_gcfg.mod_log_channel_id, Some(valid_text_ch));
    assert_eq!(cached_gcfg.sam_report_channel_id, None); // missing ref skipped
    assert_eq!(cached_gcfg.sam_digest_cadence, "off"); // downgraded safely
    assert!(
        cached_gcfg.rehearsal_mode,
        "rehearsal_mode must stay intact"
    );
    assert_eq!(
        cached_gcfg.flag_notify_user_ids,
        vec![preserved_notify_uid],
        "flag_notify_user_ids must be preserved untouched"
    );
    assert!(cached_gcfg.flag_moderator_role_ids.contains(&valid_role_a));
    assert!(!cached_gcfg.flag_moderator_role_ids.contains(&missing_role));

    let rewards = db::levels::list_level_role_rewards(&pool, target_guild)
        .await
        .unwrap();
    assert_eq!(rewards.len(), 1);
    assert_eq!(rewards[0].level, 5);
    assert_eq!(rewards[0].role_id, valid_role_xp_reward as i64);

    let mults = db::xp_ledger::list_role_multipliers(&pool, target_guild)
        .await
        .unwrap();
    assert_eq!(mults.len(), 1);
    assert!((mults[0].multiplier - 1.75).abs() < 0.001);

    let sf = db::flag_abuse::get_settings(&pool, target_guild)
        .await
        .unwrap();
    assert_eq!(sf.daily_flag_cap, 7);

    let goose = db::goose::get_settings(&pool, target_guild).await.unwrap();
    assert!(goose.enabled);
    assert_eq!(goose.channel_id, Some(valid_text_ch as i64));

    let plb = db::xp_ledger::get_public_leaderboard_settings(&pool, target_guild)
        .await
        .unwrap();
    assert!(plb.enabled);
    assert!(!plb.show_tomato);

    let checkins = db::onboarding::checkins::get_settings(&pool, target_guild)
        .await
        .unwrap();
    assert!(checkins.checkin_dms_enabled);
    assert_eq!(checkins.checkin_delays_hours, vec![24, 96]);

    let bdays = db::announcements::get_settings(&pool, target_guild)
        .await
        .unwrap();
    assert!(bdays.birthday_announcements_enabled);
    assert_eq!(bdays.guild_timezone, "America/New_York");

    let self_roles =
        db::onboarding::self_roles::list_groups_with_options(&pool, target_guild, false)
            .await
            .unwrap();
    assert_eq!(self_roles.len(), 1);
    assert_eq!(self_roles[0].options.len(), 1); // missing role option skipped
    assert_eq!(self_roles[0].options[0].role_id, valid_role_self as i64);

    let census_cats =
        db::onboarding::census::list_categories_with_options(&pool, target_guild, false)
            .await
            .unwrap();
    assert_eq!(census_cats.len(), 1);
    assert_eq!(census_cats[0].options.len(), 2);
    assert_eq!(
        census_cats[0].options[0].role_id,
        Some(valid_role_self as i64)
    );
    assert_eq!(census_cats[0].options[1].role_id, None); // missing role cleared while keeping option

    // Verify Admin Audit Log entry was recorded
    let (audit_action, audit_category, audit_summary): (String, String, String) = sqlx::query_as(
        "SELECT action, category, summary FROM admin_audit_logs WHERE guild_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(target_guild as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_category, "config");
    assert_eq!(audit_action, "config.portable_imported");
    assert!(audit_summary.contains("skip_missing"));

    // 7. Round-trip idempotency: exporting target_guild and previewing against itself yields 0 changes
    let reexport_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config/export")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reexport_resp.status(), StatusCode::OK);
    let reexported = body_json(reexport_resp).await;

    let roundtrip_preview = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(reexported.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(roundtrip_preview.status(), StatusCode::OK);
    let rt_json = body_json(roundtrip_preview).await;
    assert_eq!(
        rt_json["changes"].as_array().unwrap().len(),
        0,
        "round-trip preview should produce zero changes, got: {}",
        rt_json["changes"]
    );
    assert_eq!(rt_json["missing_discord_refs"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn portable_config_import_enforces_role_safety_automod_enforce_sec02_and_ask_mod_text_only() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_440_000_000_000_000_003;
    let bot_uid: u64 = 1_440_000_000_000_000_999;
    let owner_uid: u64 = 9001;
    let manage_guild_admin_uid: u64 = 9002;
    let role_manager_uid: u64 = 9003;

    let text_ch: u64 = 1_440_000_000_000_010_201;
    let news_ch: u64 = 1_440_000_000_000_010_202;

    let above_bot_role: u64 = 1_440_000_000_000_020_201;
    let bot_top_role: u64 = 1_440_000_000_000_020_202;
    let manage_guild_role: u64 = 1_440_000_000_000_020_203;
    let admin_role: u64 = 1_440_000_000_000_020_204;
    let managed_role: u64 = 1_440_000_000_000_020_205;
    let muted_role: u64 = 1_440_000_000_000_020_206;
    let xp_reward_role: u64 = 1_440_000_000_000_020_207;
    let safe_self_role: u64 = 1_440_000_000_000_020_208;

    let role_manager: u64 = 1_440_000_000_000_020_209;
    let above_manager: u64 = 1_440_000_000_000_020_210;
    let outside_permissions: u64 = 1_440_000_000_000_020_211;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-with-more-than-32-characters-for-security-guardrails".into(),
    );

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    let mock_discord = MockDiscordServer::spawn(
        bot_uid,
        vec![MockDiscordGuildSpec {
            guild_id,
            name: "Security Test Guild".to_string(),
            owner_id: owner_uid,
            features: vec!["COMMUNITY".to_string()],
            rules_channel_id: None,
            roles: vec![
                mock_discord_role(
                    guild_id,
                    guild_id,
                    "@everyone",
                    0,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    above_bot_role,
                    "Above Bot Ceiling",
                    25,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    bot_top_role,
                    "WLM Bot",
                    15,
                    Permissions::MANAGE_ROLES,
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    manage_guild_role,
                    "Server Manager",
                    12,
                    Permissions::MANAGE_GUILD,
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    admin_role,
                    "Full Admin",
                    10,
                    Permissions::ADMINISTRATOR,
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    managed_role,
                    "Server Booster",
                    5,
                    Permissions::empty(),
                    true,
                ),
                mock_discord_role(
                    guild_id,
                    muted_role,
                    "Muted",
                    4,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    xp_reward_role,
                    "Level 5 Regular",
                    3,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    role_manager,
                    "Role Manager",
                    5,
                    Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES,
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    above_manager,
                    "Workshop Lead",
                    7,
                    Permissions::empty(),
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    outside_permissions,
                    "Speaker",
                    1,
                    Permissions::SPEAK,
                    false,
                ),
                mock_discord_role(
                    guild_id,
                    safe_self_role,
                    "Knitting",
                    2,
                    Permissions::empty(),
                    false,
                ),
            ],
            members: vec![
                mock_discord_member(guild_id, role_manager_uid, "role-manager", &[role_manager]),
                mock_discord_member(guild_id, bot_uid, "wlm-test-bot", &[bot_top_role]),
                mock_discord_member(guild_id, owner_uid, "guild-owner", &[]),
                mock_discord_member(
                    guild_id,
                    manage_guild_admin_uid,
                    "manage-guild-only",
                    &[manage_guild_role],
                ),
            ],
            channels: vec![
                mock_discord_channel(
                    guild_id,
                    text_ch,
                    ChannelType::Text,
                    "ask-a-mod",
                    None,
                    0,
                    vec![],
                ),
                mock_discord_channel(
                    guild_id,
                    news_ch,
                    ChannelType::News,
                    "announcements",
                    None,
                    1,
                    vec![],
                ),
            ],
        }],
    )
    .await;
    mock_discord.attach_to(&state).await;

    let owner_cookie =
        create_signed_session_cookie(&state, "sess-sec-owner", owner_uid, true, true, true).await;
    let mg_cookie = create_signed_session_cookie(
        &state,
        "sess-sec-mg-admin",
        manage_guild_admin_uid,
        true,
        false,
        false,
    )
    .await;
    let manager_cookie = create_signed_session_cookie(
        &state,
        "sess-role-manager",
        role_manager_uid,
        true,
        false,
        false,
    )
    .await;
    let router = api::build_router(state.clone());

    for (cookie, role, expected) in [
        (&owner_cookie, admin_role, StatusCode::BAD_REQUEST),
        (&owner_cookie, above_bot_role, StatusCode::BAD_REQUEST),
        (&mg_cookie, safe_self_role, StatusCode::FORBIDDEN),
        (&manager_cookie, above_manager, StatusCode::FORBIDDEN),
        (&manager_cookie, outside_permissions, StatusCode::FORBIDDEN),
    ] {
        let config = json!({ "format": "wlm-guild-config-v1", "guild_settings": {
            "pronoun_regex": "test", "welcome_graduation_threshold": 50, "approval_member_role_id": role.to_string()
        } });
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/config/import")
                    .header(header::COOKIE, cookie.as_str())
                    .header("X-Requested-With", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(config.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        assert_eq!(status, expected, "{}", body_json(resp).await);
    }
    // 1. Privilege-escalation & unsafe-role guardrails on xp.level_rewards, self_roles, and census
    let unsafe_roles_payload = json!({
        "format": "wlm-guild-config-v1",
        "xp": {
            "settings": {
                "message_xp_enabled": true,
                "message_xp_min": 5,
                "message_xp_max": 10,
                "message_cooldown_seconds": 60,
                "message_min_length": 3,
                "message_daily_cap": 500,
                "voice_xp_enabled": false,
                "voice_xp_per_interval": 10,
                "voice_interval_minutes": 5,
                "voice_daily_cap": 300,
                "voice_min_channel_members": 2,
                "reaction_xp_enabled": false,
                "reaction_xp_min": 2,
                "reaction_xp_max": 5,
                "reaction_cooldown_seconds": 30,
                "reaction_daily_cap": 100,
                "admin_daily_award_cap": 10000,
                "excluded_role_ids": []
            },
            "level_rewards": [
                { "level": 5, "role_id": xp_reward_role.to_string(), "bonus_coins": 50 },
                { "level": 10, "role_id": admin_role.to_string(), "bonus_coins": 100 },
                { "level": 15, "role_id": above_bot_role.to_string(), "bonus_coins": 150 },
                { "level": 20, "role_id": managed_role.to_string(), "bonus_coins": 200 },
                { "level": 25, "role_id": muted_role.to_string(), "bonus_coins": 250 }
            ],
            "role_multipliers": []
        },
        "self_roles": [
            {
                "name": "Hobbies",
                "description": "Choose hobbies",
                "selection_mode": "multi",
                "max_selections": 5,
                "sort_order": 0,
                "is_enabled": true,
                "options": [
                    { "role_id": safe_self_role.to_string(), "label": "Knitting", "description": "", "emoji": null, "sort_order": 0 },
                    { "role_id": admin_role.to_string(), "label": "Escalate Admin", "description": "", "emoji": null, "sort_order": 1 },
                    { "role_id": above_bot_role.to_string(), "label": "Above Bot", "description": "", "emoji": null, "sort_order": 2 },
                    { "role_id": managed_role.to_string(), "label": "Managed Booster", "description": "", "emoji": null, "sort_order": 3 },
                    { "role_id": muted_role.to_string(), "label": "Self Mute", "description": "", "emoji": null, "sort_order": 4 },
                    { "role_id": xp_reward_role.to_string(), "label": "Overlap XP", "description": "", "emoji": null, "sort_order": 5 }
                ]
            }
        ],
        "census": {
            "settings": { "enabled": true, "prompt_in_welcome_dm": false, "intro_text": "Census" },
            "categories": [
                {
                    "name": "Crafts",
                    "prompt": "Pick one",
                    "selection_mode": "single",
                    "max_selections": 1,
                    "sort_order": 0,
                    "is_enabled": true,
                    "options": [
                        { "label": "Safe", "description": "", "emoji": null, "role_id": safe_self_role.to_string(), "sort_order": 0 },
                        { "label": "Unsafe Admin", "description": "", "emoji": null, "role_id": admin_role.to_string(), "sort_order": 1 },
                        { "label": "Overlap XP", "description": "", "emoji": null, "role_id": xp_reward_role.to_string(), "sort_order": 2 }
                    ]
                }
            ]
        }
    });

    // Under `reject`, preview flags all 11 unsafe role references and blocks apply
    let unsafe_preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": unsafe_roles_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsafe_preview_resp.status(), StatusCode::OK);
    let unsafe_preview = body_json(unsafe_preview_resp).await;
    assert_eq!(unsafe_preview["can_apply"], false);
    let flagged = unsafe_preview["missing_discord_refs"].as_array().unwrap();
    assert_eq!(
        flagged.len(),
        11,
        "expected 4 unsafe xp rewards + 5 unsafe self_roles + 2 unsafe census roles, got: {flagged:?}"
    );
    let admin_str = admin_role.to_string();
    let xp_reward_str = xp_reward_role.to_string();
    assert!(
        flagged
            .iter()
            .any(|r| r["section"] == "xp.level_rewards" && r["id"].as_str() == Some(&admin_str))
    );
    assert!(
        flagged
            .iter()
            .any(|r| r["section"] == "self_roles" && r["id"].as_str() == Some(&xp_reward_str))
    );
    assert!(
        flagged
            .iter()
            .any(|r| r["section"] == "census" && r["id"].as_str() == Some(&admin_str))
    );

    let unsafe_reject_apply = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": unsafe_roles_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsafe_reject_apply.status(), StatusCode::BAD_REQUEST);

    // Under `skip_missing`, only safe roles are persisted; zero unsafe roles slip into DB
    let unsafe_skip_apply = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": unsafe_roles_payload, "missing_ref_policy": "skip_missing" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsafe_skip_apply.status(), StatusCode::OK);
    let rewards = db::levels::list_level_role_rewards(&pool, guild_id)
        .await
        .unwrap();
    assert_eq!(rewards.len(), 1);
    assert_eq!(rewards[0].role_id, xp_reward_role as i64);

    let sroles = db::onboarding::self_roles::list_groups_with_options(&pool, guild_id, false)
        .await
        .unwrap();
    assert_eq!(sroles[0].options.len(), 1);
    assert_eq!(sroles[0].options[0].role_id, safe_self_role as i64);

    let census = db::onboarding::census::list_categories_with_options(&pool, guild_id, false)
        .await
        .unwrap();
    assert_eq!(census[0].options.len(), 3);
    assert_eq!(census[0].options[0].role_id, Some(safe_self_role as i64));
    assert_eq!(census[0].options[1].role_id, None);
    assert_eq!(census[0].options[2].role_id, None);

    // 2. SEC-02 enforcement on destructive `enforce`-tier automod rules
    let enforce_ban_payload = json!({
        "format": "wlm-guild-config-v1",
        "automod": {
            "rules": [
                {
                    "name": "Auto Ban Scammers",
                    "rule_type": "keyword",
                    "pattern": "evil-link.example",
                    "config_json": {},
                    "tier": "enforce",
                    "action": "ban",
                    "action_duration_minutes": null,
                    "track": "content",
                    "exempt_channel_ids": [],
                    "exempt_role_ids": [],
                    "enabled": true
                }
            ],
            "escalation_tiers": []
        }
    });

    // MANAGE_GUILD-only admin preview gets warning + can_apply: false
    let mg_preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &mg_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": enforce_ban_payload }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mg_preview_resp.status(), StatusCode::OK);
    let mg_preview = body_json(mg_preview_resp).await;
    assert_eq!(mg_preview["can_apply"], false);
    assert!(
        mg_preview["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap_or("").contains("Ban Members"))
    );

    // MANAGE_GUILD-only admin apply is blocked with 403 Forbidden and writes zero rules
    let mg_apply_ban = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &mg_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": enforce_ban_payload }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mg_apply_ban.status(), StatusCode::FORBIDDEN);
    assert!(
        db::automod::list_rules(&pool, guild_id)
            .await
            .unwrap()
            .is_empty()
    );

    // Guild owner can create an enforce-tier timeout rule
    let owner_enforce_timeout = json!({
        "format": "wlm-guild-config-v1",
        "automod": {
            "rules": [
                {
                    "name": "Enforce Timeout Rule",
                    "rule_type": "keyword",
                    "pattern": "badword",
                    "config_json": {},
                    "tier": "enforce",
                    "action": "timeout",
                    "action_duration_minutes": 15,
                    "track": "content",
                    "exempt_channel_ids": [],
                    "exempt_role_ids": [],
                    "enabled": true
                }
            ],
            "escalation_tiers": []
        }
    });
    let owner_apply_timeout = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": owner_enforce_timeout }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_apply_timeout.status(), StatusCode::OK);

    // MANAGE_GUILD-only admin CAN add a shadow rule while leaving the existing enforce rule unchanged
    let unchanged_enforce_plus_shadow = json!({
        "format": "wlm-guild-config-v1",
        "automod": {
            "rules": [
                {
                    "name": "Enforce Timeout Rule",
                    "rule_type": "keyword",
                    "pattern": "badword",
                    "config_json": {},
                    "tier": "enforce",
                    "action": "timeout",
                    "action_duration_minutes": 15,
                    "track": "content",
                    "exempt_channel_ids": [],
                    "exempt_role_ids": [],
                    "enabled": true
                },
                {
                    "name": "Shadow Monitor",
                    "rule_type": "keyword",
                    "pattern": "watchme",
                    "config_json": {},
                    "tier": "shadow",
                    "action": "warn",
                    "action_duration_minutes": null,
                    "track": "content",
                    "exempt_channel_ids": [],
                    "exempt_role_ids": [],
                    "enabled": true
                }
            ],
            "escalation_tiers": []
        }
    });
    let mg_apply_shadow = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &mg_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": unchanged_enforce_plus_shadow }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mg_apply_shadow.status(), StatusCode::OK);

    // MANAGE_GUILD-only admin CANNOT modify the existing enforce-tier timeout rule
    let modify_enforce_payload = json!({
        "format": "wlm-guild-config-v1",
        "automod": {
            "rules": [
                {
                    "name": "Enforce Timeout Rule",
                    "rule_type": "keyword",
                    "pattern": "changed-pattern",
                    "config_json": {},
                    "tier": "enforce",
                    "action": "timeout",
                    "action_duration_minutes": 60,
                    "track": "content",
                    "exempt_channel_ids": [],
                    "exempt_role_ids": [],
                    "enabled": true
                }
            ],
            "escalation_tiers": []
        }
    });
    let mg_modify_enforce = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &mg_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": modify_enforce_payload }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mg_modify_enforce.status(), StatusCode::FORBIDDEN);

    // MANAGE_GUILD-only admin CANNOT delete the existing enforce-tier timeout rule via empty rules list
    let delete_enforce_payload = json!({
        "format": "wlm-guild-config-v1",
        "automod": { "rules": [], "escalation_tiers": [] }
    });
    let mg_delete_enforce = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &mg_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": delete_enforce_payload }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mg_delete_enforce.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        db::automod::list_rules(&pool, guild_id)
            .await
            .unwrap()
            .len(),
        2
    );

    // 3. QA-05 invariant: ask_mod.parent_channel_id rejects Announcement (News) channels (TextOnly)
    let news_parent_payload = json!({
        "format": "wlm-guild-config-v1",
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": news_ch.to_string(),
            "staff_alert_channel_id": news_ch.to_string(),
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome",
            "dm_on_close": true
        }
    });
    let news_preview_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": news_parent_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(news_preview_resp.status(), StatusCode::OK);
    let news_preview = body_json(news_preview_resp).await;
    assert_eq!(news_preview["can_apply"], false);
    let news_refs = news_preview["missing_discord_refs"].as_array().unwrap();
    assert_eq!(
        news_refs.len(),
        1,
        "only parent_channel_id should fail TextOnly; staff_alert_channel_id allows News, got: {news_refs:?}"
    );
    assert_eq!(news_refs[0]["section"], "ask_mod");
    assert_eq!(news_refs[0]["field"], "parent_channel_id");
    assert!(
        news_refs[0]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("standard Text channel")
    );

    // Standard Text channel passes ask_mod.parent_channel_id cleanly
    let text_parent_payload = json!({
        "format": "wlm-guild-config-v1",
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": text_ch.to_string(),
            "staff_alert_channel_id": news_ch.to_string(),
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome",
            "dm_on_close": true
        }
    });
    let text_apply_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": text_parent_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(text_apply_resp.status(), StatusCode::OK);
    let saved_am = db::ask_mod::get_settings(&pool, guild_id).await.unwrap();
    assert_eq!(saved_am.parent_channel_id, Some(text_ch as i64));
    assert_eq!(saved_am.staff_alert_channel_id, Some(news_ch as i64));
    assert!(!saved_am.sla_reminder_enabled);
    assert_eq!(saved_am.sla_minutes, 60);
    assert_eq!(saved_am.sla_alert_channel_id, None);
    assert_eq!(saved_am.sla_alert_role_id, None);

    // 4. Ask-a-Mod SLA settings portability: validation + round-trip export/import
    let bad_sla_minutes_payload = json!({
        "format": "wlm-guild-config-v1",
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": text_ch.to_string(),
            "staff_alert_channel_id": news_ch.to_string(),
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome",
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 2
        }
    });
    let bad_sla_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": bad_sla_minutes_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_sla_resp.status(), StatusCode::BAD_REQUEST);

    let everyone_sla_role_payload = json!({
        "format": "wlm-guild-config-v1",
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": text_ch.to_string(),
            "staff_alert_channel_id": news_ch.to_string(),
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome",
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 45,
            "sla_alert_channel_id": text_ch.to_string(),
            "sla_alert_role_id": guild_id.to_string()
        }
    });
    let everyone_sla_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import/preview")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": everyone_sla_role_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(everyone_sla_resp.status(), StatusCode::BAD_REQUEST);

    let valid_sla_payload = json!({
        "format": "wlm-guild-config-v1",
        "ask_mod": {
            "enabled": true,
            "parent_channel_id": text_ch.to_string(),
            "staff_alert_channel_id": news_ch.to_string(),
            "ping_role_ids": [],
            "max_open_per_user": 2,
            "cooldown_minutes": 10,
            "auto_archive_minutes": 1440,
            "welcome_message": "Welcome",
            "dm_on_close": true,
            "sla_reminder_enabled": true,
            "sla_minutes": 45,
            "sla_alert_channel_id": text_ch.to_string(),
            "sla_alert_role_id": safe_self_role.to_string()
        }
    });
    let sla_apply_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/import")
                .header(header::COOKIE, &owner_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "config": valid_sla_payload, "missing_ref_policy": "reject" })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sla_apply_resp.status(), StatusCode::OK);
    let saved_sla = db::ask_mod::get_settings(&pool, guild_id).await.unwrap();
    assert!(saved_sla.sla_reminder_enabled);
    assert_eq!(saved_sla.sla_minutes, 45);
    assert_eq!(saved_sla.sla_alert_channel_id, Some(text_ch as i64));
    assert_eq!(saved_sla.sla_alert_role_id, Some(safe_self_role as i64));

    let export_resp = router
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/config/export")
                .header(header::COOKIE, &owner_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export_resp.status(), StatusCode::OK);
    let exported = body_json(export_resp).await;
    assert_eq!(exported["ask_mod"]["sla_reminder_enabled"], true);
    assert_eq!(exported["ask_mod"]["sla_minutes"], 45);
    assert_eq!(
        exported["ask_mod"]["sla_alert_channel_id"],
        text_ch.to_string()
    );
    assert_eq!(
        exported["ask_mod"]["sla_alert_role_id"],
        safe_self_role.to_string()
    );
    assert!(
        exported["discord_reference_names"]["roles"]
            .get(safe_self_role.to_string())
            .is_some()
    );
}
