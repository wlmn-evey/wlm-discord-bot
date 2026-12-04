mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

#[tokio::test]
async fn hardening_https_origin_normalize_reason_and_bad_queue_row() {
    use wlm_discord_bot::serde_snowflake::normalize_reason;

    // 1. normalize_reason trims, falls back on whitespace-only, and safely truncates multibyte UTF-8
    assert_eq!(normalize_reason("   \t\n  ", 450), "No reason provided");
    assert_eq!(
        normalize_reason("  spamming links  ", 450),
        "spamming links"
    );
    let long_emoji = "🍅".repeat(500);
    let truncated = normalize_reason(&long_emoji, 450);
    assert_eq!(truncated.chars().count(), 450);
    assert!(truncated.ends_with("..."));

    // 2. Graduation queue removes corrupted negative user_id rows directly
    let pool = test_pool().await;
    let test_guild_id: u64 = 1_382_491_029_384_756_289;
    sqlx::query("INSERT INTO graduation_queue (guild_id, user_id) VALUES ($1, -42)")
        .bind(test_guild_id as i64)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        db::graduations::list_pending_graduations(&pool, test_guild_id)
            .await
            .unwrap()
            .len(),
        1
    );
    db::graduations::remove_from_queue(&pool, test_guild_id, -42)
        .await
        .unwrap();
    assert!(
        db::graduations::list_pending_graduations(&pool, test_guild_id)
            .await
            .unwrap()
            .is_empty()
    );

    // 3. Config rejects >256-char pronoun regex & HTTPS redirect rejects plain-HTTP same-host Origin
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), "1382491029384756289".into());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
    env.insert(
        "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
        "true".into(),
    );
    env.insert("DASHBOARD_ORIGIN".into(), "https://dash.example.com".into());
    env.insert(
        "DISCORD_REDIRECT_URI".into(),
        "https://bot.example.com/api/auth/callback".into(),
    );
    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let router = api::build_router(state);

    let overlong_regex = serde_json::json!({
        "welcome_graduation_threshold": 50,
        "pronoun_regex": "a".repeat(257)
    });
    let re_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(overlong_regex.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(re_resp.status(), StatusCode::BAD_REQUEST);

    let http_downgrade = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/logout")
                .header("x-requested-with", "fetch")
                .header(header::HOST, "bot.example.com")
                .header(header::ORIGIN, "http://bot.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(http_downgrade.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn config_cleared_fields_prevent_env_snapback_and_regex_tester_works() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "WELCOME_WAGON_REPORT_CHANNEL_ID".into(),
        "111222333444".into(),
    );
    env.insert("MOD_LOG_CHANNEL_ID".into(), "222333444555".into());
    env.insert("FLAG_ALERT_CHANNEL_ID".into(), "333444555666".into());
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
        create_signed_session_cookie(&state, "sess-cfg-admin", 3001, true, true, true).await;
    let router = api::build_router(state);

    // Initial GET reflects .env defaults and omits removed Google Sheets fields
    let initial = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(initial.status(), StatusCode::OK);
    let initial_json: serde_json::Value =
        serde_json::from_slice(&initial.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(initial_json["mod_log_channel_id"], "222333444555");
    assert!(initial_json.get("gsheet_spreadsheet_id").is_none());
    assert!(initial_json.get("sheets_key_present").is_none());

    // Legacy Google Sheets tester endpoint is completely removed (404)
    let removed_sheets = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-sheets")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(removed_sheets.status(), StatusCode::NOT_FOUND);

    // Partial PUT omitting `flag_alert_channel_id` MUST preserve `.env` fallbacks
    let partial_body = serde_json::json!({
        "welcome_graduation_threshold": 55,
        "pronoun_regex": r"\([^()]*\/[^()]*\)",
        "level_up_announcements": true
    });
    let partial_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(partial_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(partial_resp.status(), StatusCode::OK);
    let partial_json: serde_json::Value =
        serde_json::from_slice(&partial_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(partial_json["welcome_graduation_threshold"], 55);
    assert_eq!(partial_json["flag_alert_channel_id"], "333444555666");
    assert_eq!(partial_json["mod_log_channel_id"], "222333444555");

    // Explicit PUT clearing optional .env-backed fields -> MUST stay null (no snap-back!)
    let update_body = serde_json::json!({
        "welcome_graduation_threshold": 60,
        "welcome_wagon_report_channel_id": "",
        "pronoun_regex": r"\([^()]*\/[^()]*\)",
        "pronoun_format_hint": "Name (they/them)",
        "mod_log_channel_id": null,
        "flag_alert_channel_id": "",
        "level_up_channel_id": null,
        "level_up_announcements": false,
        "sam_excluded_channel_ids": ["999888777666"],
        "sam_excluded_category_ids": ["888777666555"]
    });
    let put_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(update_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status(), StatusCode::OK);
    let put_json: serde_json::Value =
        serde_json::from_slice(&put_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(put_json["mod_log_channel_id"].is_null());
    assert!(put_json["welcome_wagon_report_channel_id"].is_null());
    assert!(put_json["flag_alert_channel_id"].is_null());
    assert_eq!(put_json["pronoun_format_hint"], "Name (they/them)");
    assert_eq!(put_json["sam_excluded_channel_ids"][0], "999888777666");

    let (logs, total) = db::moderation::list_actions_filtered(
        &pool,
        guild_id,
        &db::moderation::ModerationLogFilter {
            action: Some("config_updated"),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total, 2);
    assert_eq!(logs[0].moderator_id, 3001);

    // Pre-save pronoun regex tester: valid + invalid patterns
    let valid_test = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "pattern": r"\([^()]*\/[^()]*\)",
                        "sample_nicknames": ["Alex (they/them)", "NoPronouns", "she/her"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid_test.status(), StatusCode::OK);
    let vt_json: serde_json::Value =
        serde_json::from_slice(&valid_test.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(vt_json["valid"], true);
    assert_eq!(vt_json["sample_results"][0]["matches"], true);
    assert_eq!(vt_json["sample_results"][1]["matches"], false);
    assert_eq!(vt_json["sample_results"][2]["matches"], false);

    // Multi-set nicknames pass the tester even when evaluating a single-set legacy preset regex
    let multi_set_test = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "pattern": r"[(\[][a-zA-Z]{1,10}(?:\s*/\s*[a-zA-Z]{1,10})+[)\]]",
                        "sample_nicknames": [
                            "Kai (she/her, they/them)",
                            "Sam (he/him & they/them)",
                            "Riley (she/her) (they/them)",
                            "Alex [she/her | they/them]",
                            "Morgan (any)",
                            "Jo (none)",
                            "Alex (she/her, notpronouns)",
                            "NoPronouns"
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(multi_set_test.status(), StatusCode::OK);
    let ms_json: serde_json::Value = serde_json::from_slice(
        &multi_set_test
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(ms_json["valid"], true);
    assert_eq!(ms_json["sample_results"][0]["matches"], true);
    assert_eq!(ms_json["sample_results"][1]["matches"], true);
    assert_eq!(ms_json["sample_results"][2]["matches"], true);
    assert_eq!(ms_json["sample_results"][3]["matches"], true);
    assert_eq!(ms_json["sample_results"][4]["matches"], true);
    assert_eq!(ms_json["sample_results"][5]["matches"], true);
    assert_eq!(ms_json["sample_results"][6]["matches"], false);
    assert_eq!(ms_json["sample_results"][7]["matches"], false);

    let invalid_test = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "pattern": "[unclosed(" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_test.status(), StatusCode::OK);
    let it_json: serde_json::Value =
        serde_json::from_slice(&invalid_test.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(it_json["valid"], false);
    assert!(it_json["error"].as_str().unwrap().contains("isn't valid"));

    // Oversized sample nickname (>128 chars) is rejected cleanly without unbounded regex matching
    let oversized_sample = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/config/test-pronoun-regex")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "pattern": r"\(.+/.+\)",
                        "sample_nicknames": ["a".repeat(200)]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized_sample.status(), StatusCode::OK);
    let os_json: serde_json::Value = serde_json::from_slice(
        &oversized_sample
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(os_json["valid"], false);
    assert!(os_json["error"].as_str().unwrap().contains("128"));
}

#[tokio::test]
async fn splatted_role_config_api_handles_auto_disable_preserve_reserved_and_offline() {
    let pool = test_pool().await;
    let guild_id: u64 = 1_382_491_029_384_756_289;
    let member_role_id: u64 = 1_400_000_000_000_000_001;
    let mod_role_id: u64 = 1_400_000_000_000_000_002;
    let saved_cosmetic_role_id: u64 = 1_400_000_000_000_000_055;
    let other_cosmetic_role_id: u64 = 1_400_000_000_000_000_099;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), member_role_id.to_string());
    env.insert("FLAG_MODERATOR_ROLE_IDS".into(), mod_role_id.to_string());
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
        create_signed_session_cookie(&state, "sess-splat-admin", 3002, true, true, true).await;
    let router = api::build_router(state);

    // 1. Default state is Auto-create (id = null, disabled = false).
    let get_init = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_init.status(), StatusCode::OK);
    let init_json: serde_json::Value =
        serde_json::from_slice(&get_init.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(init_json["tomato_splatted_role_id"].is_null());
    assert_eq!(init_json["tomato_splatted_role_disabled"], false);

    // 2. Explicit `null` disables the cosmetic role (`tomato_splatted_role_disabled = true`).
    let disable_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 50,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": null
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(disable_resp.status(), StatusCode::OK);
    let disable_json: serde_json::Value =
        serde_json::from_slice(&disable_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert!(disable_json["tomato_splatted_role_id"].is_null());
    assert_eq!(disable_json["tomato_splatted_role_disabled"], true);

    // 3. Partial PUT omitting `tomato_splatted_role_id` preserves disabled state.
    let omit_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 55,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(omit_resp.status(), StatusCode::OK);
    let omit_json: serde_json::Value =
        serde_json::from_slice(&omit_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(omit_json["tomato_splatted_role_disabled"], true);

    // 4. Setting `"auto"` clears the disabled flag and returns to Auto-create mode.
    let auto_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 55,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": "auto"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auto_resp.status(), StatusCode::OK);
    let auto_json: serde_json::Value =
        serde_json::from_slice(&auto_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(auto_json["tomato_splatted_role_id"].is_null());
    assert_eq!(auto_json["tomato_splatted_role_disabled"], false);

    // 5. Reserved roles (@everyone, onboarding, moderator) are rejected with 400.
    for bad_id in [guild_id, member_role_id, mod_role_id] {
        let bad_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/config")
                    .header(header::COOKIE, &admin_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "welcome_graduation_threshold": 55,
                            "pronoun_regex": r"\([^()]*\/[^()]*\)",
                            "tomato_splatted_role_id": bad_id.to_string()
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 6. Selecting a new explicit role while the bot is offline returns 503.
    let offline_new = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 55,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": other_cosmetic_role_id.to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(offline_new.status(), StatusCode::SERVICE_UNAVAILABLE);

    // 7. Keeping an already-saved role ID while editing other settings offline succeeds (200).
    db::settings::set_tomato_splatted_role_id(&pool, guild_id, Some(saved_cosmetic_role_id), false)
        .await
        .unwrap();
    let keep_saved = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/config")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 65,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)",
                        "tomato_splatted_role_id": saved_cosmetic_role_id.to_string()
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(keep_saved.status(), StatusCode::OK);
    let keep_json: serde_json::Value =
        serde_json::from_slice(&keep_saved.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(
        keep_json["tomato_splatted_role_id"],
        saved_cosmetic_role_id.to_string()
    );
    assert_eq!(keep_json["tomato_splatted_role_disabled"], false);
    assert_eq!(keep_json["welcome_graduation_threshold"], 65);
}

#[tokio::test]
async fn per_guild_bot_nickname_defaults_isolation_validation_rbac_and_rate_limit() {
    let pool = test_pool().await;
    let guild_a: u64 = 1_382_491_029_384_756_289;
    let guild_b: u64 = 1_382_491_029_384_756_290;

    db::guilds::upsert_guild(&pool, guild_a, "Guild Alpha", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, guild_b, "Guild Beta", None, true)
        .await
        .unwrap();

    let mut env = HashMap::new();
    env.insert("PRIMARY_GUILD_ID".into(), guild_a.to_string());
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
        create_signed_session_cookie(&state, "sess-botnick-admin", 4001, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "sess-botnick-mod", 4002, false, true, false).await;

    // Grant per-guild session access explicitly on both guilds.
    db::sessions::upsert_user_guild_access(&pool, 4001, guild_a, true, true, true, true)
        .await
        .unwrap();
    db::sessions::upsert_user_guild_access(&pool, 4001, guild_b, true, true, true, true)
        .await
        .unwrap();
    db::sessions::upsert_user_guild_access(&pool, 4002, guild_a, false, true, false, true)
        .await
        .unwrap();

    let router = api::build_router(state.clone());

    // 1. Default config & metadata report `WLMNOP` with no custom nickname.
    let init_cfg = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{guild_a}/config"))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(init_cfg.status(), StatusCode::OK);
    let init_cfg_json: serde_json::Value =
        serde_json::from_slice(&init_cfg.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(init_cfg_json["bot_nickname"].is_null());
    assert_eq!(init_cfg_json["bot_display_name"], "WLMNOP");
    assert_eq!(init_cfg_json["bot_global_name"], "WLMNOP");
    assert_eq!(init_cfg_json["bot_can_change_nickname"], false);

    let init_meta = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/guilds/{guild_a}/guild/metadata"))
                .header(header::COOKIE, &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(init_meta.status(), StatusCode::OK);
    let init_meta_json: serde_json::Value =
        serde_json::from_slice(&init_meta.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert!(init_meta_json["bot_nickname"].is_null());
    assert_eq!(init_meta_json["bot_display_name"], "WLMNOP");
    assert_eq!(state.bot_display_name(None).await, "WLMNOP");

    // 2. Per-guild persistence is isolated and survives unrelated PUT /api/config saves.
    db::settings::set_bot_nickname(&pool, guild_a, Some("StudyBuddy"))
        .await
        .unwrap();
    state.invalidate_guild_config(guild_a);

    assert_eq!(state.bot_display_name(Some(guild_a)).await, "StudyBuddy");
    assert_eq!(state.bot_display_name(Some(guild_b)).await, "WLMNOP");
    let nick_map = db::settings::list_bot_nicknames(&pool).await.unwrap();
    assert_eq!(
        nick_map.get(&guild_a).map(String::as_str),
        Some("StudyBuddy")
    );
    assert!(!nick_map.contains_key(&guild_b));

    let save_other = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/guilds/{guild_a}/config"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "welcome_graduation_threshold": 42,
                        "pronoun_regex": r"\([^()]*\/[^()]*\)"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_other.status(), StatusCode::OK);
    let save_other_json: serde_json::Value =
        serde_json::from_slice(&save_other.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(save_other_json["bot_nickname"], "StudyBuddy");
    assert_eq!(save_other_json["bot_display_name"], "StudyBuddy");

    // 3. CSRF and Admin RBAC checks on PUT /api/config/bot-nickname.
    let no_csrf = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/guilds/{guild_a}/config/bot-nickname"))
                .header(header::COOKIE, &admin_cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "nickname": "Helper" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    let mod_denied = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/guilds/{guild_a}/config/bot-nickname"))
                .header(header::COOKIE, &mod_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "nickname": "Helper" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_denied.status(), StatusCode::FORBIDDEN);

    // 4. Input validation rejects >32 chars, control chars, and @everyone/@here before touching Discord.
    for bad_nick in [
        "x".repeat(33),
        "Line\nBreak".into(),
        "Ping @everyone".into(),
    ] {
        let bad_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/guilds/{guild_a}/config/bot-nickname"))
                    .header(header::COOKIE, &admin_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "nickname": bad_nick }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 5. Offline bot fails closed with 503 (`bot_offline`) without mutating persisted nickname,
    //    and enforces per-guild rate limit (5 / 60s) isolated between Guild A and Guild B.
    for _ in 0..5 {
        let offline_resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/api/guilds/{guild_a}/config/bot-nickname"))
                    .header(header::COOKIE, &admin_cookie)
                    .header("x-requested-with", "fetch")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({ "nickname": "NewName" }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(offline_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body: serde_json::Value =
            serde_json::from_slice(&offline_resp.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(body["code"], "bot_offline");
    }

    let rate_limited = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/guilds/{guild_a}/config/bot-nickname"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "nickname": "NewName" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rate_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    let rl_body: serde_json::Value =
        serde_json::from_slice(&rate_limited.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(rl_body["code"], "rate_limited");

    // Guild B still gets 503 (not rate-limited by Guild A), and Guild A's saved nickname is untouched.
    let guild_b_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(format!("/api/guilds/{guild_b}/config/bot-nickname"))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "nickname": "BetaBot" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guild_b_resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.bot_display_name(Some(guild_a)).await, "StudyBuddy");
}
