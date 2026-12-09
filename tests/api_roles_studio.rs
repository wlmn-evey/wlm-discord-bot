mod common;

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    MockDiscordGuildSpec, MockDiscordServer, create_signed_session_cookie, mock_discord_channel,
    mock_discord_member, mock_discord_role, test_pool,
};
use serenity::model::channel::{ChannelType, PermissionOverwrite, PermissionOverwriteType};
use serenity::model::id::RoleId;
use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::{
    MAX_AUDIT_PERM_NAMES, MAX_DISCORD_GUILD_ROLES, bounded_permission_names,
    collect_guild_role_usages,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::AdminAuditFilter;
use wlm_discord_bot::db::ask_mod::settings::AskModSettingsUpdate;
use wlm_discord_bot::db::automod::AutomodRuleInput;
use wlm_discord_bot::db::donations::DonationSettingsUpdate;
use wlm_discord_bot::db::onboarding::census::{UpsertCensusCategoryInput, UpsertCensusOptionInput};
use wlm_discord_bot::db::onboarding::self_roles::{
    UpsertSelfRoleGroupInput, UpsertSelfRoleOptionInput,
};
use wlm_discord_bot::db::qa::settings::QaSettingsUpdate;
use wlm_discord_bot::db::xp_ledger::UpdateXpSettingsInput;
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 1_382_491_029_384_756_701;
const GUILD_B: u64 = 1_382_491_029_384_756_702;
const ADMIN_UID: u64 = 900_000_000_000_000_701;
const MOD_UID: u64 = 900_000_000_000_000_702;

fn build_test_state(pool: sqlx::PgPool) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert("ALLOWED_GUILD_IDS".into(), format!("{GUILD_A},{GUILD_B}"));
    env.insert(
        "SESSION_SECRET".into(),
        "test-secret-roles-studio-0123456789abcdef0123456789".into(),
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
    csrf: bool,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if csrf {
        builder = builder.header("x-requested-with", "fetch");
    }
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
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

#[tokio::test]
async fn role_studio_endpoints_enforce_rbac_csrf_validation_and_offline_handling() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Studio Guild A", None, true)
        .await
        .unwrap();
    let state = build_test_state(pool);
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-sess-studio", MOD_UID, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "adm-sess-studio", ADMIN_UID, true, true, true).await;
    let router = api::build_router(state);

    let role_id = "123456789012345678";
    let everyone_id = GUILD_A.to_string();

    // 1. Unauthenticated requests -> 401
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/roles".to_string(),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::PATCH,
            format!("/api/roles/{role_id}"),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::POST,
            format!("/api/roles/{role_id}/clone"),
            Some(json!({})),
        ),
        (
            Method::DELETE,
            format!("/api/roles/{role_id}?confirm=true"),
            None,
        ),
    ] {
        let (status, _) = send_req(&router, method, &uri, None, true, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "expected 401 for {uri}");
    }

    // 2. Non-admin Moderator -> 403
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/roles".to_string(),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::PATCH,
            format!("/api/roles/{role_id}"),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::POST,
            format!("/api/roles/{role_id}/clone"),
            Some(json!({})),
        ),
        (
            Method::DELETE,
            format!("/api/roles/{role_id}?confirm=true"),
            None,
        ),
    ] {
        let (status, _) = send_req(&router, method, &uri, Some(&mod_cookie), true, body).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "expected 403 for mod on {uri}"
        );
    }

    // 3. CSRF header missing -> 403 for Admin on all mutating endpoints
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/roles".to_string(),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::PATCH,
            format!("/api/roles/{role_id}"),
            Some(json!({"name": "Helpers"})),
        ),
        (
            Method::POST,
            format!("/api/roles/{role_id}/clone"),
            Some(json!({})),
        ),
        (
            Method::DELETE,
            format!("/api/roles/{role_id}?confirm=true"),
            None,
        ),
    ] {
        let (status, _) = send_req(&router, method, &uri, Some(&admin_cookie), false, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "expected CSRF 403 on {uri}");
    }

    // 4. Stateless input validation returns 400 even when bot is offline
    let bad_creates = [
        json!({"name": "   "}),
        json!({"name": "@everyone"}),
        json!({"name": "x".repeat(101)}),
        json!({"name": "Bad\u{202E}Name"}),
        json!({"name": "Valid", "color": 0x0100_0000u32}),
        json!({"name": "Valid", "permissions": (1u64 << 47).to_string()}),
        json!({"name": "AdminRole", "permissions": Permissions::ADMINISTRATOR.bits().to_string()}),
        json!({"name": "Valid", "position": 0}),
    ];
    for payload in bad_creates {
        let (status, body) = send_req(
            &router,
            Method::POST,
            "/api/roles",
            Some(&admin_cookie),
            true,
            Some(payload.clone()),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "payload={payload}, body={body}"
        );
    }

    // Empty PATCH rejected (400)
    let (status, _) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{role_id}"),
        Some(&admin_cookie),
        true,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // @everyone non-permission edit rejected (400)
    let (status, body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{everyone_id}"),
        Some(&admin_cookie),
        true,
        Some(json!({"name": "Changed", "permissions": "0"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // @everyone ADMINISTRATOR grant rejected (400)
    let (status, body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{everyone_id}"),
        Some(&admin_cookie),
        true,
        Some(json!({
            "permissions": Permissions::ADMINISTRATOR.bits().to_string(),
            "confirm_administrator": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Clone @everyone rejected (400)
    let (status, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/roles/{everyone_id}/clone"),
        Some(&admin_cookie),
        true,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Delete missing confirm=true rejected (400)
    let (status, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/roles/{role_id}"),
        Some(&admin_cookie),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Delete @everyone rejected (400)
    let (status, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/roles/{everyone_id}?confirm=true"),
        Some(&admin_cookie),
        true,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // 5. Valid Admin requests fail closed with 503 when bot is offline
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/roles".to_string(),
            Some(json!({"name": "Helpers", "color": 0x2F5233, "permissions": "1024"})),
        ),
        (
            Method::PATCH,
            format!("/api/roles/{role_id}"),
            Some(json!({"name": "Updated Helpers"})),
        ),
        (
            Method::POST,
            format!("/api/roles/{role_id}/clone"),
            Some(json!({"name": "Helpers (Copy)", "copy_overwrites": true})),
        ),
        (
            Method::DELETE,
            format!("/api/roles/{role_id}?confirm=true&acknowledge_bot_usage=false"),
            None,
        ),
    ] {
        let (status, body) = send_req(&router, method, &uri, Some(&admin_cookie), true, body).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "expected offline 503 on {uri}, got {body}"
        );
    }

    // 6. GET /api/roles/matrix exposes all new Role Studio capability fields cleanly offline
    let (status, matrix_json) = send_req(
        &router,
        Method::GET,
        "/api/roles/matrix",
        Some(&admin_cookie),
        false,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(matrix_json["bot_connected"], false);
    assert_eq!(matrix_json["actor_can_manage_roles"], false);
    assert_eq!(matrix_json["actor_is_discord_admin"], false);
    assert_eq!(matrix_json["actor_is_guild_owner"], false);
    assert_eq!(matrix_json["actor_effective_permissions"], "0");
    assert_eq!(matrix_json["bot_effective_permissions"], "0");
    assert_eq!(matrix_json["grantable_permissions"], "0");
    assert_eq!(matrix_json["role_limit_max"], MAX_DISCORD_GUILD_ROLES);
}

#[tokio::test]
async fn collect_guild_role_usages_covers_all_15_sources_with_multi_guild_isolation() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Guild Alpha", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Guild Beta", None, true)
        .await
        .unwrap();

    let state = build_test_state(pool.clone());

    // Distinct role IDs for all 15 sources in GUILD_A
    let r_member: u64 = 700_000_000_000_000_001;
    let r_waiting: u64 = 700_000_000_000_000_002;
    let r_ww: u64 = 700_000_000_000_000_003;
    let r_new_in_town: u64 = 700_000_000_000_000_004;
    let r_flag_mod: u64 = 700_000_000_000_000_005;
    let r_splatted: u64 = 700_000_000_000_000_006;
    let r_supporter: u64 = 700_000_000_000_000_007;
    let r_level_10: u64 = 700_000_000_000_000_008;
    let r_xp_mult: u64 = 700_000_000_000_000_009;
    let r_xp_excl: u64 = 700_000_000_000_000_010;
    let r_self_role: u64 = 700_000_000_000_000_011;
    let r_census: u64 = 700_000_000_000_000_012;
    let r_qa_helper: u64 = 700_000_000_000_000_013;
    let r_ask_mod: u64 = 700_000_000_000_000_014;
    let r_automod_exempt: u64 = 700_000_000_000_000_015;
    let r_guild_b_only: u64 = 700_000_000_000_000_099;

    // 7. Donations supporter role
    db::donations::upsert_settings(
        &pool,
        GUILD_A,
        &DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: "https://givebutter.com/example".to_string(),
            supporter_role_id: Some(r_supporter),
            alert_channel_id: None,
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: true,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();

    // 8. Level role rewards
    db::levels::upsert_level_role_reward(&pool, GUILD_A, 10, r_level_10, 0)
        .await
        .unwrap();
    db::levels::upsert_level_role_reward(&pool, GUILD_B, 5, r_guild_b_only, 0)
        .await
        .unwrap();

    // 9. XP role multipliers
    db::xp_ledger::upsert_role_multiplier(&pool, GUILD_A, r_xp_mult, 1.5)
        .await
        .unwrap();

    // 10. XP excluded roles
    db::xp_ledger::upsert_xp_settings(
        &pool,
        GUILD_A,
        &UpdateXpSettingsInput {
            message_xp_enabled: true,
            message_xp_min: 15,
            message_xp_max: 25,
            message_cooldown_seconds: 60,
            message_min_length: 1,
            message_daily_cap: 1500,
            voice_xp_enabled: false,
            voice_xp_per_interval: 10,
            voice_interval_minutes: 5,
            voice_daily_cap: 500,
            voice_min_channel_members: 2,
            reaction_xp_enabled: false,
            reaction_xp_min: 2,
            reaction_xp_max: 5,
            reaction_cooldown_seconds: 30,
            reaction_daily_cap: 300,
            admin_daily_award_cap: 50_000,
            excluded_role_ids: vec![r_xp_excl.to_string()],
        },
    )
    .await
    .unwrap();

    // 11. Self-Roles
    let sr_group = db::onboarding::self_roles::create_group(
        &pool,
        GUILD_A,
        Some(ADMIN_UID),
        &UpsertSelfRoleGroupInput {
            name: "Hobbies".to_string(),
            description: "Pick hobbies".to_string(),
            selection_mode: "multi".to_string(),
            max_selections: 5,
            sort_order: 0,
            is_enabled: false, // Intentionally disabled to confirm enabled_only=false catches it
        },
    )
    .await
    .unwrap();
    db::onboarding::self_roles::add_option(
        &pool,
        GUILD_A,
        sr_group.id,
        &UpsertSelfRoleOptionInput {
            role_id: r_self_role,
            label: "Gardening".to_string(),
            description: "Gardeners".to_string(),
            emoji: None,
            sort_order: 0,
        },
    )
    .await
    .unwrap();

    // 12. Onboarding Census
    let census_cat = db::onboarding::census::create_category(
        &pool,
        GUILD_A,
        Some(ADMIN_UID),
        &UpsertCensusCategoryInput {
            name: "Regions".to_string(),
            prompt: "Where do you live?".to_string(),
            selection_mode: "single".to_string(),
            max_selections: 1,
            sort_order: 0,
            is_enabled: true,
        },
    )
    .await
    .unwrap();
    db::onboarding::census::add_option(
        &pool,
        GUILD_A,
        census_cat.id,
        &UpsertCensusOptionInput {
            label: "Northeast".to_string(),
            description: "NE".to_string(),
            emoji: None,
            role_id: Some(r_census),
            sort_order: 0,
        },
    )
    .await
    .unwrap();

    // 13. Community Q&A helper role
    db::qa::upsert_settings(
        &pool,
        GUILD_A,
        &QaSettingsUpdate {
            enabled: true,
            public_web_enabled: true,
            mod_alert_channel_id: None,
            helper_channel_id: None,
            helper_role_id: Some(r_qa_helper),
            default_forum_channel_id: None,
            forum_sync_enabled: false,
            forum_auto_archive_on_close: false,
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

    // 14. Ask a Mod ping roles
    db::ask_mod::upsert_settings(
        &pool,
        GUILD_A,
        &AskModSettingsUpdate {
            enabled: true,
            parent_channel_id: None,
            staff_alert_channel_id: None,
            ping_role_ids: vec![r_ask_mod.to_string()],
            max_open_per_user: 2,
            cooldown_minutes: 5,
            auto_archive_minutes: 1440,
            welcome_message: None,
            dm_on_close: true,
        },
    )
    .await
    .unwrap();

    // 15. AutoMod exempt roles across 2 rules (aggregated count = 2)
    for idx in 1..=2 {
        db::automod::create_rule(
            &pool,
            GUILD_A,
            ADMIN_UID,
            &AutomodRuleInput {
                name: format!("Spam Filter {idx}"),
                rule_type: "keyword".to_string(),
                pattern: format!("badword{idx}"),
                config_json: json!({}),
                tier: "soft".to_string(),
                action: "warn".to_string(),
                action_duration_minutes: None,
                track: "content".to_string(),
                exempt_channel_ids: vec![],
                exempt_role_ids: vec![r_automod_exempt.to_string()],
                enabled: true,
            },
        )
        .await
        .unwrap();
    }

    // Populate sources 1-6 on ResolvedGuildConfig for GUILD_A
    let mut gcfg_a = (*state.guild_config(GUILD_A).await).clone();
    gcfg_a.approval_member_role_id = Some(r_member);
    gcfg_a.approval_unapproved_role_id = Some(r_waiting);
    gcfg_a.welcome_wagon_role_id = Some(r_ww);
    gcfg_a.welcome_new_in_town_role_id = Some(r_new_in_town);
    gcfg_a.flag_moderator_role_ids = HashSet::from([r_flag_mod]);
    gcfg_a.tomato_splatted_role_id = Some(r_splatted);

    let usages_a = collect_guild_role_usages(&pool, &gcfg_a, &state.config, GUILD_A).await;

    let expected = [
        (r_member, "Member Role"),
        (r_waiting, "Waiting Room"),
        (r_ww, "Welcome Wagon"),
        (r_new_in_town, "New In Town"),
        (r_flag_mod, "Flag Mod"),
        (r_splatted, "Splatted"),
        (r_supporter, "Supporter"),
        (r_level_10, "Level 10 Reward"),
        (r_xp_mult, "XP 1.5x"),
        (r_xp_excl, "XP Excluded"),
        (r_self_role, "Self-Role: Hobbies"),
        (r_census, "Census: Regions"),
        (r_qa_helper, "Q&A Helper"),
        (r_ask_mod, "Ask a Mod Ping"),
        (r_automod_exempt, "Automod Exempt (2)"),
    ];
    for (rid, expected_label) in expected {
        let labels: Vec<&str> = usages_a
            .get(&rid)
            .map(|list| list.iter().map(|u| u.label.as_str()).collect())
            .unwrap_or_default();
        assert!(
            labels.contains(&expected_label),
            "role {rid} missing expected usage '{expected_label}', got {labels:?}"
        );
    }
    assert!(
        !usages_a.contains_key(&r_guild_b_only),
        "GUILD_A usages must not include GUILD_B roles"
    );

    // Verify GUILD_B isolation
    let gcfg_b = state.guild_config(GUILD_B).await;
    let usages_b = collect_guild_role_usages(&pool, &gcfg_b, &state.config, GUILD_B).await;
    assert_eq!(usages_b.len(), 1);
    assert_eq!(usages_b[&r_guild_b_only][0].label, "Level 5 Reward");
}

#[tokio::test]
async fn role_studio_online_mutations_enforce_rbac_ceilings_conflicts_and_emit_real_audit_logs() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Online Roles Guild A", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Online Roles Guild B", None, true)
        .await
        .unwrap();

    let (granted_names, granted_count) = bounded_permission_names(Permissions::all());
    assert_eq!(granted_count, 52);
    assert_eq!(granted_names.len(), MAX_AUDIT_PERM_NAMES);

    let bot_uid: u64 = 900_000_000_000_000_700;
    let guild_owner_uid: u64 = 900_000_000_000_000_703;
    let manage_guild_only_uid: u64 = 900_000_000_000_000_704;
    let scoped_admin_uid: u64 = 900_000_000_000_000_705;

    let role_bot_top: u64 = 888_000_000_000_000_050;
    let role_admin: u64 = 888_000_000_000_000_040;
    let role_high: u64 = 888_000_000_000_000_030;
    let role_scoped_admin: u64 = 888_000_000_000_000_020;
    let role_manage_guild_only: u64 = 888_000_000_000_000_018;
    let role_mod: u64 = 888_000_000_000_000_015;
    let role_source: u64 = 888_000_000_000_000_010;
    let role_guild_b_target: u64 = 888_000_000_000_000_099;

    let ch_public: u64 = 889_000_000_000_000_001;
    let ch_flaky: u64 = 889_000_000_000_000_002;
    let ch_private: u64 = 889_000_000_000_000_003;

    let mock = MockDiscordServer::spawn(
        bot_uid,
        vec![
            MockDiscordGuildSpec {
                guild_id: GUILD_A,
                name: "Online Roles Guild A".to_string(),
                owner_id: guild_owner_uid,
                features: vec!["COMMUNITY".to_string()],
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
                        role_source,
                        "Community Helper",
                        6,
                        Permissions::SEND_MESSAGES,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_A,
                        role_mod,
                        "Moderator",
                        12,
                        Permissions::MODERATE_MEMBERS,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_A,
                        role_manage_guild_only,
                        "Guild Config Only",
                        18,
                        Permissions::MANAGE_GUILD,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_A,
                        role_scoped_admin,
                        "Scoped Role Manager",
                        20,
                        Permissions::MANAGE_GUILD
                            | Permissions::MANAGE_ROLES
                            | Permissions::SEND_MESSAGES,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_A,
                        role_high,
                        "Executive Council",
                        25,
                        Permissions::MANAGE_MESSAGES,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_A,
                        role_admin,
                        "Server Admin",
                        30,
                        Permissions::ADMINISTRATOR,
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
                    mock_discord_member(GUILD_A, guild_owner_uid, "guild-owner", &[]),
                    mock_discord_member(GUILD_A, ADMIN_UID, "admin-a", &[role_admin]),
                    mock_discord_member(
                        GUILD_A,
                        manage_guild_only_uid,
                        "config-only",
                        &[role_manage_guild_only],
                    ),
                    mock_discord_member(
                        GUILD_A,
                        scoped_admin_uid,
                        "scoped-admin",
                        &[role_scoped_admin],
                    ),
                    mock_discord_member(GUILD_A, MOD_UID, "mod-a", &[role_mod]),
                ],
                channels: vec![
                    mock_discord_channel(
                        GUILD_A,
                        ch_public,
                        ChannelType::Text,
                        "general",
                        None,
                        0,
                        vec![PermissionOverwrite {
                            allow: Permissions::SEND_MESSAGES,
                            deny: Permissions::empty(),
                            kind: PermissionOverwriteType::Role(RoleId::new(role_source)),
                        }],
                    ),
                    mock_discord_channel(
                        GUILD_A,
                        ch_flaky,
                        ChannelType::Text,
                        "announcements",
                        None,
                        1,
                        vec![PermissionOverwrite {
                            allow: Permissions::SEND_MESSAGES,
                            deny: Permissions::empty(),
                            kind: PermissionOverwriteType::Role(RoleId::new(role_source)),
                        }],
                    ),
                    mock_discord_channel(
                        GUILD_A,
                        ch_private,
                        ChannelType::Text,
                        "secret-vault",
                        None,
                        2,
                        vec![
                            PermissionOverwrite {
                                allow: Permissions::empty(),
                                deny: Permissions::VIEW_CHANNEL,
                                kind: PermissionOverwriteType::Role(RoleId::new(GUILD_A)),
                            },
                            PermissionOverwrite {
                                allow: Permissions::SEND_MESSAGES,
                                deny: Permissions::empty(),
                                kind: PermissionOverwriteType::Role(RoleId::new(role_source)),
                            },
                        ],
                    ),
                ],
            },
            MockDiscordGuildSpec {
                guild_id: GUILD_B,
                name: "Online Roles Guild B".to_string(),
                owner_id: guild_owner_uid,
                features: vec![],
                rules_channel_id: None,
                roles: vec![
                    mock_discord_role(
                        GUILD_B,
                        GUILD_B,
                        "@everyone",
                        0,
                        Permissions::VIEW_CHANNEL,
                        false,
                    ),
                    mock_discord_role(
                        GUILD_B,
                        role_guild_b_target,
                        "Guild B Role",
                        5,
                        Permissions::empty(),
                        false,
                    ),
                    mock_discord_role(
                        GUILD_B,
                        888_000_000_000_000_098,
                        "WLM Bot B",
                        50,
                        Permissions::ADMINISTRATOR,
                        false,
                    ),
                ],
                members: vec![mock_discord_member(
                    GUILD_B,
                    bot_uid,
                    "wlm-test-bot",
                    &[888_000_000_000_000_098],
                )],
                channels: vec![],
            },
        ],
    )
    .await;

    let state = build_test_state(pool.clone());
    mock.attach_to(&state).await;

    let admin_cookie =
        create_signed_session_cookie(&state, "adm-online-roles", ADMIN_UID, true, true, true).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "mod-online-roles", MOD_UID, false, true, false).await;
    let manage_guild_cookie = create_signed_session_cookie(
        &state,
        "mg-online-roles",
        manage_guild_only_uid,
        true,
        false,
        false,
    )
    .await;
    let scoped_cookie = create_signed_session_cookie(
        &state,
        "scoped-online-roles",
        scoped_admin_uid,
        true,
        false,
        false,
    )
    .await;

    let admin_hashed = db::sessions::hash_session_token("adm-online-roles");
    db::sessions::upsert_session_guild_access(
        &pool,
        &admin_hashed,
        GUILD_A,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();
    let mod_hashed = db::sessions::hash_session_token("mod-online-roles");
    db::sessions::upsert_session_guild_access(
        &pool,
        &mod_hashed,
        GUILD_A,
        false,
        true,
        false,
        true,
    )
    .await
    .unwrap();

    let router = api::build_router(state);

    // 1. Online RBAC: unauthenticated 401, non-admin 403, and cross-guild /api/guilds/{GUILD_B} 403.
    let cross_guild_cases = [
        (
            Method::POST,
            format!("/api/guilds/{GUILD_B}/roles"),
            Some(json!({"name": "CrossGuild"})),
        ),
        (
            Method::PATCH,
            format!("/api/guilds/{GUILD_B}/roles/{role_guild_b_target}"),
            Some(json!({"name": "Hijacked"})),
        ),
        (
            Method::POST,
            format!("/api/guilds/{GUILD_B}/roles/{role_guild_b_target}/clone"),
            Some(json!({"name": "ClonedB"})),
        ),
        (
            Method::DELETE,
            format!("/api/guilds/{GUILD_B}/roles/{role_guild_b_target}?confirm=true"),
            None,
        ),
    ];
    mock.clear_requests();
    for (method, uri, body) in cross_guild_cases {
        let (st_anon, _) = send_req(&router, method.clone(), &uri, None, true, body.clone()).await;
        assert_eq!(st_anon, StatusCode::UNAUTHORIZED, "401 on {uri}");

        let (st_mod, _) = send_req(
            &router,
            method.clone(),
            &uri,
            Some(&mod_cookie),
            true,
            body.clone(),
        )
        .await;
        assert_eq!(st_mod, StatusCode::FORBIDDEN, "mod 403 on {uri}");

        let (st_cross, _) = send_req(&router, method, &uri, Some(&admin_cookie), true, body).await;
        assert_eq!(
            st_cross,
            StatusCode::FORBIDDEN,
            "Guild-A admin must be denied cross-guild access on {uri}"
        );
    }
    assert!(
        mock.recorded_requests().iter().all(|r| r.method == "GET"),
        "Cross-guild rejections must never issue mutating Discord REST requests"
    );

    // 2. Live Discord permission ceilings: MANAGE_GUILD-only admin rejected on all 4 mutations;
    //    scoped admin blocked from granting unheld permissions or modifying higher roles.
    mock.clear_requests();
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/roles".to_string(),
            Some(json!({"name": "BlockedByManageRoles"})),
        ),
        (
            Method::PATCH,
            format!("/api/roles/{role_source}"),
            Some(json!({"name": "BlockedEdit"})),
        ),
        (
            Method::POST,
            format!("/api/roles/{role_source}/clone"),
            Some(json!({"name": "BlockedClone"})),
        ),
        (
            Method::DELETE,
            format!("/api/roles/{role_source}?confirm=true"),
            None,
        ),
    ] {
        let (st, _) = send_req(
            &router,
            method,
            &uri,
            Some(&manage_guild_cookie),
            true,
            body,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "MANAGE_GUILD-only admin without MANAGE_ROLES must get 403 on {uri}"
        );
    }

    let (st_perm_ceil, _) = send_req(
        &router,
        Method::POST,
        "/api/roles",
        Some(&scoped_cookie),
        true,
        Some(json!({
            "name": "EscalatedRole",
            "permissions": Permissions::BAN_MEMBERS.bits().to_string()
        })),
    )
    .await;
    assert_eq!(st_perm_ceil, StatusCode::FORBIDDEN);

    let (st_rank_ceil, _) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{role_high}"),
        Some(&scoped_cookie),
        true,
        Some(json!({"name": "AboveScopedCeiling"})),
    )
    .await;
    assert_eq!(st_rank_ceil, StatusCode::FORBIDDEN);

    // Scoped admin cloning role_source with copy_overwrites=true must NOT disclose #secret-vault.
    let (st_scoped_clone, scoped_clone_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/roles/{role_source}/clone"),
        Some(&scoped_cookie),
        true,
        Some(json!({"name": "Scoped Clone", "copy_overwrites": true})),
    )
    .await;
    assert_eq!(st_scoped_clone, StatusCode::CREATED, "{scoped_clone_body}");
    assert_eq!(scoped_clone_body["skipped_unviewable_count"], 1);
    assert!(
        !scoped_clone_body.to_string().contains("secret-vault"),
        "unviewable private channel name must never leak in clone response"
    );

    // 3. Online POST /api/roles — creates role, repositions via PATCH /roles, verifies payload & audit log.
    mock.clear_requests();
    let create_perms = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
    let (st_create, create_body) = send_req(
        &router,
        Method::POST,
        "/api/roles",
        Some(&admin_cookie),
        true,
        Some(json!({
            "name": "Studio Helpers",
            "color": 0x2F5233u32,
            "hoist": true,
            "mentionable": false,
            "permissions": create_perms.bits().to_string(),
            "position": 5
        })),
    )
    .await;
    assert_eq!(st_create, StatusCode::CREATED, "{create_body}");
    assert_eq!(create_body["ok"], true);
    assert_eq!(create_body["role"]["name"], "Studio Helpers");
    assert_eq!(create_body["role"]["color_hex"], "#2f5233");
    assert_eq!(create_body["role"]["hoist"], true);
    assert_eq!(create_body["role"]["position"], 5);
    assert!(create_body["position_warning"].is_null());
    let created_role_id = create_body["role"]["id"].as_str().unwrap().to_string();

    let create_reqs = mock.recorded_requests();
    let discord_create = create_reqs
        .iter()
        .find(|r| r.method == "POST" && r.path == format!("/api/v10/guilds/{GUILD_A}/roles"))
        .expect("expected Discord POST /roles");
    assert_eq!(discord_create.body["name"], "Studio Helpers");
    assert_eq!(discord_create.body["color"], 0x2F5233u32);
    assert_eq!(discord_create.body["hoist"], true);
    assert_eq!(discord_create.body["permissions"], create_perms.bits());
    assert!(discord_create.audit_reason.is_some());
    assert!(
        create_reqs
            .iter()
            .any(|r| r.method == "PATCH" && r.path == format!("/api/v10/guilds/{GUILD_A}/roles")),
        "expected post-create PATCH /roles for positioning"
    );

    // 4. Online PATCH /api/roles/{role_id} — updates name, color, and permissions; verifies payload & audit log.
    mock.clear_requests();
    let updated_perms = create_perms | Permissions::ADD_REACTIONS;
    let (st_patch, patch_body) = send_req(
        &router,
        Method::PATCH,
        &format!("/api/roles/{created_role_id}"),
        Some(&admin_cookie),
        true,
        Some(json!({
            "name": "Studio Helpers Renamed",
            "color": 0x1A73E8u32,
            "permissions": updated_perms.bits().to_string()
        })),
    )
    .await;
    assert_eq!(st_patch, StatusCode::OK, "{patch_body}");
    assert_eq!(patch_body["role"]["name"], "Studio Helpers Renamed");
    assert_eq!(patch_body["role"]["color_hex"], "#1a73e8");
    let changed = patch_body["changed_fields"].as_array().unwrap();
    assert!(changed.iter().any(|v| v == "name"));
    assert!(changed.iter().any(|v| v == "color"));
    assert!(changed.iter().any(|v| v == "permissions"));

    let patch_reqs = mock.recorded_requests();
    let discord_patch = patch_reqs
        .iter()
        .find(|r| {
            r.method == "PATCH"
                && r.path == format!("/api/v10/guilds/{GUILD_A}/roles/{created_role_id}")
        })
        .expect("expected Discord PATCH /roles/{id}");
    assert_eq!(discord_patch.body["name"], "Studio Helpers Renamed");
    assert_eq!(discord_patch.body["color"], 0x1A73E8u32);
    assert_eq!(discord_patch.body["permissions"], updated_perms.bits());

    // 5. Online POST /api/roles/{role_id}/clone — copies overwrites with injected partial failure.
    mock.clear_requests();
    mock.add_failing_route(
        "PUT",
        &format!("/api/v10/channels/{ch_flaky}/permissions/"),
        StatusCode::INTERNAL_SERVER_ERROR,
    );
    let (st_clone, clone_body) = send_req(
        &router,
        Method::POST,
        &format!("/api/roles/{role_source}/clone"),
        Some(&admin_cookie),
        true,
        Some(json!({
            "name": "Community Helper (Copy)",
            "copy_overwrites": true
        })),
    )
    .await;
    mock.clear_failing_routes();
    assert_eq!(st_clone, StatusCode::CREATED, "{clone_body}");
    assert_eq!(clone_body["role"]["name"], "Community Helper (Copy)");
    assert_eq!(clone_body["overwrites_copied"], 2);
    assert_eq!(
        clone_body["overwrite_failures"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        clone_body["overwrite_failures"][0]["channel_id"],
        ch_flaky.to_string()
    );
    let cloned_role_id: u64 = clone_body["role"]["id"].as_str().unwrap().parse().unwrap();

    // 6. Online DELETE /api/roles/{role_id} — 409 role_in_bot_use guard, then acknowledged delete + cleanup.
    db::levels::upsert_level_role_reward(&pool, GUILD_A, 15, cloned_role_id, 0)
        .await
        .unwrap();

    mock.clear_requests();
    let (st_conflict, conflict_body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/roles/{cloned_role_id}?confirm=true&acknowledge_bot_usage=false"),
        Some(&admin_cookie),
        true,
        None,
    )
    .await;
    assert_eq!(st_conflict, StatusCode::CONFLICT, "{conflict_body}");
    assert_eq!(conflict_body["code"], "role_in_bot_use");
    assert!(
        !mock
            .recorded_requests()
            .iter()
            .any(|r| r.method == "DELETE"),
        "409 conflict must prevent Discord DELETE call"
    );

    mock.clear_requests();
    let del_tok = common::request_test_step_up_token(
        &router,
        None,
        &admin_cookie,
        "role_delete",
        &cloned_role_id.to_string(),
    )
    .await;
    let del_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/roles/{cloned_role_id}?confirm=true&acknowledge_bot_usage=true"
                ))
                .header("x-requested-with", "fetch")
                .header(header::COOKIE, &admin_cookie)
                .header(wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER, &del_tok)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st_del = del_resp.status();
    let del_bytes = del_resp.into_body().collect().await.unwrap().to_bytes();
    let del_body: Value = serde_json::from_slice(&del_bytes).unwrap_or_else(|_| json!({}));
    assert_eq!(st_del, StatusCode::OK, "{del_body}");
    assert_eq!(del_body["ok"], true);
    assert_eq!(del_body["role_id"], cloned_role_id.to_string());
    assert!(
        mock.recorded_requests().iter().any(|r| {
            r.method == "DELETE"
                && r.path == format!("/api/v10/guilds/{GUILD_A}/roles/{cloned_role_id}")
        }),
        "expected Discord DELETE /roles/{cloned_role_id}"
    );
    let remaining_rewards: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM level_role_rewards WHERE guild_id = $1 AND role_id = $2",
    )
    .bind(GUILD_A as i64)
    .bind(cloned_role_id as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        remaining_rewards, 0,
        "acknowledged role deletion must clean up dangling bot config refs"
    );

    // 7. Verify REAL handler-emitted admin_audit_logs rows across all 4 Role Studio mutations!
    let filter = AdminAuditFilter {
        category: Some("roles"),
        target_type: Some("role"),
        limit: 20,
        ..Default::default()
    };
    let (rows, total, _has_more) = db::admin_audit::list_filtered(&pool, GUILD_A, &filter)
        .await
        .unwrap();
    assert!(
        total >= 4,
        "expected at least 4 real role audit rows, got {total}"
    );

    let actions: HashSet<&str> = rows.iter().map(|r| r.action.as_str()).collect();
    for expected_action in [
        "roles.role_created",
        "roles.role_updated",
        "roles.role_cloned",
        "roles.role_deleted",
    ] {
        assert!(
            actions.contains(expected_action),
            "missing handler-emitted audit action {expected_action}; got {actions:?}"
        );
    }

    for row in &rows {
        assert_eq!(row.category, "roles");
        assert_eq!(row.target_type.as_deref(), Some("role"));
        assert!(
            !row.details_json.contains("_truncated"),
            "audit details unexpectedly truncated for {}: {}",
            row.action,
            row.details_json
        );
        assert!(
            !row.details_json.contains("[REDACTED]"),
            "audit details unexpectedly redacted for {}: {}",
            row.action,
            row.details_json
        );
    }

    let created_audit = rows
        .iter()
        .find(|r| r.action == "roles.role_created")
        .unwrap()
        .parsed_details();
    assert_eq!(created_audit["name"], "Studio Helpers");
    assert_eq!(created_audit["color_hex"], "#2f5233");

    let updated_audit = rows
        .iter()
        .find(|r| r.action == "roles.role_updated")
        .unwrap()
        .parsed_details();
    assert_eq!(updated_audit["before"]["name"], "Studio Helpers");
    assert_eq!(updated_audit["after"]["name"], "Studio Helpers Renamed");

    let cloned_role_id_str = cloned_role_id.to_string();
    let cloned_audit = rows
        .iter()
        .find(|r| {
            r.action == "roles.role_cloned"
                && r.target_id.as_deref() == Some(cloned_role_id_str.as_str())
        })
        .unwrap()
        .parsed_details();
    assert_eq!(cloned_audit["overwrites_copied"], 2);
    assert_eq!(cloned_audit["overwrites_failed"], 1);

    let deleted_audit = rows
        .iter()
        .find(|r| r.action == "roles.role_deleted")
        .unwrap()
        .parsed_details();
    assert_eq!(deleted_audit["had_bot_usages"], true);
}
