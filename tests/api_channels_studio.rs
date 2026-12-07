mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use poise::serenity_prelude::{
    ChannelId, ChannelType, PermissionOverwrite, PermissionOverwriteType, Permissions, PremiumTier,
    RoleId, UserId,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::{
    BulkChannelUpdateRequest, ChannelPositionUpdateItem, CreateChannelRequest,
    GuildSystemChannelRefs, PatchField, StudioForumEmojiDto, StudioForumTagDto,
    UpdateChannelRequest, collect_guild_channel_usages, compute_channel_sync_status,
    compute_guild_max_bitrate, evaluate_channel_studio_actor_access, validate_bulk_action,
    validate_create_channel, validate_edit_channel, validate_position_updates,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::AppState;

use common::{create_signed_session_cookie, test_pool};

fn sample_create_req(kind: &str, name: &str) -> CreateChannelRequest {
    CreateChannelRequest {
        name: name.to_string(),
        kind: kind.to_string(),
        parent_id: None,
        topic: None,
        nsfw: None,
        rate_limit_per_user: None,
        default_auto_archive_duration: None,
        default_thread_rate_limit_per_user: None,
        bitrate: None,
        user_limit: None,
        rtc_region: None,
        video_quality_mode: None,
        available_tags: None,
        default_sort_order: None,
        default_forum_layout: None,
        default_reaction_emoji: None,
        require_tag: None,
        sync_with_category: false,
    }
}

fn empty_update_req() -> UpdateChannelRequest {
    UpdateChannelRequest {
        name: None,
        kind: None,
        parent_id: PatchField::Missing,
        topic: PatchField::Missing,
        nsfw: None,
        rate_limit_per_user: None,
        default_auto_archive_duration: None,
        default_thread_rate_limit_per_user: None,
        bitrate: None,
        user_limit: None,
        rtc_region: PatchField::Missing,
        video_quality_mode: None,
        available_tags: None,
        default_sort_order: PatchField::Missing,
        default_forum_layout: None,
        default_reaction_emoji: PatchField::Missing,
        require_tag: None,
    }
}

#[test]
fn pure_sync_status_bitrate_and_actor_access_guards_work() {
    let cat_id = Some(ChannelId::new(111111111111111111));
    let ow_role = PermissionOverwrite {
        allow: Permissions::VIEW_CHANNEL,
        deny: Permissions::SEND_MESSAGES,
        kind: PermissionOverwriteType::Role(RoleId::new(222222222222222222)),
    };
    let ow_member = PermissionOverwrite {
        allow: Permissions::MANAGE_MESSAGES,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(UserId::new(333333333333333333)),
    };
    let ow_zero = PermissionOverwrite {
        allow: Permissions::empty(),
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Role(RoleId::new(444444444444444444)),
    };

    assert_eq!(
        compute_channel_sync_status(
            ChannelType::Category,
            None,
            std::slice::from_ref(&ow_role),
            None
        ),
        "category"
    );
    assert_eq!(
        compute_channel_sync_status(
            ChannelType::Text,
            None,
            std::slice::from_ref(&ow_role),
            None
        ),
        "uncategorized"
    );
    assert_eq!(
        compute_channel_sync_status(
            ChannelType::Text,
            cat_id,
            std::slice::from_ref(&ow_role),
            None
        ),
        "custom"
    );
    assert_eq!(
        compute_channel_sync_status(
            ChannelType::Text,
            cat_id,
            &[ow_role.clone(), ow_member.clone()],
            Some(&[ow_member, ow_role.clone(), ow_zero])
        ),
        "synced"
    );
    assert_eq!(
        compute_channel_sync_status(
            ChannelType::Text,
            cat_id,
            &[],
            Some(std::slice::from_ref(&ow_role))
        ),
        "custom"
    );

    assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier0, &[]), 96_000);
    assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier1, &[]), 128_000);
    assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier2, &[]), 256_000);
    assert_eq!(compute_guild_max_bitrate(PremiumTier::Tier3, &[]), 384_000);
    assert_eq!(
        compute_guild_max_bitrate(PremiumTier::Tier0, &["VIP_REGIONS".to_string()]),
        384_000
    );

    // Local bypass, bot owner, guild owner, and live Discord admin succeed.
    assert!(
        evaluate_channel_studio_actor_access(
            true,
            false,
            false,
            None,
            None,
            true,
            Permissions::MANAGE_WEBHOOKS
        )
        .is_ok()
    );
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            true,
            false,
            None,
            None,
            true,
            Permissions::MANAGE_WEBHOOKS
        )
        .is_ok()
    );
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            false,
            true,
            None,
            None,
            true,
            Permissions::MANAGE_WEBHOOKS
        )
        .is_ok()
    );
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            false,
            false,
            Some(Permissions::ADMINISTRATOR),
            Some(Permissions::empty()),
            true,
            Permissions::MANAGE_WEBHOOKS
        )
        .is_ok()
    );

    // MANAGE_GUILD-only admin rejected.
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_GUILD),
            Some(Permissions::VIEW_CHANNEL),
            false,
            Permissions::empty()
        )
        .is_err()
    );

    // Missing MANAGE_ROLES rejected for sync.
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_CHANNELS),
            Some(Permissions::VIEW_CHANNEL | Permissions::MANAGE_CHANNELS),
            true,
            Permissions::SEND_MESSAGES
        )
        .is_err()
    );

    // Confused-deputy allow-bit ceiling rejected.
    assert!(
        evaluate_channel_studio_actor_access(
            false,
            false,
            false,
            Some(Permissions::MANAGE_CHANNELS | Permissions::MANAGE_ROLES),
            Some(
                Permissions::VIEW_CHANNEL
                    | Permissions::MANAGE_CHANNELS
                    | Permissions::MANAGE_ROLES
                    | Permissions::SEND_MESSAGES
            ),
            true,
            Permissions::SEND_MESSAGES | Permissions::MANAGE_WEBHOOKS
        )
        .is_err()
    );
}

