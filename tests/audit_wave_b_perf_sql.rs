mod common;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::{
    Cache, ChannelId, ChannelType, Guild, GuildChannel, GuildCreateEvent, GuildId, HttpBuilder,
    Member, Permissions, Role, RoleId, User, UserId, UserUpdateEvent,
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use wlm_discord_bot::api;
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::admin_audit::{
    AdminAuditFilter, AuditCategory, AuditEntry, AuditSource, AuditTargetType,
};
use wlm_discord_bot::db::networks::{CreateNetworkInput, guild_scope_key, network_scope_key};
use wlm_discord_bot::db::profiles::UpsertMemberProfileInput;
use wlm_discord_bot::db::sam::{DEFAULT_HISTORY_RETENTION_DAYS, UpsertSamReport};
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::xp_ledger::{XpLeaderboardWindow, XpSource};
use wlm_discord_bot::state::{AppState, DiscordHandle};

use common::{create_signed_member_session_cookie, create_signed_session_cookie, test_pool};

const GUILD_A: u64 = 1_410_000_000_000_000_001;
const GUILD_B: u64 = 1_410_000_000_000_000_002;
const BOT_UID: u64 = 1_410_000_000_000_000_099;

const GUILD_OWNER_UID: u64 = 1_410_000_000_000_000_100;
const ADMIN_UID: u64 = 1_410_000_000_000_000_101;
const SENIOR_MOD_UID: u64 = 1_410_000_000_000_000_102;
const JUNIOR_MOD_UID: u64 = 1_410_000_000_000_000_103;
const PEER_MOD_UID: u64 = 1_410_000_000_000_000_104;
const REGULAR_UID: u64 = 1_410_000_000_000_000_105;

const ROLE_ADMIN: u64 = 1_410_000_000_000_000_201;
const ROLE_SENIOR_MOD: u64 = 1_410_000_000_000_000_202;
const ROLE_JUNIOR_MOD: u64 = 1_410_000_000_000_000_203;
const ROLE_MEMBER: u64 = 1_410_000_000_000_000_204;
const ROLE_NEW_IN_TOWN: u64 = 1_410_000_000_000_000_205;

const CH_GENERAL: u64 = 1_410_000_000_000_000_301;

fn build_state(pool: sqlx::PgPool, extra: HashMap<String, String>) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".to_string(), GUILD_A.to_string());
    env.insert(
        "ALLOWED_GUILD_IDS".to_string(),
        format!("{GUILD_A},{GUILD_B}"),
    );
    env.insert(
        "SESSION_SECRET".to_string(),
        "wave-b-test-secret-with-more-than-32-characters-for-sha512".to_string(),
    );
    env.extend(extra);
    AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    )
}

async fn body_text(resp: axum::response::Response) -> String {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn body_json(resp: axum::response::Response) -> Value {
    let text = body_text(resp).await;
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
}

fn make_role(guild_id: u64, id: u64, name: &str, position: i16, permissions: Permissions) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(guild_id);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    role
}

fn make_member(guild_id: u64, user_id: u64, username: &str, roles: &[u64]) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut member = Member::default();
    member.guild_id = GuildId::new(guild_id);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(json!(role_ids)).unwrap();
    member
}

fn make_channel(guild_id: u64, id: u64, name: &str) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(guild_id);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch
}

async fn attach_cached_guild(
    state: &AppState,
    guild_id: u64,
    guild_name: &str,
    owner_id: u64,
    roles: Vec<Role>,
    members: Vec<Member>,
) {
    let token: serenity::Token = "Bot.test-token.placeholder".parse().unwrap();
    let http = Arc::new(HttpBuilder::new(token).ratelimiter_disabled(true).build());
    let cache = Arc::new(Cache::default());

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-wave-b-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    let mut guild = Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.name = guild_name.parse().unwrap();
    guild.owner_id = UserId::new(owner_id);
    for r in roles {
        guild.roles.insert(r);
    }
    for m in members {
        guild.members.insert(m);
    }
    let channels_vec = vec![make_channel(guild_id, CH_GENERAL, "general")];
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels_vec).unwrap();
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);
    assert!(cache.guild(GuildId::new(guild_id)).is_some());

    state
        .mark_bot_ready(
            "wlm-wave-b-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;
}

// ============================================================================
// 1. [PERF-05 / PRIV-18] Migration 0026: Covering index, duplicate drop,
//    GDPR leading user/member indexes, and composite census FK enforcement
// ============================================================================

