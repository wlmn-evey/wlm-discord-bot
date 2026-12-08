mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State as AxumState};
use axum::http::{Method, Request, StatusCode, header};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use http_body_util::BodyExt;
use poise::serenity_prelude as serenity;
use serde_json::{Value, json};
use serenity::cache::Cache;
use serenity::http::HttpBuilder;
use serenity::model::channel::{ChannelType, GuildChannel, Message};
use serenity::model::event::{GuildCreateEvent, UserUpdateEvent};
use serenity::model::guild::{Guild, Member, Role};
use serenity::model::id::{ChannelId, GuildId, MessageId, RoleId, UserId};
use serenity::model::permissions::Permissions;
use serenity::model::user::User;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{
    AbortOnDrop, create_signed_member_session_cookie, create_signed_session_cookie, test_pool,
};
use wlm_discord_bot::api;
use wlm_discord_bot::bot::donations::reconcile::{
    CLAIM_REFRESH_MAX_PAGES, TRUNCATION_ALERT_COOLDOWN_HOURS, maybe_run_claim_freshness_sync,
    run_donation_reconciliation, should_notify_reconciliation_alert,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::db::warnings::FlagType;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_756_900;
const BOT_UID: u64 = 1_410_000_000_000_000_001;
const BOT_OWNER_UID: u64 = 1_410_000_000_000_000_002;
const GUILD_OWNER_UID: u64 = 1_410_000_000_000_000_003;
const LIVE_ADMIN_UID: u64 = 1_410_000_000_000_000_004;
const SECOND_ADMIN_UID: u64 = 1_410_000_000_000_000_005;
const MANAGE_GUILD_ONLY_UID: u64 = 1_410_000_000_000_000_006;
const SCOPED_ADMIN_UID: u64 = 1_410_000_000_000_000_007;
const DEMOTED_ADMIN_UID: u64 = 1_410_000_000_000_000_008;
const SENIOR_MOD_UID: u64 = 1_410_000_000_000_000_009;
const JUNIOR_MOD_UID: u64 = 1_410_000_000_000_000_010;
const REGULAR_MEMBER_UID: u64 = 1_410_000_000_000_000_011;
const DEPARTED_MOD_UID: u64 = 1_410_000_000_000_000_012;
const ERROR_MOD_UID: u64 = 1_410_000_000_000_000_013;
const CLAIM_MEMBER_1_UID: u64 = 1_410_000_000_000_000_021;
const CLAIM_MEMBER_2_UID: u64 = 1_410_000_000_000_000_022;
const CLAIM_MEMBER_3_UID: u64 = 1_410_000_000_000_000_023;
const CLAIM_MEMBER_4_UID: u64 = 1_410_000_000_000_000_024;

const ROLE_BOT_TOP: u64 = 1_510_000_000_000_000_050;
const ROLE_ADMIN: u64 = 1_510_000_000_000_000_040;
const ROLE_HIGH_TARGET: u64 = 1_510_000_000_000_000_035;
const ROLE_SCOPED_ADMIN: u64 = 1_510_000_000_000_000_030;
const ROLE_MANAGE_GUILD_ONLY: u64 = 1_510_000_000_000_000_028;
const ROLE_SENIOR_MOD: u64 = 1_510_000_000_000_000_025;
const ROLE_JUNIOR_MOD: u64 = 1_510_000_000_000_000_020;
const ROLE_LOW_COSMETIC: u64 = 1_510_000_000_000_000_010;
const ROLE_MEMBER: u64 = 1_510_000_000_000_000_005;

const CH_GENERAL: u64 = 1_610_000_000_000_000_001;
const CH_MOD_LOG: u64 = 1_610_000_000_000_000_002;

const HASH_SECRET: &str = "wave-a-donation-claim-hash-secret-0123456789abcdef";

#[derive(Clone)]
enum MockMemberResponse {
    Present(Box<Member>),
    NotFound,
    ServerError,
}

#[derive(Clone)]
struct MockDiscordState {
    roles: Vec<Role>,
    members: Arc<RwLock<HashMap<u64, MockMemberResponse>>>,
    patch_positions_hits: Arc<AtomicUsize>,
    member_fetch_hits: Arc<AtomicUsize>,
    channel_message_hits: Arc<AtomicUsize>,
    channels: HashMap<u64, GuildChannel>,
}

fn make_role(id: u64, name: &str, position: i16, permissions: Permissions) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(GUILD_ID);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    role
}

fn make_member(user_id: u64, username: &str, roles: &[u64]) -> Member {
    let mut user = User::default();
    user.id = UserId::new(user_id);
    user.name = username.parse().unwrap();
    let mut member = Member::default();
    member.guild_id = GuildId::new(GUILD_ID);
    member.user = user;
    let role_ids: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
    member.roles = serde_json::from_value(json!(role_ids)).unwrap();
    member
}

fn make_channel(id: u64, name: &str) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(GUILD_ID);
    ch.base.kind = ChannelType::Text;
    ch.base.name = name.parse().unwrap();
    ch
}

fn default_roles() -> Vec<Role> {
    vec![
        make_role(
            GUILD_ID,
            "@everyone",
            0,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        ),
        make_role(ROLE_MEMBER, "Member", 1, Permissions::empty()),
        make_role(ROLE_LOW_COSMETIC, "Starlight", 3, Permissions::empty()),
        make_role(
            ROLE_JUNIOR_MOD,
            "Junior Mod",
            10,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            ROLE_SENIOR_MOD,
            "Senior Mod",
            15,
            Permissions::MODERATE_MEMBERS,
        ),
        make_role(
            ROLE_MANAGE_GUILD_ONLY,
            "Config Manager",
            18,
            Permissions::MANAGE_GUILD,
        ),
        make_role(
            ROLE_SCOPED_ADMIN,
            "Scoped Admin",
            20,
            Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES | Permissions::SEND_MESSAGES,
        ),
        make_role(ROLE_HIGH_TARGET, "Council", 25, Permissions::empty()),
        make_role(ROLE_ADMIN, "Server Admin", 30, Permissions::ADMINISTRATOR),
        make_role(ROLE_BOT_TOP, "WLM Bot", 50, Permissions::ADMINISTRATOR),
    ]
}

