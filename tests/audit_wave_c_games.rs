mod common;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{Duration, Utc};
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::{
    ChannelType, GuildChannel, PermissionOverwrite, PermissionOverwriteType,
};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ChannelId, GuildId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{AbortOnDrop, create_signed_session_cookie, test_pool};
use wlm_discord_bot::api::build_router;
use wlm_discord_bot::bot::goose::{
    channel_is_publicly_viewable, filter_cached_guild_members,
    is_channel_excluded_from_community_games, is_goose_user_publicly_hidden,
    is_public_community_channel, redact_gazette_for_public,
};
use wlm_discord_bot::bot::tomato_game::{
    clear_splatted_for_erased_guilds, tomato_runtime_scope_bucket_from_key,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::goose::{
    GooseRandomActionType, GooseSpawnSource, create_rampage, feed_goose, finalize_rampage,
    get_active_rampage, get_settings, record_activity_and_check_recharge, record_random_action,
    render_goose_gazette_markdown_with_expiry,
};
use wlm_discord_bot::db::networks::CreateNetworkInput;
use wlm_discord_bot::db::settings::UpdateGuildSettings;
use wlm_discord_bot::db::tomato::{
    DuelEscrowResult, MAX_HIT_STREAK_BONUS_COINS, TomatoPlayMode, TomatoStatField,
};
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_A: u64 = 910_000_000_000_000_001;
const GUILD_B: u64 = 910_000_000_000_000_002;
const BOT_UID: u64 = 910_000_000_000_000_099;
const GUILD_OWNER_UID: u64 = 910_000_000_000_000_100;
const ADMIN_UID: u64 = 910_000_000_000_000_101;

const USER_A: u64 = 910_000_000_000_000_201;
const USER_B: u64 = 910_000_000_000_000_202;
const USER_C: u64 = 910_000_000_000_000_203;
const USER_D: u64 = 910_000_000_000_000_204;
const BOT_TARGET_UID: u64 = 910_000_000_000_000_250;
const EXTERNAL_UID: u64 = 910_000_000_000_000_299;

const ROLE_BOT_TOP: u64 = 910_000_000_000_000_350;
const ROLE_MEMBER: u64 = 910_000_000_000_000_310;
const ROLE_SPLATTED_A: u64 = 910_000_000_000_000_320;
const ROLE_SPLATTED_B: u64 = 910_000_000_000_000_321;

const CH_PUBLIC: u64 = 910_000_000_000_000_501;
const CH_STAFF_PRIVATE: u64 = 910_000_000_000_000_502;
const CH_MEMBER_ONLY: u64 = 910_000_000_000_000_503;
const CH_WAITING_ROOM: u64 = 910_000_000_000_000_504;
const CH_MOD_LOG: u64 = 910_000_000_000_000_505;
const CH_FLAG_ALERT: u64 = 910_000_000_000_000_506;
const CH_XP_EXCLUDED: u64 = 910_000_000_000_000_507;
const CH_IN_XP_EXCLUDED_CAT: u64 = 910_000_000_000_000_508;
const CAT_XP_EXCLUDED: u64 = 910_000_000_000_000_601;

#[derive(Clone, Default)]
struct MockDiscordState {
    members: Arc<RwLock<HashMap<(u64, u64), Member>>>,
    roles_removed: Arc<RwLock<Vec<(u64, u64, u64)>>>,
    dm_attempts: Arc<RwLock<Vec<u64>>>,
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

fn make_member(guild_id: u64, user_id: u64, username: &str, is_bot: bool, roles: &[u64]) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut user_val = serde_json::to_value(&user).unwrap();
    user_val["bot"] = json!(is_bot);
    let user: User = serde_json::from_value(user_val).unwrap();
    let mut member = Member::default();
    member.guild_id = GuildId::new(guild_id);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(json!(role_ids)).unwrap();
    member
}

fn role_ow(role_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
    PermissionOverwrite {
        allow,
        deny,
        kind: PermissionOverwriteType::Role(RoleId::new(role_id)),
    }
}

fn make_channel(
    guild_id: u64,
    id: u64,
    name: &str,
    parent_id: Option<u64>,
    overwrites: Vec<PermissionOverwrite>,
) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(guild_id);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch.parent_id = parent_id.map(ChannelId::new);
    ch.permission_overwrites =
        serde_json::from_value(serde_json::to_value(overwrites).unwrap()).unwrap();
    ch
}

fn seed_guild_cache(
    cache: &Cache,
    guild_id: u64,
    roles: &[Role],
    members: &[Member],
    channels: &[GuildChannel],
) {
    let mut guild = Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.name = format!("Wave C Guild {guild_id}").parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);
    for r in roles {
        guild.roles.insert(r.clone());
    }
    for m in members {
        guild.members.insert(m.clone());
    }
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(channels).unwrap();
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);
}

fn new_cache_with_bot() -> Arc<Cache> {
    let cache = Arc::new(Cache::default());
    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-wave-c-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);
    cache
}