#[tokio::test]
async fn migration_0026_indexes_dropped_duplicate_and_composite_census_fk() {
    let pool = test_pool().await;

    // 1. Covering partial index on xp_ledger exists with INCLUDE and WHERE predicate
    let cov_def: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'idx_xp_ledger_guild_window_cov'",
    )
    .fetch_optional(&pool)
    .await
    .unwrap();
    let cov_def = cov_def.expect("idx_xp_ledger_guild_window_cov must exist");
    assert!(
        cov_def.contains("INCLUDE (user_id, amount, source)"),
        "expected INCLUDE columns on covering index: {cov_def}"
    );
    assert!(
        cov_def.contains("source <> 'reset'"),
        "expected partial predicate excluding reset rows: {cov_def}"
    );

    // 2. Redundant idx_activity_guild_user was dropped
    let dup_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = 'idx_activity_guild_user')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !dup_exists,
        "duplicate idx_activity_guild_user must be dropped in migration 0026"
    );

    // 3. All GDPR leading (user_id)/(member_id) indexes exist
    let expected_indexes = [
        "idx_xp_ledger_guild_window_cov",
        "idx_xp_ledger_guild_user_window_cov",
        "idx_xp_ledger_user_id",
        "idx_xp_guild_reset_tokens_requested_by",
        "idx_activity_user_id",
        "idx_graduation_queue_user_id",
        "idx_tomato_stats_user_id",
        "idx_birthday_announcement_log_user_id",
        "idx_onboarding_census_responses_user_id",
        "idx_welcome_queue_items_user_id",
        "idx_onboarding_checkin_dms_user_id",
        "idx_donor_member_links_member_id",
        "idx_donation_claim_challenges_member_id",
        "idx_donation_records_donor_email_hash",
        "idx_goose_actions_actor_id",
        "idx_goose_actions_target_id",
        "idx_goose_arsenal_member_id",
        "idx_goose_activity_user_id",
    ];
    for idx_name in expected_indexes {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE schemaname = 'public' AND indexname = $1)",
        )
        .bind(idx_name)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            present,
            "expected migration 0026 index `{idx_name}` to exist"
        );
    }

    // 4. Composite FK (category_id, option_id) on onboarding_census_responses blocks cross-category options
    let (cat_a,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_categories (guild_id, name, prompt) VALUES ($1, 'Region', 'Where?') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (cat_b,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_categories (guild_id, name, prompt) VALUES ($1, 'Interests', 'Hobbies?') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (opt_a,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_options (guild_id, category_id, label) VALUES ($1, $2, 'East') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(cat_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (opt_b,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_options (guild_id, category_id, label) VALUES ($1, $2, 'Gardening') RETURNING id",
    )
    .bind(GUILD_A as i64)
    .bind(cat_b)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Valid pair succeeds
    sqlx::query(
        "INSERT INTO onboarding_census_responses (guild_id, user_id, category_id, option_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(GUILD_A as i64)
    .bind(REGULAR_UID as i64)
    .bind(cat_a)
    .bind(opt_a)
    .execute(&pool)
    .await
    .expect("matching (category_id, option_id) must succeed");

    // Mismatched pair (cat_a with opt_b from cat_b) MUST be rejected by composite FK
    let mismatched = sqlx::query(
        "INSERT INTO onboarding_census_responses (guild_id, user_id, category_id, option_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(GUILD_A as i64)
    .bind(REGULAR_UID as i64)
    .bind(cat_a)
    .bind(opt_b)
    .execute(&pool)
    .await;
    assert!(
        mismatched.is_err(),
        "composite FK fk_census_responses_category_option must reject cross-category option_id"
    );
}

// ============================================================================
// 2. [COMM-01 + PERF-05] Shared Tomato Leaderboard Peer-Guild GDPR Isolation
//    & Non-Leaking Per-User Fields Across Cached Pages
// ============================================================================

#[tokio::test]
async fn comm_01_shared_tomato_leaderboard_redacts_peer_guild_gdpr_opt_outs() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), HashMap::new());

    db::guilds::upsert_guild(&pool, GUILD_A, "Network Alpha", None, true)
        .await
        .unwrap();
    db::guilds::upsert_guild(&pool, GUILD_B, "Network Beta", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_A).await.unwrap();

    // Shared Tomato economy = TRUE, shared privacy preferences = FALSE
    let net = db::networks::create_network(
        &pool,
        &CreateNetworkInput {
            name: "Shared Tomato Net".into(),
            slug: Some("shared-tomato-net".into()),
            description: "Test split privacy network".into(),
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
    state.invalidate_guild_config(GUILD_A);
    state.invalidate_guild_config(GUILD_B);

    db::xp_ledger::upsert_public_leaderboard_settings(&pool, GUILD_A, true, true, true)
        .await
        .unwrap();

    let net_scope = network_scope_key(net.id);
    let guild_b_scope = guild_scope_key(GUILD_B);

    let alice_uid = 1_420_000_000_000_000_001u64;
    let bob_uid = 1_420_000_000_000_000_002u64;
    let charlie_uid = 1_420_000_000_000_000_003u64;

    for (uid, name) in [
        (alice_uid, "Alice Shared"),
        (bob_uid, "Bob OptedOutInGuildB"),
        (charlie_uid, "Charlie Shared"),
    ] {
        db::profiles::upsert_profile(
            &pool,
            GUILD_A,
            uid,
            &UpsertMemberProfileInput {
                display_name: name.to_string(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }

    // Seed shared Tomato stats: BOB is #1 across all categories, ALICE #2, CHARLIE #3.
    for (uid, thrown, coins, reflex) in [
        (alice_uid, 120i64, 500i64, 150i64),
        (bob_uid, 999, 9_999, 45),
        (charlie_uid, 60, 200, 210),
    ] {
        db::tomato::get_or_create_stats(&pool, &net_scope, uid)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE tomato_stats
             SET tomatoes_thrown = $3, coins = $4, fastest_dodge_ms = $5
             WHERE scope_key = $1 AND user_id = $2",
        )
        .bind(&net_scope)
        .bind(uid as i64)
        .bind(thrown)
        .bind(coins)
        .bind(reflex)
        .execute(&pool)
        .await
        .unwrap();
    }

    // BOB opts out of game_participation ONLY in GUILD_B (`guild:<GUILD_B>`).
    db::privacy::restrictions::add_restriction(
        &pool,
        &guild_b_scope,
        bob_uid,
        "game_participation",
        Some("Opted out in Guild B"),
    )
    .await
    .unwrap();

    let app = api::build_router(state.clone());

    // 1. Unauthenticated /tomato on GUILD_A across multiple categories must exclude BOB completely
    for cat in ["thrown", "coins", "fastest_reflex"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/public/leaderboard/tomato?guild_id={GUILD_A}&category={cat}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let raw = body_text(resp).await;
        assert!(
            !raw.contains("Bob OptedOutInGuildB"),
            "COMM-01 leak: Guild B opted-out member appeared on Guild A category={cat}: {raw}"
        );
        let json: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["total_ranked"], 2, "BOB must be excluded in {cat}");
        let entries = json["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["display_name"], "Community Member");
        assert_eq!(entries[1]["display_name"], "Community Member");
        assert_eq!(entries[0]["thrown"], 120, "Alice must rank first");
        assert_eq!(entries[1]["thrown"], 60, "Charlie must rank second");
        assert_eq!(entries[0]["is_self"], false);
        assert_eq!(entries[1]["is_self"], false);
    }

    // 2. /meta tomato_ranked_count must also exclude BOB
    let meta_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/public/leaderboard/meta?guild_id={GUILD_A}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(meta_resp.status(), StatusCode::OK);
    assert_eq!(body_json(meta_resp).await["tomato_ranked_count"], 2);

    // 3. Authenticated BOB on GUILD_A must see my_opted_out = true, my_standing = null
    let bob_cookie = create_signed_member_session_cookie(&state, "comm01-bob", bob_uid, true).await;
    let bob_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/tomato?guild_id={GUILD_A}&category=thrown"
                ))
                .header(header::COOKIE, &bob_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bob_resp.status(), StatusCode::OK);
    let bob_json = body_json(bob_resp).await;
    assert_eq!(bob_json["my_opted_out"], true);
    assert!(bob_json["my_standing"].is_null());

    // 4. Authenticated CHARLIE on GUILD_A sees rank 2 (not 3!) and is_self ONLY on entry #2,
    //    and immediately afterward ALICE sees rank 1 and is_self ONLY on entry #1 (cache isolation!).
    let charlie_cookie =
        create_signed_member_session_cookie(&state, "comm01-charlie", charlie_uid, true).await;
    let charlie_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/tomato?guild_id={GUILD_A}&category=thrown"
                ))
                .header(header::COOKIE, &charlie_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(charlie_resp.status(), StatusCode::OK);
    let charlie_json = body_json(charlie_resp).await;
    assert_eq!(charlie_json["my_opted_out"], false);
    assert_eq!(charlie_json["my_standing"]["rank"], 2);
    assert_eq!(charlie_json["entries"][0]["is_self"], false);
    assert_eq!(charlie_json["entries"][1]["is_self"], true);

    let alice_cookie =
        create_signed_member_session_cookie(&state, "comm01-alice", alice_uid, true).await;
    let alice_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/public/leaderboard/tomato?guild_id={GUILD_A}&category=thrown"
                ))
                .header(header::COOKIE, &alice_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alice_resp.status(), StatusCode::OK);
    let alice_json = body_json(alice_resp).await;
    assert_eq!(alice_json["my_opted_out"], false);
    assert_eq!(alice_json["my_standing"]["rank"], 1);
    assert_eq!(alice_json["entries"][0]["is_self"], true);
    assert_eq!(alice_json["entries"][1]["is_self"], false);
}

// ============================================================================
// 3. [PERF-05] Public Leaderboard 20s Response Cache, Invalidation & IP Rate Limit
// ============================================================================

#[tokio::test]
async fn perf_05_public_leaderboard_cache_invalidation_and_ip_rate_limit() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), HashMap::new());
    db::guilds::upsert_guild(&pool, GUILD_A, "Cached Guild", None, true)
        .await
        .unwrap();
    db::xp_ledger::upsert_public_leaderboard_settings(&pool, GUILD_A, true, true, true)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, REGULAR_UID, GUILD_A, 500)
        .await
        .unwrap();

    let app = api::build_router(state.clone());
    let client_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 42)), 54321);

    let make_req = || {
        let mut req = Request::builder()
            .uri(format!(
                "/api/public/leaderboard/xp?guild_id={GUILD_A}&window=all_time"
            ))
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(ConnectInfo(client_addr));
        req
    };

    // First call warms the 20s response cache
    let first = app.clone().oneshot(make_req()).await.unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(body_json(first).await["total_ranked"], 1);

    // Mutating DB directly within the 20s TTL is served from cache
    db::levels::set_user_xp(&pool, PEER_MOD_UID, GUILD_A, 900)
        .await
        .unwrap();
    let second = app.clone().oneshot(make_req()).await.unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(
        body_json(second).await["total_ranked"],
        1,
        "expected 20s response cache hit before TTL expiry"
    );

    // Updating public leaderboard settings invalidates the guild cache immediately
    let admin_cookie =
        create_signed_session_cookie(&state, "perf05-admin-lb", ADMIN_UID, true, true, false).await;
    let toggle = app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri("/api/community/public-leaderboard/settings")
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::from(
                    r#"{"enabled":true,"show_xp":true,"show_tomato":false}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(toggle.status(), StatusCode::OK);

    let after_invalidation = app.clone().oneshot(make_req()).await.unwrap();
    assert_eq!(after_invalidation.status(), StatusCode::OK);
    assert_eq!(
        body_json(after_invalidation).await["total_ranked"],
        2,
        "expected fresh DB count after settings update invalidated cache"
    );

    // Exhaust the 60/min unauthenticated per-IP rate limit (3 already consumed above -> 57 more OK, 61st -> 429)
    for _ in 0..57 {
        let resp = app.clone().oneshot(make_req()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
    let throttled = app.clone().oneshot(make_req()).await.unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body_json(throttled).await["code"], "rate_limited");

    // Different IP is unaffected
    let other_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99)), 54322);
    let mut other_req = Request::builder()
        .uri(format!(
            "/api/public/leaderboard/xp?guild_id={GUILD_A}&window=all_time"
        ))
        .body(Body::empty())
        .unwrap();
    other_req.extensions_mut().insert(ConnectInfo(other_addr));
    let other_resp = app.clone().oneshot(other_req).await.unwrap();
    assert_eq!(other_resp.status(), StatusCode::OK);
}