fn default_cached_members() -> Vec<Member> {
    vec![
        make_member(BOT_UID, "wlm-test-bot", &[ROLE_BOT_TOP]),
        make_member(GUILD_OWNER_UID, "guild-owner", &[]),
        make_member(BOT_OWNER_UID, "bot-owner", &[]),
        make_member(LIVE_ADMIN_UID, "live-admin", &[ROLE_ADMIN]),
        make_member(SECOND_ADMIN_UID, "second-admin", &[ROLE_ADMIN]),
        make_member(
            MANAGE_GUILD_ONLY_UID,
            "manage-guild-only",
            &[ROLE_MANAGE_GUILD_ONLY],
        ),
        make_member(SCOPED_ADMIN_UID, "scoped-admin", &[ROLE_SCOPED_ADMIN]),
        // Intentionally still holds ROLE_SCOPED_ADMIN (with MANAGE_ROLES) in cache so tests can
        // verify live Discord REST demotion/404/500 enforcement on PUT /api/roles/positions!
        make_member(DEMOTED_ADMIN_UID, "demoted-admin", &[ROLE_SCOPED_ADMIN]),
        make_member(SENIOR_MOD_UID, "senior-mod", &[ROLE_SENIOR_MOD]),
        make_member(JUNIOR_MOD_UID, "junior-mod", &[ROLE_JUNIOR_MOD]),
        make_member(REGULAR_MEMBER_UID, "regular-member", &[ROLE_MEMBER]),
        make_member(CLAIM_MEMBER_1_UID, "claim-member-1", &[ROLE_MEMBER]),
        make_member(CLAIM_MEMBER_2_UID, "claim-member-2", &[ROLE_MEMBER]),
        make_member(CLAIM_MEMBER_3_UID, "claim-member-3", &[ROLE_MEMBER]),
        make_member(CLAIM_MEMBER_4_UID, "claim-member-4", &[ROLE_MEMBER]),
    ]
}

async fn attach_mock_discord_rest_and_cache(
    state: &AppState,
    populate_guild_cache: bool,
) -> (MockDiscordState, AbortOnDrop) {
    let roles = default_roles();
    let cached_members = default_cached_members();

    let mut live_member_map: HashMap<u64, MockMemberResponse> = cached_members
        .iter()
        .map(|m| {
            (
                m.user.id.get(),
                MockMemberResponse::Present(Box::new(m.clone())),
            )
        })
        .collect();
    // Live REST says DEMOTED_ADMIN_UID was stripped of MANAGE_ROLES (now MANAGE_GUILD only).
    live_member_map.insert(
        DEMOTED_ADMIN_UID,
        MockMemberResponse::Present(Box::new(make_member(
            DEMOTED_ADMIN_UID,
            "demoted-admin",
            &[ROLE_MANAGE_GUILD_ONLY],
        ))),
    );
    live_member_map.insert(DEPARTED_MOD_UID, MockMemberResponse::NotFound);
    live_member_map.insert(ERROR_MOD_UID, MockMemberResponse::ServerError);

    let ch_general = make_channel(CH_GENERAL, "general");
    let ch_mod_log = make_channel(CH_MOD_LOG, "mod-log");
    let mut channels = HashMap::new();
    channels.insert(CH_GENERAL, ch_general.clone());
    channels.insert(CH_MOD_LOG, ch_mod_log.clone());

    let mock_state = MockDiscordState {
        roles: roles.clone(),
        members: Arc::new(RwLock::new(live_member_map)),
        patch_positions_hits: Arc::new(AtomicUsize::new(0)),
        member_fetch_hits: Arc::new(AtomicUsize::new(0)),
        channel_message_hits: Arc::new(AtomicUsize::new(0)),
        channels,
    };

    let mock_app = Router::new()
        .route(
            "/api/v10/guilds/{gid}/roles",
            get(|AxumState(ms): AxumState<MockDiscordState>| async move {
                (StatusCode::OK, Json(serde_json::to_value(&ms.roles).unwrap()))
            })
            .patch(|AxumState(ms): AxumState<MockDiscordState>| async move {
                ms.patch_positions_hits.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, Json(serde_json::to_value(&ms.roles).unwrap()))
            }),
        )
        .route(
            "/api/v10/guilds/{gid}/members/{uid}",
            get(
                |AxumState(ms): AxumState<MockDiscordState>,
                 AxumPath((_gid, uid)): AxumPath<(u64, u64)>| async move {
                    ms.member_fetch_hits.fetch_add(1, Ordering::SeqCst);
                    let map = ms.members.read().await;
                    match map.get(&uid) {
                        Some(MockMemberResponse::Present(member)) => (
                            StatusCode::OK,
                            Json(serde_json::to_value(member.as_ref()).unwrap()),
                        ),
                        Some(MockMemberResponse::NotFound) | None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10007, "message": "Unknown Member" })),
                        ),
                        Some(MockMemberResponse::ServerError) => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "message": "Discord transient error" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/api/v10/channels/{cid}",
            get(
                |AxumState(ms): AxumState<MockDiscordState>, AxumPath(cid): AxumPath<u64>| async move {
                    match ms.channels.get(&cid) {
                        Some(ch) => (StatusCode::OK, Json(serde_json::to_value(ch).unwrap())),
                        None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10003, "message": "Unknown Channel" })),
                        ),
                    }
                },
            ),
        )
        .route(
            "/api/v10/channels/{cid}/messages",
            post(
                |AxumState(ms): AxumState<MockDiscordState>, AxumPath(cid): AxumPath<u64>| async move {
                    ms.channel_message_hits.fetch_add(1, Ordering::SeqCst);
                    let mut msg = Message::default();
                    msg.id = MessageId::new(1_710_000_000_000_000_001);
                    msg.channel_id = ChannelId::new(cid).into();
                    (StatusCode::OK, Json(serde_json::to_value(&msg).unwrap()))
                },
            ),
        )
        .route(
            "/api/v10/channels/{cid}/messages/{mid}",
            patch(
                |AxumPath((cid, mid)): AxumPath<(u64, u64)>| async move {
                    let mut msg = Message::default();
                    msg.id = MessageId::new(mid);
                    msg.channel_id = ChannelId::new(cid).into();
                    (StatusCode::OK, Json(serde_json::to_value(&msg).unwrap()))
                },
            ),
        )
        .with_state(mock_state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    }));

    let token: serenity::Token = "Bot.test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .client(client)
            .proxy(format!("http://{addr}"))
            .ratelimiter_disabled(true)
            .build(),
    );
    let cache = Arc::new(Cache::default());

    let mut current_user_ev: UserUpdateEvent = serde_json::from_value(json!({
        "id": BOT_UID.to_string(),
        "username": "wlm-test-bot",
        "discriminator": "0",
        "bot": true
    }))
    .unwrap();
    cache.update(&mut current_user_ev);

    if populate_guild_cache {
        let mut guild = Guild::default();
        guild.id = GuildId::new(GUILD_ID);
        guild.name = "Wave A Security Guild".parse().unwrap();
        guild.owner_id = UserId::new(GUILD_OWNER_UID);
        for r in roles {
            guild.roles.insert(r);
        }
        for m in cached_members {
            guild.members.insert(m);
        }
        let channels_vec = vec![ch_general, ch_mod_log];
        let mut guild_val = serde_json::to_value(&guild).unwrap();
        guild_val["channels"] = serde_json::to_value(&channels_vec).unwrap();
        guild_val["guild_scheduled_events"] = json!([]);
        let _verified: Guild = serde_json::from_value(guild_val.clone()).unwrap();
        let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
        cache.update(&mut guild_ev);
        assert!(cache.guild(GuildId::new(GUILD_ID)).is_some());
    }

    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;

    (mock_state, server)
}