async fn attach_mock_discord(
    state: &AppState,
    cache: Arc<Cache>,
    rest_members: Vec<(u64, Member)>,
) -> (MockDiscordState, AbortOnDrop) {
    let mut member_map = HashMap::new();
    for (gid, m) in rest_members {
        member_map.insert((gid, m.user.id.get()), m);
    }
    let mock_state = MockDiscordState {
        members: Arc::new(RwLock::new(member_map)),
        roles_removed: Arc::new(RwLock::new(Vec::new())),
        dm_attempts: Arc::new(RwLock::new(Vec::new())),
    };

    let mock_app = Router::new()
        .route(
            "/api/v10/guilds/{gid}/members/{uid}",
            get(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((gid, uid)): AxumPath<(u64, u64)>| async move {
                    let map = ms.members.read().await;
                    match map.get(&(gid, uid)) {
                        Some(m) => (StatusCode::OK, Json(serde_json::to_value(m).unwrap())),
                        None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10007, "message": "Unknown Member" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/api/v10/guilds/{gid}/members/{uid}/roles/{rid}",
            delete(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((gid, uid, rid)): AxumPath<(u64, u64, u64)>| async move {
                    ms.roles_removed.write().await.push((gid, uid, rid));
                    StatusCode::NO_CONTENT
                },
            )
            .put(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/api/v10/users/@me/channels",
            post(
                |AxumState(ms): AxumState<MockDiscordState>, Json(body): Json<Value>| async move {
                    if let Some(uid) = body
                        .get("recipient_id")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        ms.dm_attempts.write().await.push(uid);
                    }
                    (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                    )
                },
            ),
        )
        .with_state(mock_state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    }));

    let token: serenity::Token = "Bot.wave-c-test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .client(client)
            .proxy(format!("http://{addr}"))
            .ratelimiter_disabled(true)
            .build(),
    );

    state
        .mark_bot_ready(
            "wlm-wave-c-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;

    (mock_state, server)
}

async fn make_state(guild_id: u64) -> AppState {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), guild_id.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-c-games-test-session-secret-0123456789abcdef".into(),
    );
    let config = AppConfig::from_map(&env);
    AppState::new(pool, config, vec![], CancellationToken::new())
}

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Value,
) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::COOKIE, cookie)
                .header("x-requested-with", "fetch")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 2 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

// =============================================================================
// [GAME-01] Goose Lively Chat Recharge Must Not Starve During Continuous Chat
// =============================================================================

#[tokio::test]
async fn game_01_goose_lively_chat_recharge_does_not_starve_during_continuous_chat() {
    let pool = test_pool().await;
    let mut settings = get_settings(&pool, GUILD_A).await.unwrap();
    settings.enabled = true;
    let t0 = Utc::now();

    let _rampage = create_rampage(
        &pool,
        GUILD_A,
        "Lord Percival the Unreasonable",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CH_PUBLIC),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();

    // 1. Cycle 1 at t0: 5 unique chatters trigger the first +10m recharge.
    for i in 1..=4u64 {
        assert!(
            !record_activity_and_check_recharge(&pool, GUILD_A, 700 + i, &settings, t0)
                .await
                .unwrap()
                .recharged
        );
    }
    let r1 = record_activity_and_check_recharge(&pool, GUILD_A, 705, &settings, t0)
        .await
        .unwrap();
    assert!(r1.recharged);
    assert_eq!(r1.added_minutes, 10);

    // 2. Continuous active chat every 6 minutes (t0+6m and t0+12m) advances `last_active_at`,
    //    must NOT double-recharge inside the 15m window, and must NOT slide the recharge window!
    for offset_mins in [6, 12] {
        let ts = t0 + Duration::minutes(offset_mins);
        for i in 1..=5u64 {
            assert!(
                !record_activity_and_check_recharge(&pool, GUILD_A, 700 + i, &settings, ts)
                    .await
                    .unwrap()
                    .recharged,
                "must not double-recharge within 15m window at +{offset_mins}m"
            );
        }
    }

    // 3. At t0+16m (only 4 minutes after their last message at t0+12m!), the fixed 15m window
    //    from t0 has elapsed -> the 5 continuous chatters MUST trigger a fresh +10m recharge!
    let t16 = t0 + Duration::minutes(16);
    for i in 1..=4u64 {
        assert!(
            !record_activity_and_check_recharge(&pool, GUILD_A, 700 + i, &settings, t16)
                .await
                .unwrap()
                .recharged
        );
    }
    let r2 = record_activity_and_check_recharge(&pool, GUILD_A, 705, &settings, t16)
        .await
        .unwrap();
    assert!(
        r2.recharged,
        "continuous chatters must trigger a fresh recharge once 15m elapses from recharge_window_started_at"
    );
    assert_eq!(r2.added_minutes, 10);

    // 4. Immediately after cycle 2 (t0+20m), they cannot recharge again until t0+31m.
    let t20 = t0 + Duration::minutes(20);
    for i in 1..=5u64 {
        assert!(
            !record_activity_and_check_recharge(&pool, GUILD_A, 700 + i, &settings, t20)
                .await
                .unwrap()
                .recharged
        );
    }
}

// =============================================================================
// [GAME-02] Goose Gazette & History Privacy / Opt-Out Redaction
// =============================================================================