// ============================================================================
// 4. [COMM-05 + PERF-06] Member Directory Private Note Count Redaction
//    Across Directory, status=noted, Stats, CSV, and Cross-Viewer Cache Isolation
// ============================================================================

#[tokio::test]
async fn comm_05_member_directory_redacts_self_and_senior_staff_note_counts_and_isolates_cache() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), HashMap::new());
    db::guilds::upsert_guild(&pool, GUILD_A, "Directory Guild", None, true)
        .await
        .unwrap();

    let roles = vec![
        make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
        make_role(GUILD_A, ROLE_MEMBER, "Member", 1, Permissions::empty()),
        make_role(
            GUILD_A,
            ROLE_JUNIOR_MOD,
            "Junior Mod",
            10,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_SENIOR_MOD,
            "Senior Mod",
            20,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            GUILD_A,
            ROLE_ADMIN,
            "Server Admin",
            30,
            Permissions::ADMINISTRATOR,
        ),
    ];
    let members = vec![
        make_member(GUILD_A, GUILD_OWNER_UID, "guild_owner", &[]),
        make_member(GUILD_A, ADMIN_UID, "server_admin", &[ROLE_ADMIN]),
        make_member(GUILD_A, SENIOR_MOD_UID, "senior_mod", &[ROLE_SENIOR_MOD]),
        make_member(GUILD_A, JUNIOR_MOD_UID, "junior_mod", &[ROLE_JUNIOR_MOD]),
        make_member(GUILD_A, PEER_MOD_UID, "peer_mod", &[ROLE_JUNIOR_MOD]),
        make_member(GUILD_A, REGULAR_UID, "regular_member", &[ROLE_MEMBER]),
    ];
    attach_cached_guild(
        &state,
        GUILD_A,
        "Directory Guild",
        GUILD_OWNER_UID,
        roles,
        members,
    )
    .await;

    // Seed private staff notes on ALL 6 members (including self, peer, senior, admin, owner, regular)
    db::notes::add_note(
        &pool,
        GUILD_A,
        GUILD_OWNER_UID,
        ADMIN_UID,
        "Admin",
        "owner note",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        ADMIN_UID,
        GUILD_OWNER_UID,
        "Owner",
        "admin note 1",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        ADMIN_UID,
        GUILD_OWNER_UID,
        "Owner",
        "admin note 2",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        SENIOR_MOD_UID,
        ADMIN_UID,
        "Admin",
        "senior mod note",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        JUNIOR_MOD_UID,
        ADMIN_UID,
        "Admin",
        "self note 1",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        JUNIOR_MOD_UID,
        ADMIN_UID,
        "Admin",
        "self note 2",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        PEER_MOD_UID,
        ADMIN_UID,
        "Admin",
        "peer mod note",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        REGULAR_UID,
        ADMIN_UID,
        "Admin",
        "regular note 1",
    )
    .await
    .unwrap();
    db::notes::add_note(
        &pool,
        GUILD_A,
        REGULAR_UID,
        ADMIN_UID,
        "Admin",
        "regular note 2",
    )
    .await
    .unwrap();

    let admin_cookie =
        create_signed_session_cookie(&state, "dir-admin-sess", ADMIN_UID, true, true, false).await;
    let mod_cookie =
        create_signed_session_cookie(&state, "dir-jmod-sess", JUNIOR_MOD_UID, false, true, false)
            .await;

    let app = api::build_router(state.clone());

    // 1. Admin warms the 10s snapshot cache and sees ALL 6 noted members
    let admin_noted = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory?status=noted")
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_noted.status(), StatusCode::OK);
    let admin_noted_json = body_json(admin_noted).await;
    assert_eq!(admin_noted_json["filtered_count"], 6);

    let admin_stats = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/stats")
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_stats.status(), StatusCode::OK);
    assert_eq!(
        body_json(admin_stats).await["moderation"]["members_with_notes"],
        6
    );

    // 2. Immediately within the 10s snapshot cache window, Junior Mod MUST have self, peer,
    //    senior mod, admin, and owner note counts redacted to 0 across ALL directory endpoints!
    let mod_all = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory")
                .header(header::COOKIE, &mod_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_all.status(), StatusCode::OK);
    let mod_all_json = body_json(mod_all).await;
    for entry in mod_all_json["members"].as_array().unwrap() {
        let id = entry["id"].as_str().unwrap();
        let expected_notes = if id == REGULAR_UID.to_string() { 2 } else { 0 };
        assert_eq!(
            entry["note_count"], expected_notes,
            "COMM-05 violation for viewer=junior_mod inspecting member={id}: {entry}"
        );
    }

    // status=noted MUST only return the lower-ranked regular member (not self/peer/senior/admin/owner)
    let mod_noted = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory?status=noted")
                .header(header::COOKIE, &mod_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_noted.status(), StatusCode::OK);
    let mod_noted_json = body_json(mod_noted).await;
    assert_eq!(mod_noted_json["filtered_count"], 1);
    assert_eq!(mod_noted_json["members"][0]["id"], REGULAR_UID.to_string());

    // /api/members/stats MUST report members_with_notes == 1 for Junior Mod
    let mod_stats = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/stats")
                .header(header::COOKIE, &mod_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_stats.status(), StatusCode::OK);
    assert_eq!(
        body_json(mod_stats).await["moderation"]["members_with_notes"],
        1
    );

    // /api/members/directory.csv MUST redact self/senior note counts to "0"
    let mod_csv_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory.csv")
                .header(header::COOKIE, &mod_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mod_csv_resp.status(), StatusCode::OK);
    let mod_csv = body_text(mod_csv_resp).await;
    for line in mod_csv.lines().skip(1) {
        if line.contains(&JUNIOR_MOD_UID.to_string())
            || line.contains(&PEER_MOD_UID.to_string())
            || line.contains(&SENIOR_MOD_UID.to_string())
            || line.contains(&ADMIN_UID.to_string())
            || line.contains(&GUILD_OWNER_UID.to_string())
        {
            assert!(
                line.contains(",\"0\",\"0\",\"0\","),
                "CSV leaked non-zero note_count for protected staff row: {line}"
            );
        } else if line.contains(&REGULAR_UID.to_string()) {
            assert!(
                line.contains(",\"0\",\"0\",\"2\","),
                "CSV should retain visible note_count=2 for regular member: {line}"
            );
        }
    }

    // 3. Re-querying as Admin immediately still returns all 6 (cached base snapshot was NOT mutated!)
    let admin_recheck = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/members/directory?status=noted")
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_recheck.status(), StatusCode::OK);
    assert_eq!(body_json(admin_recheck).await["filtered_count"], 6);
}