#[test]
fn pure_validators_enforce_channel_studio_limits() {
    // Topic 1024 vs 4096
    let mut text_too_long = sample_create_req("text", "general");
    text_too_long.topic = Some("a".repeat(1025));
    assert!(validate_create_channel(&text_too_long, None).is_err());

    let mut forum_long_ok = sample_create_req("forum", "help-desk");
    forum_long_ok.topic = Some("a".repeat(2000));
    assert!(validate_create_channel(&forum_long_ok, None).is_ok());

    let mut forum_too_long = sample_create_req("forum", "help-desk");
    forum_too_long.topic = Some("a".repeat(4097));
    assert!(validate_create_channel(&forum_too_long, None).is_err());

    // Category with parent_id rejected.
    let mut nested_cat = sample_create_req("category", "nested");
    nested_cat.parent_id = Some("123456789012345678".to_string());
    assert!(validate_create_channel(&nested_cat, None).is_err());

    // Voice & Stage bitrate / user_limit bounds.
    let mut bad_voice = sample_create_req("voice", "lounge");
    bad_voice.bitrate = Some(128_000);
    assert!(validate_create_channel(&bad_voice, Some(96_000)).is_err());
    assert!(validate_create_channel(&bad_voice, Some(128_000)).is_ok());

    let mut bad_stage = sample_create_req("stage", "town-hall");
    bad_stage.bitrate = Some(96_000);
    assert!(validate_create_channel(&bad_stage, Some(384_000)).is_err());
    bad_stage.bitrate = Some(64_000);
    bad_stage.user_limit = Some(10_001);
    assert!(validate_create_channel(&bad_stage, Some(384_000)).is_err());

    // Forum tag validation: >20 tags, >20 chars, mutually exclusive emoji, require_tag with empty tags.
    let mut too_many_tags = sample_create_req("forum", "qa");
    too_many_tags.available_tags = Some(
        (0..21)
            .map(|i| StudioForumTagDto {
                id: None,
                name: format!("Tag {i}"),
                moderated: false,
                emoji_id: None,
                emoji_name: None,
            })
            .collect(),
    );
    assert!(validate_create_channel(&too_many_tags, None).is_err());

    let mut both_emojis = sample_create_req("forum", "qa");
    both_emojis.available_tags = Some(vec![StudioForumTagDto {
        id: None,
        name: "Bug".to_string(),
        moderated: false,
        emoji_id: Some("123456789012345678".to_string()),
        emoji_name: Some("🐛".to_string()),
    }]);
    assert!(validate_create_channel(&both_emojis, None).is_err());

    let mut req_tag_empty = sample_create_req("forum", "qa");
    req_tag_empty.require_tag = Some(true);
    req_tag_empty.available_tags = Some(vec![]);
    assert!(validate_create_channel(&req_tag_empty, None).is_err());

    // Edit validator rejects no-op, invalid default_reaction_emoji, and clearing tags while require_tag is active.
    assert!(validate_edit_channel(&empty_update_req(), None, None, None, None).is_err());
    let mut bad_reaction = empty_update_req();
    bad_reaction.default_reaction_emoji = PatchField::Value(StudioForumEmojiDto {
        emoji_id: Some("123456789012345678".to_string()),
        emoji_name: Some("🔥".to_string()),
    });
    assert!(
        validate_edit_channel(
            &bad_reaction,
            Some(ChannelType::Forum),
            None,
            Some(1),
            Some(false)
        )
        .is_err()
    );

    let mut clear_tags_when_required = empty_update_req();
    clear_tags_when_required.available_tags = Some(vec![]);
    assert!(
        validate_edit_channel(
            &clear_tags_when_required,
            Some(ChannelType::Forum),
            None,
            Some(2),
            Some(true)
        )
        .is_err()
    );

    // Position updates validation.
    assert!(validate_position_updates(&[]).is_err());
    assert!(
        validate_position_updates(&[
            ChannelPositionUpdateItem {
                id: "123456789012345678".to_string(),
                position: 0,
                parent_id: PatchField::Missing,
                lock_permissions: None,
            },
            ChannelPositionUpdateItem {
                id: "123456789012345678".to_string(),
                position: 1,
                parent_id: PatchField::Missing,
                lock_permissions: None,
            },
        ])
        .is_err()
    );
    assert!(
        validate_position_updates(&[ChannelPositionUpdateItem {
            id: "123456789012345678".to_string(),
            position: 0,
            parent_id: PatchField::Null,
            lock_permissions: Some(true),
        }])
        .is_err()
    );

    // Bulk validation.
    let too_many_bulk = BulkChannelUpdateRequest {
        channel_ids: (0..51)
            .map(|i| format!("123456789012345{:03}", i))
            .collect(),
        action: "sync_permissions".to_string(),
        parent_id: None,
        lock_permissions: false,
        rate_limit_per_user: None,
        nsfw: None,
        default_auto_archive_duration: None,
    };
    assert!(validate_bulk_action(&too_many_bulk).is_err());
}