#[tokio::test]
async fn game_02_goose_gazette_and_history_redact_gdpr_restricted_and_opted_out_users() {
    let state = make_state(GUILD_A).await;
    let pool = &state.pool;
    let scope_key = db::networks::guild_scope_key(GUILD_A);
    let mut settings = get_settings(pool, GUILD_A).await.unwrap();
    settings.enabled = true;
    let t0 = Utc::now();

    // Rampage unleashed by USER_A, USER_B splatted twice (Nemesis), USER_C feeds twice (Champion),
    // USER_B and USER_D also feed (Goose Crew = [USER_C, USER_B, USER_D]).
    let rampage = create_rampage(
        pool,
        GUILD_A,
        "Dame Agatha the Merciless",
        USER_A,
        GooseSpawnSource::TomatoThrow,
        Some(CH_PUBLIC),
        &settings,
        t0,
        0.5,
    )
    .await
    .unwrap();

    record_random_action(
        pool,
        GUILD_A,
        rampage.id,
        GooseRandomActionType::Splat,
        Some(USER_B),
        Some(CH_PUBLIC),
        json!({}),
        &settings,
        t0 + Duration::minutes(1),
        0.5,
    )
    .await
    .unwrap();
    record_random_action(
        pool,
        GUILD_A,
        rampage.id,
        GooseRandomActionType::Splat,
        Some(USER_B),
        Some(CH_PUBLIC),
        json!({}),
        &settings,
        t0 + Duration::minutes(2),
        0.5,
    )
    .await
    .unwrap();

    feed_goose(
        pool,
        GUILD_A,
        USER_C,
        Some(CH_PUBLIC),
        &settings,
        t0 + Duration::minutes(1),
    )
    .await
    .unwrap();
    feed_goose(
        pool,
        GUILD_A,
        USER_C,
        Some(CH_PUBLIC),
        &settings,
        t0 + Duration::minutes(10),
    )
    .await
    .unwrap();
    feed_goose(
        pool,
        GUILD_A,
        USER_B,
        Some(CH_PUBLIC),
        &settings,
        t0 + Duration::minutes(3),
    )
    .await
    .unwrap();
    feed_goose(
        pool,
        GUILD_A,
        USER_D,
        Some(CH_PUBLIC),
        &settings,
        t0 + Duration::minutes(4),
    )
    .await
    .unwrap();

    // Mid-rampage opt-outs:
    // - USER_A (summoner): GDPR `game_participation` restriction
    // - USER_B (Nemesis + Crew): Tomato `opted_out`
    // - USER_C (Champion + Crew): GDPR `game_participation` restriction
    // - USER_D (Crew): active Full player
    db::privacy::add_restriction(pool, &scope_key, USER_A, "game_participation", None)
        .await
        .unwrap();
    db::tomato::set_play_mode(pool, &scope_key, GUILD_A, USER_B, TomatoPlayMode::OptedOut)
        .await
        .unwrap();
    db::privacy::add_restriction(pool, &scope_key, USER_C, "game_participation", None)
        .await
        .unwrap();
    db::tomato::set_play_mode(pool, &scope_key, GUILD_A, USER_D, TomatoPlayMode::Full)
        .await
        .unwrap();

    // Shared helper used by both Gazette and `/goose history`
    assert!(is_goose_user_publicly_hidden(&state, GUILD_A, &scope_key, USER_A).await);
    assert!(is_goose_user_publicly_hidden(&state, GUILD_A, &scope_key, USER_B).await);
    assert!(is_goose_user_publicly_hidden(&state, GUILD_A, &scope_key, USER_C).await);
    assert!(!is_goose_user_publicly_hidden(&state, GUILD_A, &scope_key, USER_D).await);

    let (gazette, _) = finalize_rampage(pool, GUILD_A, "expired", t0 + Duration::hours(2))
        .await
        .unwrap();
    let redacted = redact_gazette_for_public(&state, &gazette).await;
    let md = render_goose_gazette_markdown_with_expiry(&redacted, 72);

    assert!(
        !md.contains(&format!("<@{USER_A}>")),
        "GDPR-restricted summoner must be redacted: {md}"
    );
    assert!(
        !md.contains(&format!("<@{USER_B}>")),
        "Tomato opted-out Nemesis/Crew must be redacted: {md}"
    );
    assert!(
        !md.contains(&format!("<@{USER_C}>")),
        "GDPR-restricted Champion/Crew must be redacted: {md}"
    );
    assert!(
        md.contains(&format!("<@{USER_D}>")),
        "Active crew member USER_D must still appear in The Goose Crew: {md}"
    );
    assert!(md.contains("*A private member* was splatted"));
    assert!(md.contains("*A private member* fed the goose"));
    assert!(md.contains("*Unleashed by a private member*"));
    assert_eq!(redacted.goose_crew_member_ids, vec![USER_D]);
}

// =============================================================================
// [GAME-03] & [CHAOS-05] Cross-Network / Offline Splatted Retry & Erasure Helper
// =============================================================================