// ============================================================================
// 5. [PERF-06] Overview targeted `ready_for_graduation_count` SQL query
// ============================================================================

#[tokio::test]
async fn perf_06_overview_ready_for_graduation_targeted_sql_count() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), HashMap::new());
    db::guilds::upsert_guild(&pool, GUILD_A, "Overview Guild", None, true)
        .await
        .unwrap();
    db::settings::upsert_guild_settings(
        &pool,
        GUILD_A,
        &UpdateGuildSettings {
            welcome_graduation_threshold: Some(10),
            welcome_wagon_enabled: Some(true),
            welcome_new_in_town_role_id: Some(ROLE_NEW_IN_TOWN),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(GUILD_A);

    let newcomer_ready_1 = 1_430_000_000_000_000_001u64;
    let newcomer_ready_2 = 1_430_000_000_000_000_002u64;
    let newcomer_below = 1_430_000_000_000_000_003u64;
    let veteran_high = 1_430_000_000_000_000_004u64;

    let roles = vec![
        make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
        make_role(
            GUILD_A,
            ROLE_NEW_IN_TOWN,
            "New In Town",
            2,
            Permissions::empty(),
        ),
        make_role(GUILD_A, ROLE_MEMBER, "Member", 5, Permissions::empty()),
    ];
    let members = vec![
        make_member(GUILD_A, newcomer_ready_1, "new1", &[ROLE_NEW_IN_TOWN]),
        make_member(GUILD_A, newcomer_ready_2, "new2", &[ROLE_NEW_IN_TOWN]),
        make_member(GUILD_A, newcomer_below, "new3", &[ROLE_NEW_IN_TOWN]),
        make_member(GUILD_A, veteran_high, "vet1", &[ROLE_MEMBER]),
    ];
    attach_cached_guild(
        &state,
        GUILD_A,
        "Overview Guild",
        GUILD_OWNER_UID,
        roles,
        members,
    )
    .await;

    for (uid, count) in [
        (newcomer_ready_1, 10i64),
        (newcomer_ready_2, 25),
        (newcomer_below, 9),
        (veteran_high, 500),
    ] {
        sqlx::query(
            "INSERT INTO activity (guild_id, user_id, message_count, updated_at) VALUES ($1, $2, $3, utc_now_iso())",
        )
        .bind(GUILD_A as i64)
        .bind(uid as i64)
        .bind(count)
        .execute(&pool)
        .await
        .unwrap();
    }

    let admin_cookie =
        create_signed_session_cookie(&state, "overview-admin", ADMIN_UID, true, true, false).await;
    let app = api::build_router(state);

    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/overview")
                .header(header::COOKIE, &admin_cookie)
                .header("X-WLM-Guild-Id", GUILD_A.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_json(resp).await;
    assert_eq!(body["new_in_town_count"], 3);
    assert_eq!(body["ready_for_graduation_count"], 2);
}

// ============================================================================
// 6. [PERF-05] Admin Audit QueryBuilder + Single-Pass CTE Facets Parity
// ============================================================================

#[tokio::test]
async fn perf_05_admin_audit_query_builder_and_single_cte_facets_parity() {
    let pool = test_pool().await;

    // Empty guild returns clean zeroed facets via single-pass CTE
    let empty_facets = db::admin_audit::get_facets_and_summary(&pool, GUILD_B, false)
        .await
        .unwrap();
    assert_eq!(empty_facets.total_all, 0);
    assert_eq!(empty_facets.last_24h, 0);
    assert_eq!(empty_facets.distinct_actors_24h, 0);
    assert!(empty_facets.by_category.is_empty());
    assert!(empty_facets.by_source.is_empty());
    assert!(empty_facets.available_actions.is_empty());

    // Seed guild A + global (guild_id = 0) entries across categories, sources, actors, details
    let id1 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Xp,
            "xp.adjusted",
            "Awarded 100% bonus",
        )
        .actor(Some(ADMIN_UID), "AdminOne")
        .target_member(REGULAR_UID, "RegUser")
        .source(AuditSource::Dashboard)
        .details(json!({ "note_tag": "milestone_alpha" })),
    )
    .await
    .unwrap();
    let id2 = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(
            GUILD_A,
            AuditCategory::Config,
            "config.updated",
            "Updated settings",
        )
        .actor(Some(SENIOR_MOD_UID), "ModTwo")
        .target(AuditTargetType::Settings, GUILD_A, "Guild Settings")
        .source(AuditSource::Discord)
        .details(json!({ "field": "pronoun_regex" })),
    )
    .await
    .unwrap();
    let _global_id = db::admin_audit::record_strict(
        &pool,
        AuditEntry::new(0, AuditCategory::Owner, "owner.sync", "Global owner sync")
            .actor(Some(GUILD_OWNER_UID), "BotOwner")
            .source(AuditSource::Api),
    )
    .await
    .unwrap();

    // Unfiltered guild-only vs include_global
    let (rows_local, total_local, has_more_local) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            include_global: false,
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total_local, 2);
    assert_eq!(rows_local.len(), 2);
    assert!(!has_more_local);

    let (rows_global, total_global, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            include_global: true,
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(total_global, 3);
    assert_eq!(rows_global.len(), 3);

    // Filter by category, actor_id, target_user_id, source, and before_id keyset
    let (cat_rows, cat_total, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            category: Some("xp"),
            actor_id: Some(ADMIN_UID),
            target_user_id: Some(REGULAR_UID),
            source: Some("dashboard"),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(cat_total, 1);
    assert_eq!(cat_rows[0].id, id1);

    // Keyset pagination with before_id
    let (before_rows, _, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            before_id: Some(id2),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(before_rows.len(), 1);
    assert_eq!(before_rows[0].id, id1);

    // Search matching JSONB details & literal '%' wildcard escaping
    let (search_details, sd_total, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            search: Some("milestone_alpha"),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(sd_total, 1);
    assert_eq!(search_details[0].id, id1);

    let (search_pct, pct_total, _) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            search: Some("100%"),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(pct_total, 1);
    assert_eq!(search_pct[0].id, id1);

    // Zero-match short-circuit
    let (none_rows, none_total, none_more) = db::admin_audit::list_filtered(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            search: Some("does-not-exist-anywhere"),
            limit: 10,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(none_total, 0);
    assert!(none_rows.is_empty());
    assert!(!none_more);

    // list_for_export parity + truncation
    let (exp_rows, truncated) = db::admin_audit::list_for_export(
        &pool,
        GUILD_A,
        &AdminAuditFilter {
            include_global: true,
            ..Default::default()
        },
        2,
    )
    .await
    .unwrap();
    assert_eq!(exp_rows.len(), 2);
    assert!(truncated);

    // Single-pass CTE facets parity (local and with global)
    let local_facets = db::admin_audit::get_facets_and_summary(&pool, GUILD_A, false)
        .await
        .unwrap();
    assert_eq!(local_facets.total_all, 2);
    assert_eq!(local_facets.last_24h, 2);
    assert_eq!(local_facets.distinct_actors_24h, 2);
    assert_eq!(local_facets.by_category.get("xp"), Some(&1));
    assert_eq!(local_facets.by_category.get("config"), Some(&1));
    assert_eq!(local_facets.by_source.get("dashboard"), Some(&1));
    assert_eq!(local_facets.by_source.get("discord"), Some(&1));
    assert_eq!(
        local_facets.available_actions,
        vec!["config.updated".to_string(), "xp.adjusted".to_string()]
    );

    let global_facets = db::admin_audit::get_facets_and_summary(&pool, GUILD_A, true)
        .await
        .unwrap();
    assert_eq!(global_facets.total_all, 3);
    assert_eq!(global_facets.distinct_actors_24h, 3);
    assert_eq!(global_facets.by_category.get("owner"), Some(&1));
    assert_eq!(global_facets.by_source.get("api"), Some(&1));
}

// ============================================================================
// 7. [PERF-05 / PERF-07] XP Ledger QueryBuilder & UNNEST Guild Reset Batching
// ============================================================================

#[tokio::test]
async fn perf_05_07_xp_ledger_query_builder_and_unnest_guild_reset() {
    let pool = test_pool().await;
    let now = Utc::now();

    let u1 = 1_440_000_000_000_000_001u64;
    let u2 = 1_440_000_000_000_000_002u64;
    let u3 = 1_440_000_000_000_000_003u64;
    let u4_zero = 1_440_000_000_000_000_004u64;

    db::levels::set_user_xp(&pool, u1, GUILD_A, 150)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, u2, GUILD_A, 350)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, u3, GUILD_A, 1_000)
        .await
        .unwrap();
    db::levels::set_user_xp(&pool, u4_zero, GUILD_A, 0)
        .await
        .unwrap();

    let ts = now.format("%Y-%m-%dT%H:%M:%SZ").to_string();
    sqlx::query(
        "INSERT INTO xp_ledger (guild_id, user_id, amount, source, reason, created_at)
         VALUES ($1, $2, 150, 'message', 'msg xp', $5),
                ($1, $3, 350, 'voice', 'voice xp', $5),
                ($1, $4, 1000, 'reaction', 'react xp', $5)",
    )
    .bind(GUILD_A as i64)
    .bind(u1 as i64)
    .bind(u2 as i64)
    .bind(u3 as i64)
    .bind(&ts)
    .execute(&pool)
    .await
    .unwrap();

    // Dynamic QueryBuilder combinations in list_xp_ledger
    // (`set_user_xp` writes 3 `admin_award` rows + our 3 manual rows = 6 total)
    let (all_rows, all_total) = db::xp_ledger::list_xp_ledger(&pool, GUILD_A, None, None, 50, 0)
        .await
        .unwrap();
    assert_eq!(all_total, 6);
    assert_eq!(all_rows.len(), 6);

    let (u2_rows, u2_total) = db::xp_ledger::list_xp_ledger(&pool, GUILD_A, Some(u2), None, 50, 0)
        .await
        .unwrap();
    assert_eq!(u2_total, 2);
    assert!(u2_rows.iter().all(|r| r.user_id == u2 as i64));

    let (voice_rows, voice_total) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_A, None, Some(XpSource::Voice), 50, 0)
            .await
            .unwrap();
    assert_eq!(voice_total, 1);
    assert_eq!(voice_rows[0].user_id, u2 as i64);
    assert_eq!(voice_rows[0].amount, 350);

    let (admin_rows, admin_total) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_A, None, Some(XpSource::AdminAward), 50, 0)
            .await
            .unwrap();
    assert_eq!(admin_total, 3);
    assert_eq!(admin_rows.len(), 3);

    let (empty_rows, empty_total) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_A, Some(u1), Some(XpSource::Voice), 50, 0)
            .await
            .unwrap();
    assert_eq!(empty_total, 0);
    assert!(empty_rows.is_empty());

    // Execute batched UNNEST guild XP reset
    let preview = db::xp_ledger::create_guild_reset_preview(&pool, GUILD_A, ADMIN_UID, now)
        .await
        .unwrap();
    assert_eq!(preview.affected_users, 3);
    assert_eq!(preview.total_xp, 1_500);

    let exec = db::xp_ledger::execute_guild_reset(
        &pool,
        GUILD_A,
        ADMIN_UID,
        &preview.confirmation_token,
        "Season 2 fresh start",
        now + Duration::seconds(5),
    )
    .await
    .unwrap();
    assert_eq!(exec.users_reset, 3);
    assert_eq!(exec.total_xp_cleared, 1_500);

    // Every affected user is reset to 0 XP / level 1
    for uid in [u1, u2, u3, u4_zero] {
        let row = db::levels::get_user(&pool, uid, GUILD_A)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.xp, 0);
        assert_eq!(row.level, 1);
    }

    // Exactly 3 'reset' rows with matching negative amounts were bulk-inserted
    let (reset_rows, reset_total) =
        db::xp_ledger::list_xp_ledger(&pool, GUILD_A, None, Some(XpSource::Reset), 50, 0)
            .await
            .unwrap();
    assert_eq!(reset_total, 3);
    let mut by_user: HashMap<i64, i64> = HashMap::new();
    for r in &reset_rows {
        assert_eq!(r.actor_id, Some(ADMIN_UID as i64));
        assert!(r.reason.contains("Season 2 fresh start"));
        by_user.insert(r.user_id, r.amount);
    }
    assert_eq!(by_user.get(&(u1 as i64)), Some(&-150));
    assert_eq!(by_user.get(&(u2 as i64)), Some(&-350));
    assert_eq!(by_user.get(&(u3 as i64)), Some(&-1_000));
    assert!(!by_user.contains_key(&(u4_zero as i64)));

    // Rolling 7d window leaderboard respects the reset watermark (0 ranked right after reset)
    let post_reset_7d = db::xp_ledger::count_ranked_users_window(
        &pool,
        GUILD_A,
        XpLeaderboardWindow::Days7,
        now + Duration::seconds(10),
    )
    .await
    .unwrap();
    assert_eq!(post_reset_7d, 0);
}

