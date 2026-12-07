mod common;

use std::collections::{HashMap, HashSet};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::{
    MAX_AUDIT_PERM_NAMES, MAX_DISCORD_GUILD_ROLES, bounded_permission_names,
    collect_guild_role_usages, format_role_color_hex,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{
    AdminAuditFilter, AuditCategory, AuditEntry, AuditSource, AuditTargetType,
};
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
async fn role_studio_admin_audit_entries_persist_cleanly_without_truncation() {
    let pool = test_pool().await;
    db::guilds::upsert_guild(&pool, GUILD_A, "Audit Roles Guild", None, true)
        .await
        .unwrap();

    let (granted_names, granted_count) = bounded_permission_names(Permissions::all());
    assert_eq!(granted_count, 52);
    assert_eq!(granted_names.len(), MAX_AUDIT_PERM_NAMES);

    let role_id = 888_000_000_000_000_001u64;
    let cloned_id = 888_000_000_000_000_002u64;

    let entries = [
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Roles,
            "roles.role_created",
            "Created role @StudioTest",
        )
        .actor(Some(ADMIN_UID), "AdminTest")
        .source(AuditSource::Dashboard)
        .target(AuditTargetType::Role, role_id, "@StudioTest")
        .details(json!({
            "name": "StudioTest",
            "color_hex": format_role_color_hex(0x2F5233),
            "hoist": true,
            "mentionable": false,
            "position": 5,
            "permissions_bits": Permissions::all().bits().to_string(),
            "granted_permissions": granted_names,
            "granted_permissions_count": granted_count,
            "position_warning": null,
        })),
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Roles,
            "roles.role_updated",
            "Updated role @StudioTest (changed: name, permissions)",
        )
        .actor(Some(ADMIN_UID), "AdminTest")
        .source(AuditSource::Dashboard)
        .target(AuditTargetType::Role, role_id, "@StudioTest")
        .details(json!({
            "is_everyone": false,
            "changed_fields": ["name", "permissions"],
            "before": {
                "name": "StudioTest",
                "color_hex": "#2f5233",
                "hoist": true,
                "mentionable": false,
                "permissions_bits": "1024",
            },
            "after": {
                "name": "StudioTestRenamed",
                "color_hex": "#2f5233",
                "hoist": true,
                "mentionable": false,
                "permissions_bits": "3072",
            },
            "added_permissions": ["Send Messages"],
            "removed_permissions": [],
            "added_permissions_count": 1,
            "removed_permissions_count": 0,
        })),
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Roles,
            "roles.role_cloned",
            "Cloned role @StudioTestRenamed as @StudioTestRenamed (Copy)",
        )
        .actor(Some(ADMIN_UID), "AdminTest")
        .source(AuditSource::Dashboard)
        .target(
            AuditTargetType::Role,
            cloned_id,
            "@StudioTestRenamed (Copy)",
        )
        .details(json!({
            "source_role_id": role_id.to_string(),
            "source_role_name": "StudioTestRenamed",
            "copy_overwrites": true,
            "overwrites_copied": 4,
            "overwrites_skipped": 1,
            "overwrites_failed": 0,
            "color_hex": "#2f5233",
            "hoist": true,
            "mentionable": false,
            "permissions_bits": "3072",
            "position_warning": null,
        })),
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Roles,
            "roles.role_deleted",
            "Deleted role @StudioTestRenamed (Copy)",
        )
        .actor(Some(ADMIN_UID), "AdminTest")
        .source(AuditSource::Dashboard)
        .target(
            AuditTargetType::Role,
            cloned_id,
            "@StudioTestRenamed (Copy)",
        )
        .details(json!({
            "name": "StudioTestRenamed (Copy)",
            "color_hex": "#2f5233",
            "position": 4,
            "member_count": 0,
            "had_bot_usages": false,
            "permissions_bits": "3072",
        })),
    ];

    for entry in entries {
        db::admin_audit::record_strict(&pool, entry).await.unwrap();
    }

    let filter = AdminAuditFilter {
        category: Some("roles"),
        target_type: Some("role"),
        limit: 20,
        ..Default::default()
    };
    let (rows, total, _has_more) = db::admin_audit::list_filtered(&pool, GUILD_A, &filter)
        .await
        .unwrap();
    assert_eq!(total, 4);
    assert_eq!(rows.len(), 4);

    let actions: HashSet<&str> = rows.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(
        actions,
        HashSet::from([
            "roles.role_created",
            "roles.role_updated",
            "roles.role_cloned",
            "roles.role_deleted",
        ])
    );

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

    let created = rows
        .iter()
        .find(|r| r.action == "roles.role_created")
        .unwrap()
        .parsed_details();
    assert_eq!(created["granted_permissions_count"], 52);
    assert_eq!(created["granted_permissions"].as_array().unwrap().len(), 30);
}