async fn send_json(
    router: &axum::Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    with_csrf: bool,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    if with_csrf {
        builder = builder.header("X-Requested-With", "fetch");
    }
    let req = if let Some(val) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = router.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, parsed)
}

#[tokio::test]
async fn channels_studio_endpoints_enforce_rbac_csrf_validation_and_offline_fail_closed() {
    let pool = test_pool().await;
    let guild_id = 1_382_491_029_384_756_289u64;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-channels-studio-0123456789abcdef".into(),
    );
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());

    let state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    let ww_cookie =
        create_signed_session_cookie(&state, "ww-sess-ch", 3001, false, false, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-sess-ch", 3002, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "adm-sess-ch", 3003, true, true, true).await;
    let router = api::build_router(state);

    // 1. RBAC: Unauthenticated -> 401; Welcome Wagon & Moderator -> 403; Admin -> 200 offline snapshot.
    let (status, _) = send_json(
        &router,
        Method::GET,
        "/api/channels/studio",
        None,
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = send_json(
        &router,
        Method::GET,
        "/api/channels/studio",
        Some(&ww_cookie),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = send_json(
        &router,
        Method::GET,
        "/api/channels/studio",
        Some(&mod_cookie),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = send_json(
        &router,
        Method::GET,
        "/api/channels/studio",
        Some(&admin_cookie),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["bot_connected"], false);
    assert_eq!(body["guild_id"], guild_id.to_string());
    assert_eq!(body["max_guild_channels"], 500);
    assert_eq!(body["max_category_children"], 50);
    assert_eq!(body["stage_max_bitrate"], 64_000);
    assert_eq!(body["categories"], json!([]));
    assert_eq!(body["uncategorized"], json!([]));

    // Moderator blocked from mutations even with CSRF.
    let (status, _) = send_json(
        &router,
        Method::POST,
        "/api/channels",
        Some(&mod_cookie),
        true,
        Some(json!({ "name": "general", "kind": "text" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // 2. CSRF: All mutating endpoints reject missing X-Requested-With with 403.
    let csrf_cases: Vec<(Method, &str, Option<serde_json::Value>)> = vec![
        (
            Method::POST,
            "/api/channels",
            Some(json!({ "name": "general", "kind": "text" })),
        ),
        (
            Method::PATCH,
            "/api/channels/123456789012345678",
            Some(json!({ "name": "renamed" })),
        ),
        (
            Method::PUT,
            "/api/channels/positions",
            Some(json!({ "positions": [{ "id": "123456789012345678", "position": 0 }] })),
        ),
        (
            Method::POST,
            "/api/channels/123456789012345678/sync-permissions",
            None,
        ),
        (
            Method::POST,
            "/api/channels/123456789012345678/clone",
            Some(json!({ "name": "copy" })),
        ),
        (
            Method::DELETE,
            "/api/channels/123456789012345678?confirm=true",
            None,
        ),
        (
            Method::POST,
            "/api/channels/bulk",
            Some(json!({ "channel_ids": ["123456789012345678"], "action": "sync_permissions" })),
        ),
    ];
    for (method, uri, body) in csrf_cases {
        let (st, _) = send_json(
            &router,
            method.clone(),
            uri,
            Some(&admin_cookie),
            false,
            body,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "Expected 403 CSRF rejection for {method} {uri}"
        );
    }

    // 3. Input validation (400 Bad Request) runs before offline 503.
    let bad_create_cases = vec![
        json!({ "name": "   ", "kind": "text" }),
        json!({ "name": "a".repeat(101), "kind": "text" }),
        json!({ "name": "bad\nname", "kind": "text" }),
        json!({ "name": "general", "kind": "bogus" }),
        json!({ "name": "general", "kind": "text", "topic": "x".repeat(1025) }),
        json!({ "name": "general", "kind": "text", "rate_limit_per_user": 21601 }),
        json!({ "name": "news", "kind": "news", "rate_limit_per_user": 5 }),
        json!({ "name": "general", "kind": "text", "default_auto_archive_duration": 120 }),
        json!({ "name": "vc", "kind": "voice", "bitrate": 4000 }),
        json!({ "name": "vc", "kind": "voice", "user_limit": 100 }),
        json!({ "name": "stage", "kind": "stage", "bitrate": 96000 }),
        json!({ "name": "stage", "kind": "stage", "user_limit": 10001 }),
        json!({ "name": "cat", "kind": "category", "parent_id": "123456789012345678" }),
        json!({ "name": "ch", "kind": "text", "sync_with_category": true }),
        json!({ "name": "forum", "kind": "forum", "require_tag": true, "available_tags": [] }),
        json!({
            "name": "forum",
            "kind": "forum",
            "available_tags": [{
                "name": "this-tag-name-is-way-too-long",
                "moderated": false
            }]
        }),
        json!({
            "name": "forum",
            "kind": "forum",
            "available_tags": [{
                "name": "Bug",
                "moderated": false,
                "emoji_id": "123456789012345678",
                "emoji_name": "🐛"
            }]
        }),
    ];
    for payload in bad_create_cases {
        let (st, _) = send_json(
            &router,
            Method::POST,
            "/api/channels",
            Some(&admin_cookie),
            true,
            Some(payload.clone()),
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "Expected 400 for create payload: {payload}"
        );
    }

    // PATCH validation: invalid snowflake, empty patch, bad slowmode, invalid kind conversion.
    let (st, _) = send_json(
        &router,
        Method::PATCH,
        "/api/channels/not-a-snowflake",
        Some(&admin_cookie),
        true,
        Some(json!({ "name": "ok" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &router,
        Method::PATCH,
        "/api/channels/123456789012345678",
        Some(&admin_cookie),
        true,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &router,
        Method::PATCH,
        "/api/channels/123456789012345678",
        Some(&admin_cookie),
        true,
        Some(json!({ "kind": "voice" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // PUT /positions validation: duplicate IDs, lock_permissions without parent_id.
    let (st, _) = send_json(
        &router,
        Method::PUT,
        "/api/channels/positions",
        Some(&admin_cookie),
        true,
        Some(json!({
            "positions": [
                { "id": "123456789012345678", "position": 0 },
                { "id": "123456789012345678", "position": 1 }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &router,
        Method::PUT,
        "/api/channels/positions",
        Some(&admin_cookie),
        true,
        Some(json!({
            "positions": [
                { "id": "123456789012345678", "position": 0, "lock_permissions": true }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // DELETE validation: missing/false confirm=true rejected with 400.
    let (st, _) = send_json(
        &router,
        Method::DELETE,
        "/api/channels/123456789012345678",
        Some(&admin_cookie),
        true,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &router,
        Method::DELETE,
        "/api/channels/123456789012345678?confirm=false",
        Some(&admin_cookie),
        true,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Bulk validation: unknown action, duplicate IDs, >50 channels, missing params.
    let (st, _) = send_json(
        &router,
        Method::POST,
        "/api/channels/bulk",
        Some(&admin_cookie),
        true,
        Some(json!({
            "channel_ids": ["123456789012345678"],
            "action": "delete_everything"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = send_json(
        &router,
        Method::POST,
        "/api/channels/bulk",
        Some(&admin_cookie),
        true,
        Some(json!({
            "channel_ids": ["123456789012345678", "123456789012345678"],
            "action": "sync_permissions"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Valid write requests fail closed with 503 when bot is offline.
    let valid_offline_cases: Vec<(Method, &str, Option<serde_json::Value>)> = vec![
        (
            Method::POST,
            "/api/channels",
            Some(json!({ "name": "welcome-chat", "kind": "text", "topic": "Say hi!" })),
        ),
        (
            Method::PATCH,
            "/api/channels/123456789012345678",
            Some(json!({ "name": "renamed-chat", "topic": null })),
        ),
        (
            Method::PUT,
            "/api/channels/positions",
            Some(json!({
                "positions": [{
                    "id": "123456789012345678",
                    "position": 1,
                    "parent_id": "223456789012345678",
                    "lock_permissions": true
                }]
            })),
        ),
        (
            Method::POST,
            "/api/channels/123456789012345678/sync-permissions",
            None,
        ),
        (
            Method::POST,
            "/api/channels/123456789012345678/clone",
            Some(json!({ "name": "chat-copy", "copy_permissions": false })),
        ),
        (
            Method::DELETE,
            "/api/channels/123456789012345678?confirm=true&acknowledge_bot_usage=false&reason=Cleanup",
            None,
        ),
        (
            Method::POST,
            "/api/channels/bulk",
            Some(json!({
                "channel_ids": ["123456789012345678"],
                "action": "set_slowmode",
                "rate_limit_per_user": 10
            })),
        ),
    ];
    for (method, uri, body) in valid_offline_cases {
        let (st, _) = send_json(
            &router,
            method.clone(),
            uri,
            Some(&admin_cookie),
            true,
            body,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::SERVICE_UNAVAILABLE,
            "Expected 503 fail-closed when bot offline for {method} {uri}"
        );
    }
}

#[tokio::test]
async fn collect_guild_channel_usages_reads_bot_modules_and_isolates_guilds() {
    let pool = test_pool().await;
    let gid_a = 1_400_000_000_000_000_001u64;
    let gid_b = 1_400_000_000_000_000_002u64;
    let ch_mod_log = 2_400_000_000_000_000_001u64;
    let ch_qa = 2_400_000_000_000_000_002u64;
    let ch_ask_mod = 2_400_000_000_000_000_003u64;
    let ch_rules = 2_400_000_000_000_000_004u64;

    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), gid_a.to_string());
    env.insert("MOD_LOG_CHANNEL_ID".into(), ch_mod_log.to_string());
    env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());

    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    // Seed guild A Q&A settings and Ask a Mod settings.
    db::qa::settings::upsert_settings(
        &pool,
        gid_a,
        &db::qa::settings::QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: Some(ch_mod_log),
            helper_channel_id: None,
            helper_role_id: None,
            default_forum_channel_id: Some(ch_qa),
            forum_sync_enabled: true,
            forum_auto_archive_on_close: true,
            escalation_enabled: true,
            xp_awards_enabled: false,
            xp_accepted_answer: 25,
            xp_highly_voted_question: 10,
            xp_highly_voted_answer: 15,
            highly_voted_question_threshold: 5,
            highly_voted_answer_threshold: 3,
            questions_per_day: 5,
            answers_per_day: 20,
        },
    )
    .await
    .unwrap();

    db::ask_mod::settings::upsert_settings(
        &pool,
        gid_a,
        &db::ask_mod::settings::AskModSettingsUpdate {
            enabled: true,
            parent_channel_id: Some(ch_ask_mod),
            staff_alert_channel_id: Some(ch_mod_log),
            ping_role_ids: vec![],
            max_open_per_user: 3,
            cooldown_minutes: 5,
            auto_archive_minutes: 1440,
            welcome_message: None,
            dm_on_close: true,
        },
    )
    .await
    .unwrap();

    let sys_refs = GuildSystemChannelRefs {
        rules_channel_id: Some(ch_rules),
        ..Default::default()
    };

    let usages_a = collect_guild_channel_usages(&state, gid_a, Some(&sys_refs)).await;
    let mod_keys: Vec<&str> = usages_a
        .get(&ch_mod_log)
        .unwrap()
        .iter()
        .map(|b| b.key.as_str())
        .collect();
    assert!(mod_keys.contains(&"mod_log"));
    assert!(mod_keys.contains(&"qa_mod_alerts"));
    assert!(mod_keys.contains(&"ask_mod_alerts"));

    let qa_keys: Vec<&str> = usages_a
        .get(&ch_qa)
        .unwrap()
        .iter()
        .map(|b| b.key.as_str())
        .collect();
    assert!(qa_keys.contains(&"qa_default_forum"));

    let am_keys: Vec<&str> = usages_a
        .get(&ch_ask_mod)
        .unwrap()
        .iter()
        .map(|b| b.key.as_str())
        .collect();
    assert!(am_keys.contains(&"ask_mod"));

    let rules_keys: Vec<&str> = usages_a
        .get(&ch_rules)
        .unwrap()
        .iter()
        .map(|b| b.key.as_str())
        .collect();
    assert!(rules_keys.contains(&"discord_rules"));

    // Guild B must not inherit Guild A's DB channel usages.
    let usages_b = collect_guild_channel_usages(&state, gid_b, None).await;
    assert!(!usages_b.contains_key(&ch_qa));
    assert!(!usages_b.contains_key(&ch_ask_mod));
}