fn build_state(
    pool: sqlx::PgPool,
    with_bot_token: bool,
    local_bypass: bool,
    extra: HashMap<String, String>,
) -> AppState {
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-a-security-test-secret-with-more-than-32-characters-abcdef".into(),
    );
    env.insert(
        "FLAG_MODERATOR_ROLE_IDS".into(),
        format!("{ROLE_JUNIOR_MOD},{ROLE_SENIOR_MOD}"),
    );
    env.insert("APPROVAL_MEMBER_ROLE_ID".into(), ROLE_MEMBER.to_string());
    env.insert("DONATION_CLAIM_HASH_SECRET".into(), HASH_SECRET.into());
    if with_bot_token {
        env.insert(
            "DISCORD_BOT_TOKEN".into(),
            "Bot.test-token.placeholder".into(),
        );
    }
    if local_bypass {
        env.insert("API_BIND_ADDR".into(), "127.0.0.1:8080".into());
        env.insert(
            "DASHBOARD_ALLOW_UNAUTHENTICATED_LOCAL".into(),
            "true".into(),
        );
    }
    env.extend(extra);
    let mut state = AppState::new(
        pool,
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );
    state.http_client = reqwest::Client::builder().no_proxy().build().unwrap();
    state
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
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
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn sec01_role_positions_and_matrix_enforce_live_manage_roles_rbac() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false, HashMap::new());
    let (mock_discord, _discord_server) = attach_mock_discord_rest_and_cache(&state, true).await;
    let router = api::build_router(state.clone());

    let mg_only_cookie = create_signed_session_cookie(
        &state,
        "wa-sec01-mgonly",
        MANAGE_GUILD_ONLY_UID,
        true,
        true,
        true,
    )
    .await;
    let demoted_cookie = create_signed_session_cookie(
        &state,
        "wa-sec01-demoted",
        DEMOTED_ADMIN_UID,
        true,
        true,
        true,
    )
    .await;
    let scoped_cookie = create_signed_session_cookie(
        &state,
        "wa-sec01-scoped",
        SCOPED_ADMIN_UID,
        true,
        true,
        true,
    )
    .await;
    let live_admin_cookie =
        create_signed_session_cookie(&state, "wa-sec01-admin", LIVE_ADMIN_UID, true, true, true)
            .await;
    let guild_owner_cookie =
        create_signed_session_cookie(&state, "wa-sec01-gowner", GUILD_OWNER_UID, true, true, true)
            .await;
    let bot_owner_cookie =
        create_signed_session_cookie(&state, "wa-sec01-bowner", BOT_OWNER_UID, true, true, true)
            .await;

    // 1. GET /api/roles/matrix exposes accurate `reorder_blocked_reason` and `can_reorder: false`
    //    for a MANAGE_GUILD-only admin without MANAGE_ROLES.
    let (st_mat, mat_mg) = send_req(
        &router,
        Method::GET,
        "/api/roles/matrix",
        Some(&mg_only_cookie),
        None,
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);
    assert_eq!(mat_mg["actor_can_edit"], true);
    assert_eq!(mat_mg["actor_can_manage_roles"], false);
    let low_role_id = ROLE_LOW_COSMETIC.to_string();
    let low_role_mg = mat_mg["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"].as_str() == Some(low_role_id.as_str()))
        .expect("ROLE_LOW_COSMETIC must appear in matrix");
    assert_eq!(low_role_mg["can_reorder"], false);
    assert!(
        low_role_mg["reorder_blocked_reason"]
            .as_str()
            .unwrap_or("")
            .contains("Manage Roles or Administrator"),
        "unexpected reorder_blocked_reason: {low_role_mg}"
    );

    // Scoped admin WITH MANAGE_ROLES sees lower role reorderable, higher role blocked.
    let (st_mat_scoped, mat_scoped) = send_req(
        &router,
        Method::GET,
        "/api/roles/matrix",
        Some(&scoped_cookie),
        None,
    )
    .await;
    assert_eq!(st_mat_scoped, StatusCode::OK);
    assert_eq!(mat_scoped["actor_can_manage_roles"], true);
    let low_role_scoped = mat_scoped["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"].as_str() == Some(low_role_id.as_str()))
        .unwrap();
    assert_eq!(low_role_scoped["can_reorder"], true);
    assert!(low_role_scoped["reorder_blocked_reason"].is_null());

    let reorder_low = json!({
        "positions": [{ "id": ROLE_LOW_COSMETIC.to_string(), "position": 2 }]
    });

    // 2. MANAGE_GUILD-only admin (no MANAGE_ROLES) MUST be rejected with 403 Forbidden (0 PATCHes).
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&mg_only_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 0);

    // 3. Stale-cache demotion: DEMOTED_ADMIN_UID still has MANAGE_ROLES in Serenity cache,
    //    but live Discord REST member lookup returns MANAGE_GUILD-only -> rejected with 403!
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&demoted_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 0);

    // 4. Live REST 404 (actor kicked/left guild while still cached) -> fail closed with 403!
    mock_discord
        .members
        .write()
        .await
        .insert(DEMOTED_ADMIN_UID, MockMemberResponse::NotFound);
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&demoted_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 0);

    // 5. Live REST 500 (Discord transient failure) -> fail closed with 503 (never cache fallback!).
    mock_discord
        .members
        .write()
        .await
        .insert(DEMOTED_ADMIN_UID, MockMemberResponse::ServerError);
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&demoted_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 0);

    // 6. Scoped admin WITH live MANAGE_ROLES succeeds on lower role (200 OK),
    //    but still cannot move a role at/above their own top rank (400).
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&scoped_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 1);

    let (st_high, _) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&scoped_cookie),
        Some(json!({
            "positions": [{ "id": ROLE_HIGH_TARGET.to_string(), "position": 24 }]
        })),
    )
    .await;
    assert_eq!(st_high, StatusCode::BAD_REQUEST);
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 1);

    // 7. Live Discord ADMINISTRATOR succeeds on lower role (200 OK).
    let (st, resp) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&live_admin_cookie),
        Some(reorder_low.clone()),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "resp={resp}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 2);

    // 8. Guild Owner and Bot Owner succeed even on high roles below the bot (unrestricted).
    let reorder_high = json!({
        "positions": [{ "id": ROLE_HIGH_TARGET.to_string(), "position": 24 }]
    });
    let (st_go, resp_go) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&guild_owner_cookie),
        Some(reorder_high.clone()),
    )
    .await;
    assert_eq!(st_go, StatusCode::OK, "resp={resp_go}");
    let (st_bo, resp_bo) = send_req(
        &router,
        Method::PUT,
        "/api/roles/positions",
        Some(&bot_owner_cookie),
        Some(reorder_high.clone()),
    )
    .await;
    assert_eq!(st_bo, StatusCode::OK, "resp={resp_bo}");
    assert_eq!(mock_discord.patch_positions_hits.load(Ordering::SeqCst), 4);

    // 9. Local unauthenticated dev bypass succeeds cleanly without a Discord member lookup.
    let local_state = build_state(pool.clone(), true, true, HashMap::new());
    let (local_mock, _local_srv) = attach_mock_discord_rest_and_cache(&local_state, true).await;
    let local_router = api::build_router(local_state);
    let (st_local, resp_local) = send_req(
        &local_router,
        Method::PUT,
        "/api/roles/positions",
        None,
        Some(reorder_high),
    )
    .await;
    assert_eq!(st_local, StatusCode::OK, "resp={resp_local}");
    assert_eq!(local_mock.patch_positions_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn mod01_web_flag_mutations_enforce_hierarchy_issuing_mod_and_offline_fail_closed() {
    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false, HashMap::new());
    let router = api::build_router(state.clone());

    let bot_owner_cookie =
        create_signed_session_cookie(&state, "wa-mod01-bowner", BOT_OWNER_UID, true, true, true)
            .await;
    let guild_owner_cookie =
        create_signed_session_cookie(&state, "wa-mod01-gowner", GUILD_OWNER_UID, true, true, true)
            .await;
    let live_admin_cookie =
        create_signed_session_cookie(&state, "wa-mod01-admin", LIVE_ADMIN_UID, true, true, true)
            .await;
    let mg_only_cookie = create_signed_session_cookie(
        &state,
        "wa-mod01-mgonly",
        MANAGE_GUILD_ONLY_UID,
        true,
        true,
        true,
    )
    .await;
    let senior_cookie =
        create_signed_session_cookie(&state, "wa-mod01-smod", SENIOR_MOD_UID, false, true, false)
            .await;
    let junior_cookie =
        create_signed_session_cookie(&state, "wa-mod01-jmod", JUNIOR_MOD_UID, false, true, false)
            .await;

    // Helper to seed an active personal warning.
    let seed_warn = |target: u64, issuer: u64, reason: &'static str| {
        let pool = pool.clone();
        async move {
            db::warnings::add_user_warning(
                &pool,
                GUILD_ID,
                target,
                None,
                issuer,
                reason,
                FlagType::Yellow,
            )
            .await
            .unwrap()
        }
    };

    // -----------------------------------------------------------------------
    // Part A: Bot OFFLINE with DISCORD_BOT_TOKEN set -> fail closed (503) for
    // non-owners across resolve, reopen, and delete; Bot Owner & local bypass OK.
    // -----------------------------------------------------------------------
    let offline_warn = seed_warn(REGULAR_MEMBER_UID, JUNIOR_MOD_UID, "Offline check").await;
    let offline_self_warn = seed_warn(JUNIOR_MOD_UID, SENIOR_MOD_UID, "Offline self check").await;

    // Self-warning offline -> 403 self_warning_forbidden.
    let (st, body) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_self_warn}/resolve"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "body={body}");
    assert_eq!(body["code"], "self_warning_forbidden");

    // Non-owner mod AND non-owner admin offline -> 503 bot_offline across resolve/reopen/delete.
    for cookie in [&junior_cookie, &live_admin_cookie] {
        let (st_res, _) = send_req(
            &router,
            Method::POST,
            &format!("/api/flags/{offline_warn}/resolve"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_res, StatusCode::SERVICE_UNAVAILABLE);

        let (st_del, _) = send_req(
            &router,
            Method::DELETE,
            &format!("/api/flags/{offline_warn}"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::SERVICE_UNAVAILABLE);
    }

    // Bot Owner succeeds offline across resolve -> reopen -> delete.
    let (st, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_warn}/resolve"),
        Some(&bot_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Non-owner trying to reopen while offline -> 503.
    let (st_reopen_off, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_warn}/reopen"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_reopen_off, StatusCode::SERVICE_UNAVAILABLE);

    let (st, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_warn}/reopen"),
        Some(&bot_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{offline_warn}"),
        Some(&bot_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Channel flags (`user_id == None`) offline:
    // - Resolve and reopen need NO Discord role-hierarchy check -> 200 OK even when bot is offline.
    // - Deleting another mod's channel flag needs hierarchy check -> 503 bot_offline.
    // - Deleting a bot-owner-issued channel flag -> 403 hierarchy_forbidden.
    // - Deleting your own channel flag needs NO hierarchy check -> 200 OK.
    let offline_ch_senior = db::warnings::add_channel_warning(
        &pool,
        GUILD_ID,
        CH_GENERAL,
        SENIOR_MOD_UID,
        "Offline channel flag by senior mod",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let offline_ch_owner = db::warnings::add_channel_warning(
        &pool,
        GUILD_ID,
        CH_GENERAL,
        BOT_OWNER_UID,
        "Offline channel flag by bot owner",
        FlagType::Yellow,
    )
    .await
    .unwrap();
    let offline_ch_own = db::warnings::add_channel_warning(
        &pool,
        GUILD_ID,
        CH_GENERAL,
        JUNIOR_MOD_UID,
        "Offline channel flag by junior mod",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    let (st_ch_res, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_ch_senior}/resolve"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_ch_res, StatusCode::OK);

    let (st_ch_reopen, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{offline_ch_senior}/reopen"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_ch_reopen, StatusCode::OK);

    let (st_ch_del_other, body_ch_del_other) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{offline_ch_senior}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_ch_del_other, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body_ch_del_other["code"], "bot_offline");

    let (st_ch_del_owner, body_ch_del_owner) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{offline_ch_owner}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_ch_del_owner, StatusCode::FORBIDDEN);
    assert_eq!(body_ch_del_owner["code"], "hierarchy_forbidden");

    let (st_ch_del_self, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{offline_ch_own}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_ch_del_self, StatusCode::OK);

    // Local dev bypass succeeds offline too.
    let local_state = build_state(pool.clone(), true, true, HashMap::new());
    let local_router = api::build_router(local_state);
    let local_warn = seed_warn(REGULAR_MEMBER_UID, SENIOR_MOD_UID, "Local bypass warn").await;
    let (st_loc, _) = send_req(
        &local_router,
        Method::POST,
        &format!("/api/flags/{local_warn}/resolve"),
        None,
        None,
    )
    .await;
    assert_eq!(st_loc, StatusCode::OK);

    // -----------------------------------------------------------------------
    // Part B: Bot ONLINE with guild cache NOT yet populated -> 503 fail closed.
    // -----------------------------------------------------------------------
    let (_empty_mock, _empty_srv) = attach_mock_discord_rest_and_cache(&state, false).await;
    let uncached_guild_warn = seed_warn(REGULAR_MEMBER_UID, JUNIOR_MOD_UID, "Uncached guild").await;
    let (st_nocache, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{uncached_guild_warn}/resolve"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_nocache, StatusCode::SERVICE_UNAVAILABLE);

    // -----------------------------------------------------------------------
    // Part C: Bot ONLINE with full guild cache + mock Discord REST.
    // -----------------------------------------------------------------------
    let (_mock_discord, _discord_srv) = attach_mock_discord_rest_and_cache(&state, true).await;

    // 1. Self-warning blocked across resolve, reopen, AND delete — even for live ADMINISTRATOR!
    let admin_self_warn = seed_warn(LIVE_ADMIN_UID, GUILD_OWNER_UID, "Admin self warn").await;
    let (st, body) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{admin_self_warn}/resolve"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "self_warning_forbidden");
    let (st, body) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{admin_self_warn}"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "self_warning_forbidden");
    db::warnings::resolve_warning(&pool, GUILD_ID, admin_self_warn, GUILD_OWNER_UID, None)
        .await
        .unwrap();
    let (st, body) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{admin_self_warn}/reopen"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "self_warning_forbidden");

    // 2. Equal/higher-ranked warned targets blocked across resolve, reopen, AND delete:
    //    - Junior Mod cannot mutate warning targeting Senior Mod (even if issued by Junior Mod).
    //    - Live Admin cannot mutate warning targeting equal-rank Admin, Guild Owner, or Bot Owner.
    let senior_target_warn = seed_warn(SENIOR_MOD_UID, JUNIOR_MOD_UID, "Target senior").await;
    let equal_admin_target = seed_warn(SECOND_ADMIN_UID, LIVE_ADMIN_UID, "Equal admin").await;
    let owner_target_warn = seed_warn(GUILD_OWNER_UID, LIVE_ADMIN_UID, "Guild owner target").await;
    let bot_owner_target = seed_warn(BOT_OWNER_UID, LIVE_ADMIN_UID, "Bot owner target").await;

    for (cookie, wid, label) in [
        (
            &junior_cookie,
            senior_target_warn,
            "junior -> senior target",
        ),
        (
            &live_admin_cookie,
            equal_admin_target,
            "admin -> equal admin target",
        ),
        (
            &live_admin_cookie,
            owner_target_warn,
            "admin -> guild owner target",
        ),
        (
            &live_admin_cookie,
            bot_owner_target,
            "admin -> bot owner target",
        ),
    ] {
        let (st_res, _) = send_req(
            &router,
            Method::POST,
            &format!("/api/flags/{wid}/resolve"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_res, StatusCode::FORBIDDEN, "resolve failed for {label}");

        let (st_del, _) = send_req(
            &router,
            Method::DELETE,
            &format!("/api/flags/{wid}"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::FORBIDDEN, "delete failed for {label}");

        db::warnings::resolve_warning(&pool, GUILD_ID, wid, GUILD_OWNER_UID, None)
            .await
            .unwrap();
        let (st_reopen, _) = send_req(
            &router,
            Method::POST,
            &format!("/api/flags/{wid}/reopen"),
            Some(cookie),
            None,
        )
        .await;
        assert_eq!(
            st_reopen,
            StatusCode::FORBIDDEN,
            "reopen failed for {label}"
        );
    }

    // 3. Issuing-moderator hierarchy on personal warnings (target = REGULAR_MEMBER_UID):
    let senior_issued = seed_warn(REGULAR_MEMBER_UID, SENIOR_MOD_UID, "Issued by senior").await;
    let admin_issued = seed_warn(REGULAR_MEMBER_UID, LIVE_ADMIN_UID, "Issued by admin").await;
    let gowner_issued = seed_warn(REGULAR_MEMBER_UID, GUILD_OWNER_UID, "Issued by gowner").await;
    let bowner_issued = seed_warn(REGULAR_MEMBER_UID, BOT_OWNER_UID, "Issued by bowner").await;
    let departed_issued = seed_warn(
        REGULAR_MEMBER_UID,
        DEPARTED_MOD_UID,
        "Issued by departed mod",
    )
    .await;
    let error_issued = seed_warn(REGULAR_MEMBER_UID, ERROR_MOD_UID, "Issued by error mod").await;

    // Junior Mod blocked (403) on Senior Mod, Live Admin, Guild Owner, Bot Owner, and Departed Mod warnings.
    for (wid, label) in [
        (senior_issued, "senior_issued"),
        (admin_issued, "admin_issued"),
        (gowner_issued, "gowner_issued"),
        (bowner_issued, "bowner_issued"),
        (departed_issued, "departed_issued"),
    ] {
        let (st_res, _) = send_req(
            &router,
            Method::POST,
            &format!("/api/flags/{wid}/resolve"),
            Some(&junior_cookie),
            None,
        )
        .await;
        assert_eq!(st_res, StatusCode::FORBIDDEN, "jmod resolve {label}");

        let (st_del, _) = send_req(
            &router,
            Method::DELETE,
            &format!("/api/flags/{wid}"),
            Some(&junior_cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::FORBIDDEN, "jmod delete {label}");
    }

    // Reopen also blocked for junior mod on senior_issued and admin_issued.
    db::warnings::resolve_warning(&pool, GUILD_ID, senior_issued, SENIOR_MOD_UID, None)
        .await
        .unwrap();
    let (st, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{senior_issued}/reopen"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // MANAGE_GUILD-only admin (NOT live Discord ADMINISTRATOR) cannot override Live Admin's warning!
    let (st_mg_res, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{admin_issued}/resolve"),
        Some(&mg_only_cookie),
        None,
    )
    .await;
    assert_eq!(st_mg_res, StatusCode::FORBIDDEN);

    // Transient Discord error looking up uncached issuing mod -> 503 Service Unavailable for junior mod!
    let (st_err, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{error_issued}/resolve"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_err, StatusCode::SERVICE_UNAVAILABLE);

    // Live Admin CANNOT override Guild Owner's or Bot Owner's warning (403 across resolve/reopen/delete).
    for wid in [gowner_issued, bowner_issued] {
        let (st_res, _) = send_req(
            &router,
            Method::POST,
            &format!("/api/flags/{wid}/resolve"),
            Some(&live_admin_cookie),
            None,
        )
        .await;
        assert_eq!(st_res, StatusCode::FORBIDDEN);

        let (st_del, _) = send_req(
            &router,
            Method::DELETE,
            &format!("/api/flags/{wid}"),
            Some(&live_admin_cookie),
            None,
        )
        .await;
        assert_eq!(st_del, StatusCode::FORBIDDEN);
    }

    // Live Admin CAN override departed mod's warning and Senior Mod's warning.
    let (st_adm_dep, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{departed_issued}/resolve"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_adm_dep, StatusCode::OK);
    let (st_adm_reopen, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{senior_issued}/reopen"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_adm_reopen, StatusCode::OK);

    // Senior Mod CAN resolve, reopen, and delete Junior Mod's personal warning on Regular Member.
    let junior_issued = seed_warn(REGULAR_MEMBER_UID, JUNIOR_MOD_UID, "Issued by junior").await;
    let (st_s_res, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{junior_issued}/resolve"),
        Some(&senior_cookie),
        None,
    )
    .await;
    assert_eq!(st_s_res, StatusCode::OK);
    let (st_s_reopen, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{junior_issued}/reopen"),
        Some(&senior_cookie),
        None,
    )
    .await;
    assert_eq!(st_s_reopen, StatusCode::OK);
    let (st_s_del, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{junior_issued}"),
        Some(&senior_cookie),
        None,
    )
    .await;
    assert_eq!(st_s_del, StatusCode::OK);

    // Guild Owner and Bot Owner CAN override Guild Owner / Bot Owner issued warnings.
    let (st_go_res, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{bowner_issued}/resolve"),
        Some(&guild_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st_go_res, StatusCode::OK);
    let (st_bo_del, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{gowner_issued}"),
        Some(&bot_owner_cookie),
        None,
    )
    .await;
    assert_eq!(st_bo_del, StatusCode::OK);

    // 4. Channel flags (`user_id == None`):
    //    Any moderator can resolve/reopen a channel flag filed by an Admin,
    //    but Junior Mod CANNOT delete a channel flag filed by an Admin or Senior Mod!
    let admin_channel_flag = db::warnings::add_channel_warning(
        &pool,
        GUILD_ID,
        CH_GENERAL,
        LIVE_ADMIN_UID,
        "Channel flag filed by admin",
        FlagType::Yellow,
    )
    .await
    .unwrap();

    let (st_cf_res, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{admin_channel_flag}/resolve"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_cf_res, StatusCode::OK);

    let (st_cf_reopen, _) = send_req(
        &router,
        Method::POST,
        &format!("/api/flags/{admin_channel_flag}/reopen"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_cf_reopen, StatusCode::OK);

    let (st_cf_del_jmod, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{admin_channel_flag}"),
        Some(&junior_cookie),
        None,
    )
    .await;
    assert_eq!(st_cf_del_jmod, StatusCode::FORBIDDEN);

    let (st_cf_del_admin, _) = send_req(
        &router,
        Method::DELETE,
        &format!("/api/flags/{admin_channel_flag}"),
        Some(&live_admin_cookie),
        None,
    )
    .await;
    assert_eq!(st_cf_del_admin, StatusCode::OK);
}

#[tokio::test]
async fn priv05_member_claim_sync_throttled_page_capped_coalesced_and_never_bypasses_alert_cooldown()
 {
    // 1. Mock Givebutter server with 15 pages, tracking every requested page and optional page-1 delay.
    const TOTAL_PAGES: usize = 15;
    let pages_requested: Arc<StdMutex<Vec<usize>>> = Arc::new(StdMutex::new(Vec::new()));
    let page1_delay_ms = Arc::new(AtomicUsize::new(0));
    let pages_bg = pages_requested.clone();
    let delay_bg = page1_delay_ms.clone();

    let mock_gb = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let pages = pages_bg.clone();
            let delay = delay_bg.clone();
            async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                pages.lock().unwrap().push(page);
                let ms = delay.load(Ordering::SeqCst);
                if page == 1 && ms > 0 {
                    tokio::time::sleep(Duration::from_millis(ms as u64)).await;
                }
                let next = if page < TOTAL_PAGES {
                    json!(format!("http://mock/transactions?page={}", page + 1))
                } else {
                    Value::Null
                };
                // Page 2 holds a freshly-donated legitimate supporter for coalescing verification.
                let email = if page == 2 {
                    "fresh.donor@example.org".to_string()
                } else {
                    format!("donor-page-{page}@example.org")
                };
                Json(json!({
                    "data": [{
                        "id": format!("gb_wave_a_tx_{page:03}"),
                        "amount": 25.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-07T18:00:00Z",
                        "contact": { "email": email }
                    }],
                    "links": { "next": next },
                    "meta": {
                        "current_page": page,
                        "last_page": TOTAL_PAGES,
                        "total": TOTAL_PAGES
                    }
                }))
            }
        }),
    );
    let gb_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gb_addr = gb_listener.local_addr().unwrap();
    let _gb_srv = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(gb_listener, mock_gb).await;
    }));

    // 2. Mock Resend server capturing verification emails.
    let (email_tx, mut email_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let mock_resend = Router::new().route(
        "/emails",
        post(move |Json(payload): Json<Value>| {
            let tx = email_tx.clone();
            async move {
                let _ = tx.send(payload);
                (StatusCode::OK, Json(json!({ "id": "re_wave_a_1" })))
            }
        }),
    );
    let resend_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resend_addr = resend_listener.local_addr().unwrap();
    let _resend_srv = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(resend_listener, mock_resend).await;
    }));

    let mut extra = HashMap::new();
    extra.insert("GIVEBUTTER_API_KEY".into(), "gb_test_api_key".into());
    extra.insert(
        "GIVEBUTTER_API_BASE_URL".into(),
        format!("http://{gb_addr}"),
    );
    extra.insert("RESEND_API_KEY".into(), "re_test_key".into());
    extra.insert(
        "RESEND_API_BASE_URL".into(),
        format!("http://{resend_addr}"),
    );
    extra.insert(
        "DONATION_EMAIL_FROM".into(),
        "WLMN <donations@wlmn.org>".into(),
    );

    let pool = test_pool().await;
    let state = build_state(pool.clone(), true, false, extra);
    let (mock_discord, _discord_srv) = attach_mock_discord_rest_and_cache(&state, true).await;

    // Configure alert_channel_id = CH_MOD_LOG so any reconciliation Discord alert would be posted
    // to our mock Discord REST server and counted in `mock_discord.channel_message_hits`.
    db::donations::upsert_settings(
        &state.pool,
        GUILD_ID,
        &db::donations::DonationSettingsUpdate {
            enabled: Some(true),
            donation_url: "https://givebutter.com/wlmn".into(),
            supporter_role_id: None,
            alert_channel_id: Some(CH_MOD_LOG),
            self_service_claim_enabled: true,
            auto_revoke_on_refund: true,
            send_confirmation_dm: false,
            code_ttl_minutes: 15,
            max_verify_attempts: 5,
        },
    )
    .await
    .unwrap();

    let app = api::build_router(state.clone());

    let m1_cookie =
        create_signed_member_session_cookie(&state, "wa-priv05-m1", CLAIM_MEMBER_1_UID, true).await;
    let m2_cookie =
        create_signed_member_session_cookie(&state, "wa-priv05-m2", CLAIM_MEMBER_2_UID, true).await;
    let m3_cookie =
        create_signed_member_session_cookie(&state, "wa-priv05-m3", CLAIM_MEMBER_3_UID, true).await;
    let m4_cookie =
        create_signed_member_session_cookie(&state, "wa-priv05-m4", CLAIM_MEMBER_4_UID, true).await;

    // -----------------------------------------------------------------------
    // A. Bogus member claim triggers AT MOST `CLAIM_REFRESH_MAX_PAGES` (3) pages,
    //    writes ZERO fake reconciliation runs, and sends ZERO #mod-log Discord alerts!
    // -----------------------------------------------------------------------
    let (st, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/request",
        Some(&m1_cookie),
        Some(json!({ "email": "bogus1@example.org" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED);

    // Wait for background claim worker to finish its bounded fetch.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let count = pages_requested.lock().unwrap().len();
        if count >= CLAIM_REFRESH_MAX_PAGES && state.donation_reconcile_lock.try_lock().is_ok() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for bounded claim freshness sync"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let first_pages = pages_requested.lock().unwrap().clone();
    assert_eq!(
        first_pages,
        vec![1, 2, 3],
        "member claim refresh must cap at CLAIM_REFRESH_MAX_PAGES (3), not scan all {TOTAL_PAGES} pages"
    );
    assert_eq!(
        mock_discord.channel_message_hits.load(Ordering::SeqCst),
        0,
        "member claim refresh must NEVER post #mod-log alerts"
    );
    let runs_after_claim = db::donations::list_reconciliation_runs(&state.pool, GUILD_ID, 20)
        .await
        .unwrap();
    assert!(
        runs_after_claim.is_empty(),
        "member claim refresh must not pollute full reconciliation run history"
    );

    // -----------------------------------------------------------------------
    // B. Guild-wide cooldown blocks subsequent bogus claims from DIFFERENT members
    //    from issuing ANY additional Givebutter HTTP requests!
    // -----------------------------------------------------------------------
    for (cookie, email) in [
        (&m2_cookie, "bogus2@example.org"),
        (&m3_cookie, "bogus3@example.org"),
        (&m4_cookie, "bogus4@example.org"),
    ] {
        let (st, _) = send_req(
            &app,
            Method::POST,
            "/api/member/donations/claim/request",
            Some(cookie),
            Some(json!({ "email": email })),
        )
        .await;
        assert_eq!(st, StatusCode::ACCEPTED);
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        pages_requested.lock().unwrap().len(),
        CLAIM_REFRESH_MAX_PAGES,
        "guild-wide cooldown must block repeated member claim syncs across all members"
    );

    // -----------------------------------------------------------------------
    // C. Single-flight coalescing: clear ledger + cooldown, add 80ms page-1 delay,
    //    and fire 5 concurrent claim syncs + a legitimate member claim for page 2's donor.
    //    Givebutter must receive ONLY ONE bounded 3-page fetch, AND the legitimate donor
    //    on page 2 still gets their verification email!
    // -----------------------------------------------------------------------
    sqlx::query("DELETE FROM donation_records WHERE guild_id = $1")
        .bind(GUILD_ID as i64)
        .execute(&state.pool)
        .await
        .unwrap();
    state.donation_live_sync_cooldowns.clear();
    pages_requested.lock().unwrap().clear();
    page1_delay_ms.store(80, Ordering::SeqCst);

    let mut handles = Vec::new();
    for _ in 0..4 {
        let s = state.clone();
        handles.push(tokio::spawn(async move {
            maybe_run_claim_freshness_sync(&s, GUILD_ID).await
        }));
    }
    let (st_fresh, _) = send_req(
        &app,
        Method::POST,
        "/api/member/donations/claim/request",
        Some(&m2_cookie),
        Some(json!({ "email": "fresh.donor@example.org" })),
    )
    .await;
    assert_eq!(st_fresh, StatusCode::ACCEPTED);

    for h in handles {
        assert!(
            h.await.unwrap(),
            "coalesced callers should observe freshly synced ledger"
        );
    }

    let fresh_email = tokio::time::timeout(Duration::from_secs(5), email_rx.recv())
        .await
        .expect("legitimate donor on page 2 must still receive verification email after coalesced refresh")
        .expect("mock resend channel closed");
    assert_eq!(fresh_email["to"], json!(["fresh.donor@example.org"]));

    let coalesced_pages = pages_requested.lock().unwrap().clone();
    assert_eq!(
        coalesced_pages,
        vec![1, 2, 3],
        "concurrent claim burst must coalesce into a single 3-page Givebutter fetch, got: {coalesced_pages:?}"
    );
    assert_eq!(mock_discord.channel_message_hits.load(Ordering::SeqCst), 0);

    // -----------------------------------------------------------------------
    // D. Direct `run_donation_reconciliation` defense-in-depth & 24h truncation
    //    alert cooldown verification against a live mock Discord #mod-log channel.
    // -----------------------------------------------------------------------
    // Use a looping Givebutter mock so every run stops early as `truncated = true`.
    let loop_pages: Arc<StdMutex<Vec<usize>>> = Arc::new(StdMutex::new(Vec::new()));
    let loop_pages_bg = loop_pages.clone();
    let loop_gb = Router::new().route(
        "/transactions",
        get(move |Query(params): Query<HashMap<String, String>>| {
            let pages = loop_pages_bg.clone();
            async move {
                let page: usize = params.get("page").and_then(|s| s.parse().ok()).unwrap_or(1);
                pages.lock().unwrap().push(page);
                Json(json!({
                    "data": [{
                        "id": "gb_loop_tx_only",
                        "amount": 10.0,
                        "currency": "USD",
                        "status": "succeeded",
                        "created_at": "2026-12-07T18:00:00Z",
                        "contact": { "email": "loop@example.org" }
                    }],
                    "links": { "next": format!("http://mock/transactions?page={}", page + 1) },
                    "meta": { "current_page": page, "last_page": 20, "total": 200 }
                }))
            }
        }),
    );
    let loop_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let loop_addr = loop_listener.local_addr().unwrap();
    let _loop_srv = AbortOnDrop(tokio::spawn(async move {
        let _ = axum::serve(loop_listener, loop_gb).await;
    }));

    let mut loop_state = state.clone();
    loop_state.config.givebutter_api_base_url = format!("http://{loop_addr}");

    // 1. First scheduled truncated run sends 1 #mod-log alert and sets the 24h watermark.
    let sched_first = run_donation_reconciliation(&loop_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(sched_first.status, "drift_detected");
    assert_eq!(
        mock_discord.channel_message_hits.load(Ordering::SeqCst),
        1,
        "first scheduled truncation alert must post once to #mod-log"
    );
    assert!(
        db::donations::has_recent_truncation_alert(
            &loop_state.pool,
            GUILD_ID,
            TRUNCATION_ALERT_COOLDOWN_HOURS,
        )
        .await
        .unwrap()
    );

    // 2. Second scheduled truncated run within 24h is SUPPRESSED (still 1 message total).
    let _ = run_donation_reconciliation(&loop_state, GUILD_ID, "scheduler")
        .await
        .unwrap();
    assert_eq!(
        mock_discord.channel_message_hits.load(Ordering::SeqCst),
        1,
        "duplicate scheduled truncation within 24h must be suppressed"
    );

    // 3. Direct `"claim_refresh"` and `"claim_sync"` triggers NEVER bypass the 24h cooldown
    //    and NEVER spam #mod-log (still 1 message total)!
    for trigger in ["claim_refresh", "claim_sync"] {
        assert!(!should_notify_reconciliation_alert(
            trigger,
            "drift_detected",
            true,
            0,
            0,
            true
        ));
        let _ = run_donation_reconciliation(&loop_state, GUILD_ID, trigger)
            .await
            .unwrap();
        assert_eq!(
            mock_discord.channel_message_hits.load(Ordering::SeqCst),
            1,
            "trigger `{trigger}` must NEVER bypass 24h truncation alert cooldown"
        );
    }

    // 4. Explicit admin `"manual"` trigger STILL alerts immediately (2 messages total).
    let _ = run_donation_reconciliation(&loop_state, GUILD_ID, "manual")
        .await
        .unwrap();
    assert_eq!(
        mock_discord.channel_message_hits.load(Ordering::SeqCst),
        2,
        "explicit admin manual reconciliation must still notify #mod-log"
    );
}
