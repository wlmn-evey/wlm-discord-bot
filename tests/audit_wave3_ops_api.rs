mod common;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use serenity::model::permissions::Permissions;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::api::auth::StaffCapabilities;
use wlm_discord_bot::api::routes::{
    MatrixRoleDto, MemberAuditContext, MemberChannelAuditInput, MemberPermissionsProfileDto,
    classify_directory_staff_membership, evaluate_and_audit_member,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::networks::CreateNetworkInput;
use wlm_discord_bot::serde_snowflake::{normalize_reason, tail_chars};
use wlm_discord_bot::state::AppState;

const GUILD_A: u64 = 1_382_491_029_384_756_101;
const GUILD_B: u64 = 1_382_491_029_384_756_102;
const GUILD_C: u64 = 1_382_491_029_384_756_103;
const ADMIN_UID: u64 = 900_000_000_000_000_001;
const MOD_UID: u64 = 900_000_000_000_000_002;
const MEMBER_UID: u64 = 900_000_000_000_000_101;
const PEER_MEMBER_UID: u64 = 900_000_000_000_000_102;

fn test_state(pool: sqlx::PgPool, primary_guild: u64) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), primary_guild.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave3-ops-api-audit-secret-with-more-than-32-characters".into(),
    );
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
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch");
    if let Some(c) = cookie {
        builder = builder.header(header::COOKIE, c);
    }
    let req = match body {
        Some(json) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

#[tokio::test]
async fn batch_revoked_guilds_sql_and_member_guilds_filtering() {
    let pool = test_pool().await;
    let state = test_state(pool.clone(), GUILD_A);
    db::guilds::upsert_guild(&pool, GUILD_A, "Guild Alpha", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Guild Beta", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_C, "Guild Gamma", None, true)
        .await
        .unwrap();

    let raw_sid_a = "wave3-batch-rev-sess-a";
    let raw_sid_b = "wave3-batch-rev-sess-b";
    let cookie_a = create_signed_member_session_cookie(&state, raw_sid_a, MEMBER_UID, true).await;
    let _cookie_b =
        create_signed_member_session_cookie(&state, raw_sid_b, PEER_MEMBER_UID, true).await;
    let hash_a = db::sessions::hash_session_token(raw_sid_a);
    let hash_b = db::sessions::hash_session_token(raw_sid_b);

    // Grant access across all 3 guilds for session A
    for gid in [GUILD_A, GUILD_B, GUILD_C] {
        db::sessions::upsert_session_guild_access(&pool, &hash_a, gid, false, false, false, true)
            .await
            .unwrap();
    }

    // Revoke GUILD_B for session A and GUILD_A for session B
    db::sessions::record_session_guild_revocation(&pool, &hash_a, GUILD_B)
        .await
        .unwrap();
    db::sessions::record_session_guild_revocation(&pool, &hash_b, GUILD_A)
        .await
        .unwrap();

    // Empty input returns empty set cleanly
    assert!(
        db::sessions::list_revoked_guilds_for_session(&pool, &hash_a, &[])
            .await
            .unwrap()
            .is_empty()
    );

    let revoked_a =
        db::sessions::list_revoked_guilds_for_session(&pool, &hash_a, &[GUILD_A, GUILD_B, GUILD_C])
            .await
            .unwrap();
    assert_eq!(revoked_a, HashSet::from([GUILD_B]));

    let revoked_b =
        db::sessions::list_revoked_guilds_for_session(&pool, &hash_b, &[GUILD_A, GUILD_B, GUILD_C])
            .await
            .unwrap();
    assert_eq!(revoked_b, HashSet::from([GUILD_A]));

    // HTTP endpoint `/api/member/guilds` honors batched per-guild revocation and excludes GUILD_B
    let app = api::build_router(state);
    let (status, _, body) = send_json(
        &app,
        Method::GET,
        "/api/member/guilds",
        Some(&cookie_a),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let json: Value = serde_json::from_str(&body).unwrap();
    let returned_ids: HashSet<String> = json["guilds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["guild_id"].as_str().unwrap().to_string())
        .collect();
    assert!(returned_ids.contains(&GUILD_A.to_string()));
    assert!(returned_ids.contains(&GUILD_C.to_string()));
    assert!(
        !returned_ids.contains(&GUILD_B.to_string()),
        "revoked guild must be excluded from /api/member/guilds"
    );

    // Unauthenticated call with SESSION_SECRET configured must never activate local bypass
    let (anon_status, _, _) = send_json(&app, Method::GET, "/api/member/guilds", None, None).await;
    assert_eq!(anon_status, StatusCode::UNAUTHORIZED);
}

#[test]
fn member_directory_rbac_matches_dashboard_capabilities() {
    // MANAGE_GUILD grants dashboard Admin -> directory must classify as admin
    let (admin, mod_flag, ww, tier) = classify_directory_staff_membership(
        false,
        false,
        StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        },
        Permissions::MANAGE_GUILD,
        false,
        false,
    );
    assert!(admin);
    assert!(!mod_flag);
    assert!(!ww);
    assert_eq!(tier.as_deref(), Some("admin"));

    // Native MODERATE_MEMBERS without custom flag role grants moderator tier
    let (admin, mod_flag, ww, tier) = classify_directory_staff_membership(
        false,
        false,
        StaffCapabilities {
            is_admin: false,
            is_moderator: true,
            is_welcome_wagon: false,
        },
        Permissions::MODERATE_MEMBERS,
        false,
        false,
    );
    assert!(!admin);
    assert!(mod_flag);
    assert!(!ww);
    assert_eq!(tier.as_deref(), Some("moderator"));

    // Custom flag moderator role grants moderator tier even without native MODERATE_MEMBERS
    let (admin, mod_flag, ww, tier) = classify_directory_staff_membership(
        false,
        false,
        StaffCapabilities {
            is_admin: false,
            is_moderator: true,
            is_welcome_wagon: false,
        },
        Permissions::SEND_MESSAGES,
        true,
        false,
    );
    assert!(!admin);
    assert!(mod_flag);
    assert!(!ww);
    assert_eq!(tier.as_deref(), Some("moderator"));

    // Welcome Wagon role only -> welcome_wagon tier
    let (admin, mod_flag, ww, tier) = classify_directory_staff_membership(
        false,
        false,
        StaffCapabilities {
            is_admin: false,
            is_moderator: false,
            is_welcome_wagon: true,
        },
        Permissions::SEND_MESSAGES,
        false,
        true,
    );
    assert!(!admin);
    assert!(!mod_flag);
    assert!(ww);
    assert_eq!(tier.as_deref(), Some("welcome_wagon"));

    // Bots are never classified as staff in the directory
    let (admin, mod_flag, ww, tier) = classify_directory_staff_membership(
        true,
        false,
        StaffCapabilities {
            is_admin: true,
            is_moderator: true,
            is_welcome_wagon: true,
        },
        Permissions::ADMINISTRATOR,
        true,
        true,
    );
    assert!(!admin && !mod_flag && !ww && tier.is_none());
}

fn make_test_role(id: &str, name: &str, pos: i16) -> MatrixRoleDto {
    MatrixRoleDto {
        id: id.to_string(),
        name: name.to_string(),
        color: 0,
        position: pos,
        managed: false,
        hoist: false,
        mentionable: false,
        is_everyone: false,
        is_bot_top_role: false,
        member_count: 1,
        permissions: Permissions::VIEW_CHANNEL.bits().to_string(),
        permission_tags: vec![],
        role_kind: "general".to_string(),
        bot_badges: vec![],
        can_reorder: true,
        reorder_blocked_reason: None,
        is_position_tied: false,
        viewable_channels_count: 1,
        writable_channels_count: 1,
        permission_count: 1,
        permission_groups: vec![],
        dangerous_perms: vec![],
        channel_overwrite_count: 0,
        bot_usages: vec![],
        managed_source: None,
        editable_by_bot: false,
        editable_by_actor: false,
        edit_blocked_reason: None,
        deletable: false,
        delete_blocked_reason: None,
        cloneable: false,
        clone_blocked_reason: None,
    }
}

#[test]
fn roles_member_multi_role_clash_attributes_exact_clashing_pairs() {
    let mut roles_by_id = HashMap::new();
    for (id, name, pos) in [
        ("101", "MuteChat", 4),
        ("102", "AllowChat", 3),
        ("201", "BlockFiles", 2),
        ("202", "AllowFiles", 1),
    ] {
        roles_by_id.insert(id.to_string(), make_test_role(id, name, pos));
    }

    let profile = MemberPermissionsProfileDto {
        id: MEMBER_UID.to_string(),
        username: "clashed_user".to_string(),
        display_name: "Clashed User".to_string(),
        avatar_url: String::new(),
        is_bot: false,
        is_guild_owner: false,
        is_administrator: false,
        joined_at: None,
        is_timed_out: false,
        communication_disabled_until: None,
        role_ids: vec![
            "101".to_string(),
            "102".to_string(),
            "201".to_string(),
            "202".to_string(),
        ],
        top_role_id: Some("101".to_string()),
        top_role_position: 4,
        color_winner_role_id: None,
        shadowed_colored_role_ids: vec![],
        hoist_winner_role_id: None,
        bot_can_manage_member: true,
        unmanageable_role_ids: vec![],
        base_permissions: Permissions::VIEW_CHANNEL.bits().to_string(),
        permission_tags: vec![],
    };

    // Two independent clashes in the same channel:
    // - MuteChat (101) denies SEND_MESSAGES vs AllowChat (102) allows SEND_MESSAGES
    // - BlockFiles (201) denies ATTACH_FILES vs AllowFiles (202) allows ATTACH_FILES
    let channel = MemberChannelAuditInput {
        id: "555".to_string(),
        name: "general".to_string(),
        kind: "text".to_string(),
        parent_id: None,
        parent_name: None,
        synced_with_parent: None,
        everyone_ow: None,
        member_role_ows: vec![
            (
                "101".to_string(),
                Permissions::empty(),
                Permissions::SEND_MESSAGES,
            ),
            (
                "102".to_string(),
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            ),
            (
                "201".to_string(),
                Permissions::empty(),
                Permissions::ATTACH_FILES,
            ),
            (
                "202".to_string(),
                Permissions::ATTACH_FILES,
                Permissions::empty(),
            ),
        ],
        member_ow: None,
    };

    let ctx = MemberAuditContext {
        profile: &profile,
        everyone_base: Permissions::VIEW_CHANNEL,
        roles_by_id: &roles_by_id,
        channels: &[channel],
        waiting_room_role_id: None,
        waiting_room_channel_id: None,
        member_role_id: None,
        splatted_role_id: None,
    };

    let report = evaluate_and_audit_member(&ctx);
    let clashes: Vec<_> = report
        .issues
        .iter()
        .filter(|i| i.category == "overwrite_clash")
        .collect();
    assert_eq!(
        clashes.len(),
        2,
        "expected exactly 2 exact pair clashes, got: {clashes:#?}"
    );

    let chat_clash = clashes
        .iter()
        .find(|c| c.role_ids == vec!["101".to_string(), "102".to_string()])
        .expect("MuteChat vs AllowChat clash missing");
    assert_eq!(
        chat_clash.permission_names,
        vec!["Send Messages".to_string()]
    );

    let file_clash = clashes
        .iter()
        .find(|c| c.role_ids == vec!["201".to_string(), "202".to_string()])
        .expect("BlockFiles vs AllowFiles clash missing");
    assert_eq!(
        file_clash.permission_names,
        vec!["Attach Files".to_string()]
    );
}

#[tokio::test]
async fn automod_blocks_non_admin_enforce_bypass_on_put_and_promote() {
    let pool = test_pool().await;
    let state = test_state(pool.clone(), GUILD_A);
    db::guilds::upsert_guild(&pool, GUILD_A, "Automod Guild", None, true)
        .await
        .unwrap();
    let app = api::build_router(state.clone());

    let mod_cookie =
        create_signed_session_cookie(&state, "w3-automod-mod", MOD_UID, false, true, false).await;
    let admin_cookie =
        create_signed_session_cookie(&state, "w3-automod-admin", ADMIN_UID, true, true, true).await;

    // Create a shadow rule with non-timeout action ("warn") as a non-admin moderator
    let (status, _, body) = send_json(
        &app,
        Method::POST,
        "/api/automod/rules",
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Link Guard",
            "rule_type": "keyword",
            "pattern": "bad-link-example",
            "tier": "shadow",
            "action": "warn",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let rule_id = serde_json::from_str::<Value>(&body).unwrap()["id"]
        .as_i64()
        .unwrap();

    // Bypass attempt 1: non-admin PUT shadow -> enforce must be 403 Forbidden
    let (s_put_direct, _, b_put_direct) = send_json(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{rule_id}"),
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Link Guard",
            "rule_type": "keyword",
            "pattern": "bad-link-example",
            "tier": "enforce",
            "action": "warn",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(s_put_direct, StatusCode::FORBIDDEN, "{b_put_direct}");

    // Decision 6B: non-admin moderator cannot promote shadow -> soft (403); Admin succeeds.
    let (s_soft_mod, _, b_soft_mod) = send_json(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s_soft_mod, StatusCode::FORBIDDEN, "{b_soft_mod}");

    let (s_soft, _, b_soft) = send_json(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(s_soft, StatusCode::OK, "{b_soft}");

    // Bypass attempt 2: non-admin PUT soft -> enforce must also be 403 Forbidden
    let (s_put_soft, _, b_put_soft) = send_json(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{rule_id}"),
        Some(&mod_cookie),
        Some(serde_json::json!({
            "name": "Link Guard",
            "rule_type": "keyword",
            "pattern": "bad-link-example",
            "tier": "enforce",
            "action": "warn",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(s_put_soft, StatusCode::FORBIDDEN, "{b_put_soft}");

    // Non-admin POST /promote soft -> enforce must also be 403 Forbidden
    let (s_prom_mod, _, b_prom_mod) = send_json(
        &app,
        Method::POST,
        &format!("/api/automod/rules/{rule_id}/promote"),
        Some(&mod_cookie),
        None,
    )
    .await;
    assert_eq!(s_prom_mod, StatusCode::FORBIDDEN, "{b_prom_mod}");

    // Admin PUT soft -> enforce succeeds cleanly
    let (s_put_admin, _, b_put_admin) = send_json(
        &app,
        Method::PUT,
        &format!("/api/automod/rules/{rule_id}"),
        Some(&admin_cookie),
        Some(serde_json::json!({
            "name": "Link Guard",
            "rule_type": "keyword",
            "pattern": "bad-link-example",
            "tier": "enforce",
            "action": "warn",
            "track": "content"
        })),
    )
    .await;
    assert_eq!(s_put_admin, StatusCode::OK, "{b_put_admin}");
    assert_eq!(
        serde_json::from_str::<Value>(&b_put_admin).unwrap()["tier"],
        "enforce"
    );
}

#[tokio::test]
async fn member_portal_propagates_db_errors_instead_of_defaulting_privacy() {
    let pool = test_pool().await;
    let state = test_state(pool.clone(), GUILD_A);
    db::guilds::upsert_guild(&pool, GUILD_A, "Portal Guild", None, true)
        .await
        .unwrap();

    let scope = db::networks::guild_scope_key(GUILD_A);
    db::privacy::add_restriction(&pool, &scope, MEMBER_UID, "xp_tracking", None)
        .await
        .unwrap();

    let member_cookie =
        create_signed_member_session_cookie(&state, "w3-portal-member", MEMBER_UID, true).await;
    let app = api::build_router(state);

    // Healthy DB: portal returns 200 with accurate xp_opted_out = true
    let (ok_status, _, ok_body) = send_json(
        &app,
        Method::GET,
        &format!("/api/member/portal?guild_id={GUILD_A}"),
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(ok_status, StatusCode::OK, "{ok_body}");
    let ok_json: Value = serde_json::from_str(&ok_body).unwrap();
    assert_eq!(ok_json["xp"]["xp_opted_out"], true);
    assert_eq!(ok_json["supporter_privacy"]["active_restrictions_count"], 1);

    // Simulate a DB outage on `processing_restrictions` in this isolated test DB:
    // Portal MUST return 500 rather than swallowing the error and falsely reporting xp_opted_out = false!
    sqlx::query("DROP TABLE processing_restrictions CASCADE")
        .execute(&pool)
        .await
        .unwrap();

    let (err_status, _, err_body) = send_json(
        &app,
        Method::GET,
        &format!("/api/member/portal?guild_id={GUILD_A}"),
        Some(&member_cookie),
        None,
    )
    .await;
    assert_eq!(
        err_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "portal must propagate privacy DB failure instead of returning 200: {err_body}"
    );
}

#[tokio::test]
async fn welcome_wagon_offline_graduation_isolates_shared_tomato_network() {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_A.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave3-ops-api-audit-secret-with-more-than-32-characters".into(),
    );
    env.insert("WELCOME_WAGON_ROLE_ID".into(), "888000000000000076".into());
    env.insert(
        "WELCOME_NEW_IN_TOWN_ROLE_ID".into(),
        "888000000000000077".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    db::guilds::upsert_guild(&pool, GUILD_A, "Network Guild A", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Network Guild B", None, true)
        .await
        .unwrap();

    // Link GUILD_A and GUILD_B into a shared Tomato network
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Shared Fruit Net".to_string(),
            slug: Some("shared-fruit-net".to_string()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(ADMIN_UID),
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_A, Some(net.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(&pool, GUILD_B, Some(net.id), false)
        .await
        .unwrap();

    // PEER_MEMBER_UID exists ONLY in GUILD_B and the shared network `tomato_stats`
    let shared_scope = db::networks::resolve_tomato_scope_key(&pool, GUILD_A)
        .await
        .unwrap();
    assert!(
        shared_scope.starts_with("net:"),
        "expected shared network scope key, got: {shared_scope}"
    );
    db::levels::set_user_xp(&pool, PEER_MEMBER_UID, GUILD_B, 50)
        .await
        .unwrap();
    db::tomato::get_or_create_stats(&pool, &shared_scope, PEER_MEMBER_UID)
        .await
        .unwrap();

    // MEMBER_UID genuinely belongs to GUILD_A's `welcome_queue_items`
    db::onboarding::welcome_queue::enqueue_welcome_item(&pool, GUILD_A, MEMBER_UID, None)
        .await
        .unwrap();

    let admin_cookie =
        create_signed_session_cookie(&state, "w3-ww-admin", ADMIN_UID, true, true, true).await;
    let app = api::build_router(state);

    // Offline graduation in GUILD_A for PEER_MEMBER_UID MUST be rejected (503) — never matched via shared tomato_stats
    let (peer_status, _, peer_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/welcome-wagon/graduate/{PEER_MEMBER_UID}?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "announce": false })),
    )
    .await;
    assert_eq!(
        peer_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "peer-guild tomato member must not pass offline graduation check for Guild A: {peer_body}"
    );

    // Offline graduation in GUILD_A for MEMBER_UID (present in GUILD_A's welcome_queue_items) succeeds (queued)
    let (local_status, _, local_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/welcome-wagon/graduate/{MEMBER_UID}?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "announce": false })),
    )
    .await;
    assert_eq!(local_status, StatusCode::OK, "{local_body}");
    let local_json: Value = serde_json::from_str(&local_body).unwrap();
    assert_eq!(local_json["status"], "queued");
}

#[tokio::test]
async fn api_hygiene_csv_bom_array_limits_anonymized_ids_and_state_cleanup() {
    let pool = test_pool().await;
    let state = test_state(pool.clone(), GUILD_A);
    db::guilds::upsert_guild(&pool, GUILD_A, "Hygiene Guild", None, true)
        .await
        .unwrap();

    // 1. serde_snowflake clamping
    assert_eq!(tail_chars("abcdef", 3), "def");
    assert_eq!(tail_chars("abcdef", 4), "cdef");
    assert!(normalize_reason("   ", 8).chars().count() <= 8);

    // 2. AppState channel & guild runtime cleanup helpers
    state.caprese_active_channels.insert(1111);
    state.caprese_active_channels.insert(2222);
    state.goose_footprint_cooldowns.insert(1111, Instant::now());
    state
        .public_qa_view_debounce
        .insert((GUILD_A, 1, "k".into()), Instant::now());
    state
        .public_qa_view_debounce
        .insert((GUILD_B, 1, "k".into()), Instant::now());
    state.record_member_not_found(GUILD_A, MEMBER_UID);
    state.record_member_not_found(GUILD_B, MEMBER_UID);
    assert!(state.is_member_negatively_cached(GUILD_A, MEMBER_UID));

    state.cleanup_guild_channel_runtime_state(&[1111]);
    assert!(!state.caprese_active_channels.contains(&1111));
    assert!(!state.goose_footprint_cooldowns.contains_key(&1111));
    assert!(state.caprese_active_channels.contains(&2222));

    state.cleanup_guild_runtime_state(GUILD_A);
    assert!(!state.is_member_negatively_cached(GUILD_A, MEMBER_UID));
    assert!(state.is_member_negatively_cached(GUILD_B, MEMBER_UID));
    assert!(
        !state
            .public_qa_view_debounce
            .contains_key(&(GUILD_A, 1, "k".into()))
    );
    assert!(
        state
            .public_qa_view_debounce
            .contains_key(&(GUILD_B, 1, "k".into()))
    );

    // 3. XP CSV export emits UTF-8 BOM and X-WLM-Truncated header
    db::levels::set_user_xp(&pool, MEMBER_UID, GUILD_A, 250)
        .await
        .unwrap();
    let admin_cookie =
        create_signed_session_cookie(&state, "w3-hygiene-admin", ADMIN_UID, true, true, true).await;
    let app = api::build_router(state);

    let (csv_status, csv_headers, csv_body) = send_json(
        &app,
        Method::GET,
        &format!("/api/xp/export.csv?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(csv_status, StatusCode::OK, "{csv_body}");
    assert!(
        csv_body.starts_with('\u{FEFF}'),
        "XP CSV export must begin with UTF-8 BOM"
    );
    assert_eq!(
        csv_headers
            .get("x-wlm-truncated")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );

    // 4. Oversized arrays rejected with 400 Bad Request instead of silent truncation
    let too_many_users: Vec<String> = (1..=30)
        .map(|i| (900_000_000_000_000_000u64 + i).to_string())
        .collect();
    let (bulk_status, _, bulk_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/bulk/roles?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({
            "user_ids": too_many_users,
            "role_id": "888000000000000001",
            "mode": "add"
        })),
    )
    .await;
    assert_eq!(bulk_status, StatusCode::BAD_REQUEST, "{bulk_body}");

    let too_many_roles: Vec<String> = (1..=26)
        .map(|i| (888_000_000_000_000_000u64 + i).to_string())
        .collect();
    let (roles_status, _, roles_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/{MEMBER_UID}/roles?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({
            "remove_role_ids": too_many_roles
        })),
    )
    .await;
    assert_eq!(roles_status, StatusCode::BAD_REQUEST, "{roles_body}");

    let too_many_promote_removes: Vec<String> = (1..=12)
        .map(|i| (888_000_000_000_000_000u64 + i).to_string())
        .collect();
    let (promote_status, _, promote_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/members/{MEMBER_UID}/promote?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({
            "target_role_id": "888000000000000099",
            "remove_role_ids": too_many_promote_removes
        })),
    )
    .await;
    assert_eq!(promote_status, StatusCode::BAD_REQUEST, "{promote_body}");

    // 5. GDPR-anonymized Ask a Mod row (author_id = 0) never records target_user_id = 0 in audit logs
    let (anon_inq_id,): (i64,) = sqlx::query_as(
        "INSERT INTO ask_mod_threads
         (guild_id, author_id, topic, subject, initial_message, status,
          parent_channel_id, thread_id, starter_message_id, message_count, last_message_at, last_message_by)
         VALUES ($1, 0, 'question', 'Anonymized inquiry', '[Redacted]', 'open',
                 $2, $3, $4, 1, utc_now_iso(), 0)
         RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(777_000_000_000_000_100_i64)
    .bind(777_000_000_000_000_123_i64)
    .bind(777_000_000_000_000_124_i64)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (inq_status, _, inq_body) = send_json(
        &app,
        Method::GET,
        &format!("/api/ask-mod/inquiries?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        None,
    )
    .await;
    assert_eq!(inq_status, StatusCode::OK, "{inq_body}");
    let inq_json: Value = serde_json::from_str(&inq_body).unwrap();
    let items = inq_json["inquiries"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["author_name"], "Unknown");
    assert_eq!(items[0]["author_in_guild"], false);
    assert_eq!(items[0]["author_active_warnings"], 0);

    let (close_status, _, close_body) = send_json(
        &app,
        Method::POST,
        &format!("/api/ask-mod/inquiries/{anon_inq_id}/close?guild_id={GUILD_A}"),
        Some(&admin_cookie),
        Some(serde_json::json!({ "resolved": true, "summary": "Closed anonymized thread" })),
    )
    .await;
    assert_eq!(close_status, StatusCode::OK, "{close_body}");

    let (logged_target,): (Option<i64>,) = sqlx::query_as(
        "SELECT target_user_id FROM moderation_logs WHERE guild_id = $1 AND action = 'ask_mod_resolved' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        logged_target.is_none(),
        "anonymized author_id=0 must record NULL target_user_id in moderation_logs, got: {logged_target:?}"
    );
}