// ============================================================================
// 8. [PERF-07] SAM `commit_appraisal_run` UNNEST Batching & Deduplication Parity
// ============================================================================

#[tokio::test]
async fn perf_07_sam_commit_appraisal_run_unnest_batch_parity() {
    let pool = test_pool().await;
    let now_str = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();

    let make_sam = |cid: u64, name: &str, score: i64| UpsertSamReport {
        channel_id: cid,
        guild_id: GUILD_A,
        channel_name: name.to_string(),
        category_name: "Community".to_string(),
        has_topic: true,
        has_pinned_messages: score >= 70,
        naming_convention_ok: true,
        permissions_ok: true,
        last_message_at: Some(now_str.clone()),
        message_count_14d: if score >= 80 { 60 } else { 3 },
        is_underutilized: score < 80,
        health_score: score,
        updated_at: now_str.clone(),
    };

    // Seed a stale channel that must be pruned by the next appraisal run
    let stale_cid = 1_450_000_000_000_000_999u64;
    db::sam::upsert_report(&pool, &make_sam(stale_cid, "old-channel", 40))
        .await
        .unwrap();

    // Build a batch with 5 channels INCLUDING a duplicate channel_id (last-write-wins!)
    let ch1 = 1_450_000_000_000_000_001u64;
    let ch2 = 1_450_000_000_000_000_002u64;
    let ch3 = 1_450_000_000_000_000_003u64;
    let upserts = vec![
        make_sam(ch1, "general-old", 50),
        make_sam(ch2, "help-desk", 90),
        make_sam(ch3, "quiet-corner", 60),
        make_sam(ch1, "general", 95), // duplicate channel_id -> must cleanly win without PG error
    ];
    let active_ids = vec![ch1, ch2, ch3, ch1];

    let (reports, run) = db::sam::commit_appraisal_run(
        &pool,
        GUILD_A,
        "manual:wave-b-test",
        &upserts,
        &active_ids,
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();

    assert_eq!(reports.len(), 3, "stale channel must be removed");
    assert!(
        reports.iter().all(|r| r.channel_id != stale_cid as i64),
        "stale channel must not survive"
    );
    let ch1_rep = reports
        .iter()
        .find(|r| r.channel_id == ch1 as i64)
        .expect("ch1 present");
    assert_eq!(ch1_rep.channel_name, "general");
    assert_eq!(ch1_rep.health_score, 95);

    assert_eq!(run.channel_count, 3);
    assert_eq!(run.underutilized_count, 1); // only ch3 (score 60)
    // avg = (95 + 90 + 60) / 3 = 81.666 -> 81.7
    assert!((run.avg_score - 81.7).abs() < 0.01);

    // History table has exact per-channel rows for this run
    for cid in [ch1, ch2, ch3] {
        let hist = db::sam::list_channel_history(&pool, GUILD_A, cid, 10)
            .await
            .unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].run_id, run.id);
    }

    // Empty active_channel_ids prunes all guild channels cleanly
    let (empty_reports, empty_run) = db::sam::commit_appraisal_run(
        &pool,
        GUILD_A,
        "manual:empty-prune",
        &[],
        &[],
        DEFAULT_HISTORY_RETENTION_DAYS,
    )
    .await
    .unwrap();
    assert!(empty_reports.is_empty());
    assert_eq!(empty_run.channel_count, 0);
    assert_eq!(
        db::sam::list_reports(&pool, GUILD_A).await.unwrap().len(),
        0
    );
}