#[tokio::test]
async fn game_03_and_chaos_05_offline_cross_network_splatted_retry_and_erasure_cleanup() {
    let state = make_state(GUILD_A).await;
    let pool = &state.pool;

    // Register two guilds in a shared Community Network with `share_tomato_economy = true`.
    db::guilds::upsert_guild(pool, GUILD_A, "Network Guild A", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(pool, GUILD_A).await.unwrap();
    db::guilds::upsert_guild(pool, GUILD_B, "Network Guild B", None, true)
        .await
        .unwrap();

    let net = db::networks::create_network(
        pool,
        &CreateNetworkInput {
            name: "Wave C Tomato Net".into(),
            slug: Some("wave-c-tomato-net".into()),
            description: String::new(),
            share_tomato_economy: true,
            share_privacy_preferences: false,
            share_givebutter_supporters: false,
        },
        Some(ADMIN_UID),
    )
    .await
    .unwrap();
    db::guilds::set_guild_network(pool, GUILD_A, Some(net.id), false)
        .await
        .unwrap();
    db::guilds::set_guild_network(pool, GUILD_B, Some(net.id), false)
        .await
        .unwrap();
    state.invalidate_all_guild_configs();

    let net_scope = db::networks::resolve_tomato_scope_key(pool, GUILD_A)
        .await
        .unwrap();
    assert_eq!(net_scope, format!("net:{}", net.id));

    // Mark USER_A actively splatted in BOTH Guild A and Guild B.
    let future_iso = (Utc::now() + Duration::minutes(30))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    assert!(
        db::tomato::mark_user_splatted(pool, &net_scope, GUILD_A, USER_A, &future_iso)
            .await
            .unwrap()
    );
    assert!(
        db::tomato::mark_user_splatted(pool, &net_scope, GUILD_B, USER_A, &future_iso)
            .await
            .unwrap()
    );

    // Bot is OFFLINE (`discord == None`). Admin in Guild A sets USER_A to `opted_out`.
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-game03-admin", ADMIN_UID, true, true, true)
            .await;
    db::sessions::upsert_session_guild_access(
        pool,
        &db::sessions::hash_session_token("sess-game03-admin"),
        GUILD_A,
        true,
        true,
        true,
        true,
    )
    .await
    .unwrap();
    let router = build_router(state.clone());

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/members/{USER_A}/tomato"),
        &admin_cookie,
        json!({
            "action": { "type": "set_play_mode", "mode": "opted_out" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    // Both Guild A AND Guild B MUST have retry-pending expired sentinels (no stranded role!)
    // and ZERO active splats.
    let now_iso = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    for gid in [GUILD_A, GUILD_B] {
        assert!(
            db::tomato::list_active_splatted_users(pool, gid, &now_iso)
                .await
                .unwrap()
                .is_empty(),
            "guild {gid} must have no active splat after opted_out"
        );
        assert!(
            db::tomato::list_expired_splatted_users(pool, gid, &now_iso)
                .await
                .unwrap()
                .contains(&USER_A),
            "guild {gid} must have retry sentinel queued while bot is offline"
        );
    }

    // Clear DB rows to simulate offline `SetSplatted { splatted: false }`
    db::tomato::clear_user_splatted(pool, GUILD_A, USER_A)
        .await
        .unwrap();
    db::tomato::clear_user_splatted(pool, GUILD_B, USER_A)
        .await
        .unwrap();

    let (st, body) = send_json(
        &router,
        Method::POST,
        &format!("/api/guilds/{GUILD_A}/members/{USER_A}/tomato"),
        &admin_cookie,
        json!({
            "action": { "type": "set_splatted", "splatted": false }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(
        db::tomato::list_expired_splatted_users(pool, GUILD_A, &now_iso)
            .await
            .unwrap()
            .contains(&USER_A),
        "offline SetSplatted(false) must queue retry sentinel for sweeper"
    );

    // [CHAOS-05] `clear_splatted_for_erased_guilds` removes Discord roles across guilds
    // WITHOUT writing any retry sentinel back into `tomato_splatted_states` for the erased user.
    db::tomato::clear_user_splatted(pool, GUILD_A, USER_A)
        .await
        .unwrap();
    db::settings::upsert_guild_settings(
        pool,
        GUILD_A,
        &UpdateGuildSettings {
            tomato_splatted_role_id: Some(ROLE_SPLATTED_A),
            tomato_splatted_role_enabled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    db::settings::upsert_guild_settings(
        pool,
        GUILD_B,
        &UpdateGuildSettings {
            tomato_splatted_role_id: Some(ROLE_SPLATTED_B),
            tomato_splatted_role_enabled: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_all_guild_configs();

    let cache = new_cache_with_bot();
    seed_guild_cache(
        &cache,
        GUILD_A,
        &[
            make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
            make_role(
                GUILD_A,
                ROLE_BOT_TOP,
                "BotTop",
                50,
                Permissions::ADMINISTRATOR,
            ),
            make_role(
                GUILD_A,
                ROLE_SPLATTED_A,
                "🍅 Splatted",
                10,
                Permissions::empty(),
            ),
        ],
        &[
            make_member(GUILD_A, BOT_UID, "bot", true, &[ROLE_BOT_TOP]),
            make_member(GUILD_A, USER_A, "alice", false, &[ROLE_SPLATTED_A]),
        ],
        &[],
    );
    seed_guild_cache(
        &cache,
        GUILD_B,
        &[
            make_role(GUILD_B, GUILD_B, "@everyone", 0, Permissions::VIEW_CHANNEL),
            make_role(
                GUILD_B,
                ROLE_BOT_TOP,
                "BotTop",
                50,
                Permissions::ADMINISTRATOR,
            ),
            make_role(
                GUILD_B,
                ROLE_SPLATTED_B,
                "🍅 Splatted",
                10,
                Permissions::empty(),
            ),
        ],
        &[
            make_member(GUILD_B, BOT_UID, "bot", true, &[ROLE_BOT_TOP]),
            make_member(GUILD_B, USER_A, "alice", false, &[ROLE_SPLATTED_B]),
        ],
        &[],
    );
    let (mock, _server) = attach_mock_discord(&state, cache, vec![]).await;

    clear_splatted_for_erased_guilds(&state, &[GUILD_A, GUILD_B, GUILD_A], USER_A).await;

    let removed = mock.roles_removed.read().await;
    assert_eq!(
        removed.len(),
        2,
        "must deduplicate guild_ids and strip both"
    );
    assert!(removed.contains(&(GUILD_A, USER_A, ROLE_SPLATTED_A)));
    assert!(removed.contains(&(GUILD_B, USER_A, ROLE_SPLATTED_B)));
    assert!(
        db::tomato::list_user_splatted_guilds(pool, USER_A)
            .await
            .unwrap()
            .is_empty(),
        "erased user must NOT have any tomato_splatted_states rows recreated"
    );
}

// =============================================================================
// [GAME-05] Public Community Channel Gate Blocks Private Staff/Mod/XP-Excluded
// =============================================================================

#[tokio::test]
async fn game_05_public_community_channel_blocks_private_staff_mod_and_xp_excluded_channels() {
    let state = make_state(GUILD_A).await;
    let pool = &state.pool;

    db::settings::upsert_guild_settings(
        pool,
        GUILD_A,
        &UpdateGuildSettings {
            approval_waiting_room_channel_id: Some(CH_WAITING_ROOM),
            approval_member_role_id: Some(ROLE_MEMBER),
            mod_log_channel_id: Some(CH_MOD_LOG),
            flag_alert_channel_id: Some(CH_FLAG_ALERT),
            xp_excluded_channel_ids: Some(vec![CH_XP_EXCLUDED.to_string()]),
            xp_excluded_category_ids: Some(vec![CAT_XP_EXCLUDED.to_string()]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(GUILD_A);
    let gcfg = state.guild_config(GUILD_A).await;

    let cache = new_cache_with_bot();
    let roles = vec![
        make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
        make_role(GUILD_A, ROLE_MEMBER, "Member", 5, Permissions::empty()),
        make_role(
            GUILD_A,
            ROLE_BOT_TOP,
            "BotTop",
            50,
            Permissions::ADMINISTRATOR,
        ),
    ];
    let members = vec![make_member(GUILD_A, BOT_UID, "bot", true, &[ROLE_BOT_TOP])];
    let channels = vec![
        make_channel(GUILD_A, CH_PUBLIC, "general", None, vec![]),
        make_channel(
            GUILD_A,
            CH_STAFF_PRIVATE,
            "staff-chat",
            None,
            vec![role_ow(
                GUILD_A,
                Permissions::empty(),
                Permissions::VIEW_CHANNEL,
            )],
        ),
        make_channel(
            GUILD_A,
            CH_MEMBER_ONLY,
            "members-lounge",
            None,
            vec![
                role_ow(GUILD_A, Permissions::empty(), Permissions::VIEW_CHANNEL),
                role_ow(ROLE_MEMBER, Permissions::VIEW_CHANNEL, Permissions::empty()),
            ],
        ),
        make_channel(GUILD_A, CH_WAITING_ROOM, "waiting-room", None, vec![]),
        make_channel(GUILD_A, CH_MOD_LOG, "mod-log", None, vec![]),
        make_channel(GUILD_A, CH_FLAG_ALERT, "flag-alerts", None, vec![]),
        make_channel(GUILD_A, CH_XP_EXCLUDED, "bot-spam", None, vec![]),
        make_channel(
            GUILD_A,
            CH_IN_XP_EXCLUDED_CAT,
            "excluded-cat-ch",
            Some(CAT_XP_EXCLUDED),
            vec![],
        ),
    ];
    seed_guild_cache(&cache, GUILD_A, &roles, &members, &channels);

    // Public & approved-member community channels pass
    assert!(is_public_community_channel(
        &cache, &gcfg, GUILD_A, CH_PUBLIC
    ));
    assert!(is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_MEMBER_ONLY
    ));

    // Private staff, waiting-room, mod-log, flag-alerts, and XP-excluded channels/categories fail
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_STAFF_PRIVATE
    ));
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_WAITING_ROOM
    ));
    assert!(!is_public_community_channel(
        &cache, &gcfg, GUILD_A, CH_MOD_LOG
    ));
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_FLAG_ALERT
    ));
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_XP_EXCLUDED
    ));
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        CH_IN_XP_EXCLUDED_CAT
    ));
    // Uncached channel fails closed
    assert!(!is_public_community_channel(
        &cache,
        &gcfg,
        GUILD_A,
        999_999_999
    ));

    // Direct pure helpers
    assert!(!channel_is_publicly_viewable(
        Permissions::VIEW_CHANNEL,
        Some((Permissions::empty(), Permissions::VIEW_CHANNEL)),
        Some(Permissions::empty()),
        None,
    ));
    assert!(is_channel_excluded_from_community_games(
        &gcfg,
        CH_PUBLIC,
        None,
        Some(CAT_XP_EXCLUDED),
    ));
}

// =============================================================================
// [GAME-06] Hit-Streak Coin Payouts Capped Strictly Below Shop Replacement Cost
// =============================================================================

#[tokio::test]
async fn game_06_tomato_hit_streak_payout_capped_below_shop_replacement_cost() {
    let pool = test_pool().await;
    let scope = db::networks::guild_scope_key(GUILD_A);

    let mut observed = Vec::new();
    for _ in 1..=10 {
        let res = db::tomato::record_throw_hit(&pool, &scope, USER_A, USER_B, 15, true)
            .await
            .unwrap();
        observed.push((
            res.hit_streak,
            res.streak_bonus_coins,
            res.total_coins_earned,
        ));
    }

    assert_eq!(observed[0], (1, 0, 15));
    assert_eq!(observed[1], (2, 0, 15));
    assert_eq!(observed[2], (3, 5, 20));
    assert_eq!(observed[3], (4, 10, 25));
    assert_eq!(observed[4], (5, MAX_HIT_STREAK_BONUS_COINS, 30));
    assert_eq!(observed[6], (7, MAX_HIT_STREAK_BONUS_COINS, 30));
    assert_eq!(observed[9], (10, MAX_HIT_STREAK_BONUS_COINS, 30));
    assert!(
        observed.iter().all(|&(_, _, total)| total < 40),
        "Regular Tomato hit payout must remain strictly below 40c shop unit cost"
    );
}

// =============================================================================
// [GAME-07] Shared-Network Scope Bucket Unifies Cooldowns & Locks Collision-Free
// =============================================================================

#[test]
fn game_07_shared_network_scope_bucket_unifies_linked_guilds_without_collision() {
    let bucket_a = tomato_runtime_scope_bucket_from_key("net:7", GUILD_A);
    let bucket_b = tomato_runtime_scope_bucket_from_key("net:7", GUILD_B);
    assert_eq!(
        bucket_a, bucket_b,
        "linked guilds sharing net:7 must share one bucket"
    );

    let standalone_small = tomato_runtime_scope_bucket_from_key("guild:7", 7);
    assert_ne!(
        bucket_a, standalone_small,
        "network bucket net:7 must never collide with standalone guild_id 7"
    );

    let standalone_a = tomato_runtime_scope_bucket_from_key(&format!("guild:{GUILD_A}"), GUILD_A);
    let standalone_b = tomato_runtime_scope_bucket_from_key(&format!("guild:{GUILD_B}"), GUILD_B);
    assert_ne!(standalone_a, standalone_b);
    assert_eq!(standalone_a, GUILD_A);
    assert_eq!(standalone_b, GUILD_B);
}

// =============================================================================
// [GAME-08 / CHAOS-13] Departed, Banned & Bot Users Filtered From Goose Targets
// =============================================================================

#[test]
fn game_08_filter_cached_guild_members_excludes_departed_banned_and_bots() {
    let cache = new_cache_with_bot();
    seed_guild_cache(
        &cache,
        GUILD_A,
        &[make_role(
            GUILD_A,
            GUILD_A,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL,
        )],
        &[
            make_member(GUILD_A, USER_A, "active_human", false, &[]),
            make_member(GUILD_A, BOT_TARGET_UID, "helper_bot", true, &[]),
        ],
        &[],
    );

    let filtered =
        filter_cached_guild_members(&cache, GUILD_A, &[USER_A, USER_B, BOT_TARGET_UID, USER_C]);
    assert_eq!(filtered, vec![USER_A]);

    // Uncached guild fails closed
    assert!(filter_cached_guild_members(&cache, GUILD_B, &[USER_A]).is_empty());
}

// =============================================================================
// [CHAOS-08 / GAME-09] Persisted Tomato Duel Escrows, Crash Recovery & GDPR
// =============================================================================

#[tokio::test]
async fn chaos_08_game_09_persisted_duel_escrows_recover_on_startup_and_honor_gdpr_erasure() {
    let pool = test_pool().await;
    let scope = db::networks::guild_scope_key(GUILD_A);

    db::tomato::increment_stat(&pool, &scope, USER_A, TomatoStatField::Coins, 500)
        .await
        .unwrap();
    db::tomato::increment_stat(&pool, &scope, USER_B, TomatoStatField::Coins, 500)
        .await
        .unwrap();

    // 1. Persisted escrow deducts from both and creates an `'active'` row in `tomato_duel_escrows`.
    let DuelEscrowResult::Escrowed(Some(eid1)) =
        db::tomato::escrow_duel_wager_persisted(&pool, &scope, GUILD_A, USER_A, USER_B, 200)
            .await
            .unwrap()
    else {
        panic!("expected persisted duel escrow");
    };
    assert_eq!(
        db::tomato::get_stats(&pool, &scope, USER_A)
            .await
            .unwrap()
            .unwrap()
            .coins,
        300
    );
    assert_eq!(
        db::tomato::get_stats(&pool, &scope, USER_B)
            .await
            .unwrap()
            .unwrap()
            .coins,
        300
    );

    // Fresh escrow (< 60s old) is NOT refunded by stale sweeper yet.
    assert_eq!(
        db::tomato::refund_stale_duel_escrows(&pool, Utc::now(), 60)
            .await
            .unwrap(),
        0
    );

    // Simulate unclean crash: backdate `created_at` > 60s ago -> startup sweep refunds both!
    sqlx::query(
        "UPDATE tomato_duel_escrows SET created_at = NOW() - INTERVAL '120 seconds' WHERE id = $1",
    )
    .bind(eid1)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        db::tomato::refund_stale_duel_escrows(&pool, Utc::now(), 60)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        db::tomato::get_stats(&pool, &scope, USER_A)
            .await
            .unwrap()
            .unwrap()
            .coins,
        500
    );
    assert_eq!(
        db::tomato::get_stats(&pool, &scope, USER_B)
            .await
            .unwrap()
            .unwrap()
            .coins,
        500
    );
    // Idempotent: second refund is a no-op (never double-credits).
    assert!(!db::tomato::refund_duel_escrow(&pool, eid1).await.unwrap());

    // 2. Normal settlement transitions `'active' -> 'settled'` and credits 2x pot once.
    let DuelEscrowResult::Escrowed(Some(eid2)) =
        db::tomato::escrow_duel_wager_persisted(&pool, &scope, GUILD_A, USER_A, USER_B, 150)
            .await
            .unwrap()
    else {
        panic!("expected second persisted escrow");
    };
    let settled = db::tomato::settle_duel_escrow(&pool, Some(eid2), &scope, USER_A, USER_B, 150)
        .await
        .unwrap()
        .expect("settlement should succeed");
    assert_eq!(settled.paid_amount, 150);
    assert_eq!(settled.winner_balance, 650);
    assert!(
        db::tomato::settle_duel_escrow(&pool, Some(eid2), &scope, USER_A, USER_B, 150)
            .await
            .unwrap()
            .is_none(),
        "repeat settlement of already-settled escrow must be a no-op"
    );

    // 3. Mid-duel GDPR erasure deletes `tomato_duel_escrows`, `tomato_splatted_states` (capturing
    //    `splatted_guilds` for post-commit role removal), and erased user's `tomato_stats`:
    //    settling or refunding afterward MUST NOT resurrect `tomato_stats`!
    let survivor_balance = db::tomato::get_stats(&pool, &scope, USER_A)
        .await
        .unwrap()
        .unwrap()
        .coins;
    let DuelEscrowResult::Escrowed(Some(eid3)) =
        db::tomato::escrow_duel_wager_persisted(&pool, &scope, GUILD_A, USER_A, USER_B, 100)
            .await
            .unwrap()
    else {
        panic!("expected third persisted escrow");
    };
    let future_iso = (Utc::now() + Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    assert!(
        db::tomato::mark_user_splatted(&pool, &scope, GUILD_A, USER_B, &future_iso)
            .await
            .unwrap()
    );

    let privacy_scope = db::privacy::PrivacyScope::for_guild(&pool, GUILD_A)
        .await
        .unwrap();
    let preview = db::privacy::preview_member_erasure_scoped(&pool, USER_B, &privacy_scope)
        .await
        .unwrap();
    let preview_escrow_rows = preview
        .steps
        .iter()
        .find(|s| s.category == "tomato_duel_escrows")
        .map(|s| s.row_count)
        .unwrap_or(0);
    assert!(
        preview_escrow_rows >= 3,
        "preview must count USER_B's duel escrow rows (eid1/eid2/eid3), got {preview_escrow_rows}"
    );

    let erasure_outcome = db::privacy::execute_member_erasure_scoped_with_options(
        &pool,
        USER_B,
        &privacy_scope,
        db::privacy::ErasureExecutionOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        erasure_outcome.splatted_guilds,
        vec![GUILD_A],
        "erasure must capture affected splatted guilds before deleting tomato_splatted_states"
    );
    let exec_escrow_rows = erasure_outcome
        .summary
        .steps
        .iter()
        .find(|s| s.category == "tomato_duel_escrows")
        .map(|s| s.row_count)
        .unwrap_or(0);
    assert_eq!(
        exec_escrow_rows, preview_escrow_rows,
        "execute must delete the exact previewed tomato_duel_escrows count"
    );

    assert!(
        db::tomato::settle_duel_escrow(&pool, Some(eid3), &scope, USER_B, USER_A, 100)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!db::tomato::refund_duel_escrow(&pool, eid3).await.unwrap());
    assert_eq!(
        db::tomato::get_stats(&pool, &scope, USER_A)
            .await
            .unwrap()
            .unwrap()
            .coins,
        survivor_balance,
        "The other player must get their stake back exactly once"
    );
    assert!(
        db::tomato::get_stats(&pool, &scope, USER_B)
            .await
            .unwrap()
            .is_none(),
        "GDPR-erased tomato_stats row must NOT be resurrected when escrow was deleted"
    );
}

// =============================================================================
// [GAME-10 / PRIV-10] Admin Tomato Enforces GDPR Restriction & Live Membership
// =============================================================================

#[tokio::test]
async fn game_10_admin_tomato_enforces_gdpr_restriction_and_live_membership() {
    let state = make_state(GUILD_A).await;
    let pool = &state.pool;
    let scope = db::networks::guild_scope_key(GUILD_A);
    let admin_cookie =
        create_signed_session_cookie(&state, "sess-game10-admin", ADMIN_UID, true, true, true)
            .await;
    let router = build_router(state.clone());

    // 1. Add GDPR `game_participation` restriction for USER_A.
    db::privacy::add_restriction(pool, &scope, USER_A, "game_participation", None)
        .await
        .unwrap();

    for non_clearing in [
        json!({ "action": { "type": "adjust_coins", "mode": "add", "amount": 50 } }),
        json!({ "action": { "type": "adjust_item", "item_name": "Regular Tomato", "mode": "add", "quantity": 1 } }),
        json!({ "action": { "type": "grant_lootboxes", "count": 1 } }),
        json!({ "action": { "type": "reset_daily" } }),
        json!({ "action": { "type": "set_play_mode", "mode": "full" } }),
        json!({ "action": { "type": "set_play_mode", "mode": "basil_only" } }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            &format!("/api/members/{USER_A}/tomato"),
            &admin_cookie,
            non_clearing,
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["code"], "game_participation_restricted");
    }

    // Clearing actions (`set_splatted: false`, `set_play_mode: opted_out`) remain permitted.
    for clearing in [
        json!({ "action": { "type": "set_splatted", "splatted": false } }),
        json!({ "action": { "type": "set_play_mode", "mode": "opted_out" } }),
    ] {
        let (st, body) = send_json(
            &router,
            Method::POST,
            &format!("/api/members/{USER_A}/tomato"),
            &admin_cookie,
            clearing,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{body}");
    }

    // 2. With live Discord handle connected, reject non-members (404) & bots (400) before mutating/DMing.
    let cache = new_cache_with_bot();
    seed_guild_cache(
        &cache,
        GUILD_A,
        &[
            make_role(GUILD_A, GUILD_A, "@everyone", 0, Permissions::VIEW_CHANNEL),
            make_role(
                GUILD_A,
                ROLE_BOT_TOP,
                "Admin",
                50,
                Permissions::ADMINISTRATOR,
            ),
        ],
        &[
            make_member(GUILD_A, BOT_UID, "bot", true, &[ROLE_BOT_TOP]),
            make_member(GUILD_A, ADMIN_UID, "admin", false, &[ROLE_BOT_TOP]),
        ],
        &[],
    );
    let rest_members = vec![
        (GUILD_A, make_member(GUILD_A, USER_D, "dan", false, &[])),
        (
            GUILD_A,
            make_member(GUILD_A, BOT_TARGET_UID, "uncached_bot", true, &[]),
        ),
    ];
    let (mock, _server) = attach_mock_discord(&state, cache, rest_members).await;

    // External non-member -> 404 NOT_FOUND, zero DB mutation, zero DM attempts.
    let (st_ext, body_ext) = send_json(
        &router,
        Method::POST,
        &format!("/api/members/{EXTERNAL_UID}/tomato"),
        &admin_cookie,
        json!({
            "action": { "type": "adjust_coins", "mode": "add", "amount": 100 },
            "dm_user": true
        }),
    )
    .await;
    assert_eq!(st_ext, StatusCode::NOT_FOUND, "{body_ext}");
    assert!(
        db::tomato::get_stats(pool, &scope, EXTERNAL_UID)
            .await
            .unwrap()
            .is_none()
    );
    assert!(mock.dm_attempts.read().await.is_empty());

    // Uncached bot verified via live REST -> 400 BAD_REQUEST.
    let (st_bot, body_bot) = send_json(
        &router,
        Method::POST,
        &format!("/api/members/{BOT_TARGET_UID}/tomato"),
        &admin_cookie,
        json!({
            "action": { "type": "adjust_coins", "mode": "add", "amount": 100 }
        }),
    )
    .await;
    assert_eq!(st_bot, StatusCode::BAD_REQUEST, "{body_bot}");

    // Live verified human member via REST fallback -> 200 OK.
    let (st_ok, body_ok) = send_json(
        &router,
        Method::POST,
        &format!("/api/members/{USER_D}/tomato"),
        &admin_cookie,
        json!({
            "action": { "type": "adjust_coins", "mode": "add", "amount": 75 }
        }),
    )
    .await;
    assert_eq!(st_ok, StatusCode::OK, "{body_ok}");
    assert_eq!(body_ok["tomato"]["coins"], 75);
}

// =============================================================================
// [GAME-11] Goose API Rejects Ghost Force-Spawns & Waiting-Room / Mod-Log Targets
// =============================================================================

#[tokio::test]
async fn game_11_goose_api_rejects_ghost_force_spawn_and_protected_channels() {
    let state = make_state(GUILD_A).await;
    let pool = &state.pool;

    db::settings::upsert_guild_settings(
        pool,
        GUILD_A,
        &UpdateGuildSettings {
            approval_waiting_room_channel_id: Some(CH_WAITING_ROOM),
            mod_log_channel_id: Some(CH_MOD_LOG),
            flag_alert_channel_id: Some(CH_FLAG_ALERT),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    state.invalidate_guild_config(GUILD_A);

    let admin_cookie =
        create_signed_session_cookie(&state, "sess-game11-admin", ADMIN_UID, true, true, true)
            .await;
    let router = build_router(state.clone());

    // 1. Enable Goose with NO default channel configured.
    let (st_en, body_en) = send_json(
        &router,
        Method::PUT,
        "/api/goose/settings",
        &admin_cookie,
        json!({ "enabled": true, "channel_id": null }),
    )
    .await;
    assert_eq!(st_en, StatusCode::OK, "{body_en}");

    // Force-spawn with no override AND no default channel MUST return 400 (no silent ghost rampage!).
    let (st_ghost, body_ghost) = send_json(
        &router,
        Method::POST,
        "/api/goose/force-spawn",
        &admin_cookie,
        json!({}),
    )
    .await;
    assert_eq!(st_ghost, StatusCode::BAD_REQUEST, "{body_ghost}");
    assert!(get_active_rampage(pool, GUILD_A).await.unwrap().is_none());

    // 2. Reject waiting-room, mod-log, and flag-alert channels on BOTH settings and force-spawn.
    let blocked_channels: HashSet<u64> =
        HashSet::from([CH_WAITING_ROOM, CH_MOD_LOG, CH_FLAG_ALERT]);
    for cid in blocked_channels {
        let (st_put, body_put) = send_json(
            &router,
            Method::PUT,
            "/api/goose/settings",
            &admin_cookie,
            json!({ "channel_id": cid.to_string() }),
        )
        .await;
        assert_eq!(
            st_put,
            StatusCode::BAD_REQUEST,
            "PUT /api/goose/settings must reject protected channel {cid}: {body_put}"
        );

        let (st_spawn, body_spawn) = send_json(
            &router,
            Method::POST,
            "/api/goose/force-spawn",
            &admin_cookie,
            json!({ "channel_id": cid.to_string() }),
        )
        .await;
        assert_eq!(
            st_spawn,
            StatusCode::BAD_REQUEST,
            "POST /api/goose/force-spawn must reject protected channel {cid}: {body_spawn}"
        );
    }
}
