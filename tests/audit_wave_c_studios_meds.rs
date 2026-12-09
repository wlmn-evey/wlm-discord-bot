mod common;

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as AxumPath, State as AxumState};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::routing::{any, delete, get, put};
use http_body_util::BodyExt;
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
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

use common::{create_signed_session_cookie, test_pool};
use wlm_discord_bot::api;
use wlm_discord_bot::api::routes::{
    CreateChannelRequest, StudioForumEmojiDto, StudioForumTagDto, compute_member_channel_cascade,
    compute_role_channel_access, timeout_stripped_permissions, validate_channel_overwrite_bits,
    validate_create_channel, validate_role_position_updates,
};
use wlm_discord_bot::bot::automod::clamp_discord_audit_reason;
use wlm_discord_bot::bot::moderation::role_order::{
    ActorCeiling, RoleOrderInfo, analyze_role_order_capacity_with_ceiling, role_rank,
};
use wlm_discord_bot::config::AppConfig;
use wlm_discord_bot::db;
use wlm_discord_bot::state::{AppState, DiscordHandle};

const GUILD_ID: u64 = 1_382_491_029_384_757_900;
const BOT_UID: u64 = 1_410_000_000_000_001_001;
const BOT_OWNER_UID: u64 = 1_410_000_000_000_001_002;
const GUILD_OWNER_UID: u64 = 1_410_000_000_000_001_003;
const LIVE_ADMIN_UID: u64 = 1_410_000_000_000_001_004;
const SCOPED_ADMIN_UID: u64 = 1_410_000_000_000_001_005;
const ROLELESS_ACTOR_UID: u64 = 1_410_000_000_000_001_006;
const TIED_ACTOR_UID: u64 = 1_410_000_000_000_001_007;
const REGULAR_MEMBER_UID: u64 = 1_410_000_000_000_001_008;

const ROLE_BOT_TOP: u64 = 1_510_000_000_000_001_050;
const ROLE_ADMIN: u64 = 1_510_000_000_000_001_040;
const ROLE_SCOPED_ADMIN: u64 = 1_510_000_000_000_001_030;
const ROLE_TIED_HIGHER: u64 = 1_510_000_000_000_001_010;
const ROLE_TIED_LOWER: u64 = 1_510_000_000_000_001_020;
const ROLE_CLEANUP_TARGET: u64 = 1_510_000_000_000_001_015;
const ROLE_SECOND_ADD: u64 = 1_510_000_000_000_001_016;
const ROLE_NEW_CREATED: u64 = 1_510_000_000_000_001_999;

const CAT_A: u64 = 1_610_000_000_000_001_100;
const CAT_B: u64 = 1_610_000_000_000_001_101;
const CH_PUBLIC: u64 = 1_610_000_000_000_001_201;
const CH_CUSTOM_IN_A: u64 = 1_610_000_000_000_001_202;
const CH_TEXT_IN_B: u64 = 1_610_000_000_000_001_203;
const CH_VOICE_IN_B: u64 = 1_610_000_000_000_001_204;
const CH_VOICE_LEGACY: u64 = 1_610_000_000_000_001_205;
const CH_BOT_DENIED: u64 = 1_610_000_000_000_001_206;
const CH_CLEANUP_TARGET: u64 = 1_610_000_000_000_001_207;
const CH_NEW_CREATED: u64 = 1_610_000_000_000_001_999;

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    body: Value,
    audit_reason: Option<String>,
}

#[derive(Default)]
struct MockDiscordState {
    roles: Vec<Role>,
    channels: Vec<GuildChannel>,
    members: HashMap<u64, Member>,
    member_error_status: HashMap<u64, StatusCode>,
    add_role_error_status: HashMap<u64, StatusCode>,
    requests: Vec<RecordedRequest>,
}

type SharedMock = Arc<Mutex<MockDiscordState>>;

fn make_role(id: u64, name: &str, position: i16, permissions: Permissions, managed: bool) -> Role {
    let mut role = Role::default();
    role.id = RoleId::new(id);
    role.guild_id = GuildId::new(GUILD_ID);
    role.name = name.parse().unwrap();
    role.position = position;
    role.permissions = permissions;
    let mut val = serde_json::to_value(&role).unwrap();
    val["managed"] = json!(managed);
    serde_json::from_value(val).unwrap()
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

fn make_channel(
    id: u64,
    name: &str,
    kind: ChannelType,
    parent_id: Option<u64>,
    position: u16,
    overwrites: Vec<PermissionOverwrite>,
) -> GuildChannel {
    let mut ch = GuildChannel::default();
    ch.id = ChannelId::new(id);
    ch.base.guild_id = GuildId::new(GUILD_ID);
    ch.base.kind = kind;
    ch.base.name = name.parse().unwrap();
    ch.parent_id = parent_id.map(ChannelId::new);
    ch.position = position;
    ch.permission_overwrites =
        serde_json::from_value(serde_json::to_value(overwrites).unwrap()).unwrap();
    ch
}

fn with_bitrate(ch: GuildChannel, bitrate: u32) -> GuildChannel {
    let mut val = serde_json::to_value(&ch).unwrap();
    val["bitrate"] = json!(bitrate);
    serde_json::from_value(val).unwrap()
}

fn role_ow(role_id: u64, allow: Permissions, deny: Permissions) -> PermissionOverwrite {
    PermissionOverwrite {
        allow,
        deny,
        kind: PermissionOverwriteType::Role(RoleId::new(role_id)),
    }
}

fn extract_audit_reason(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-audit-log-reason")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn mock_get_roles(AxumState(mock): AxumState<SharedMock>) -> (StatusCode, axum::Json<Value>) {
    let guard = mock.lock().await;
    (StatusCode::OK, axum::Json(json!(guard.roles)))
}

async fn mock_get_channels(
    AxumState(mock): AxumState<SharedMock>,
) -> (StatusCode, axum::Json<Value>) {
    let guard = mock.lock().await;
    (StatusCode::OK, axum::Json(json!(guard.channels)))
}

async fn mock_get_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(cid): AxumPath<u64>,
) -> (StatusCode, axum::Json<Value>) {
    let guard = mock.lock().await;
    if let Some(ch) = guard.channels.iter().find(|c| c.id.get() == cid) {
        (
            StatusCode::OK,
            axum::Json(serde_json::to_value(ch).unwrap()),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": 10003, "message": "Unknown Channel"})),
        )
    }
}

async fn mock_get_member(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((_gid, uid)): AxumPath<(u64, u64)>,
) -> (StatusCode, axum::Json<Value>) {
    let guard = mock.lock().await;
    if let Some(&status) = guard.member_error_status.get(&uid) {
        return (
            status,
            axum::Json(json!({"code": 50001, "message": "Simulated member fetch error"})),
        );
    }
    if let Some(m) = guard.members.get(&uid) {
        (StatusCode::OK, axum::Json(serde_json::to_value(m).unwrap()))
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": 10007, "message": "Unknown Member"})),
        )
    }
}

async fn mock_create_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(gid): AxumPath<u64>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "POST".into(),
        path: format!("/guilds/{gid}/roles"),
        body: body.clone(),
        audit_reason: extract_audit_reason(&headers),
    });
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("New Role");
    let role = make_role(ROLE_NEW_CREATED, name, 2, Permissions::empty(), false);
    guard.roles.push(role.clone());
    (
        StatusCode::OK,
        axum::Json(serde_json::to_value(&role).unwrap()),
    )
}

async fn mock_delete_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((gid, rid)): AxumPath<(u64, u64)>,
    headers: HeaderMap,
) -> StatusCode {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "DELETE".into(),
        path: format!("/guilds/{gid}/roles/{rid}"),
        body: Value::Null,
        audit_reason: extract_audit_reason(&headers),
    });
    guard.roles.retain(|r| r.id.get() != rid);
    StatusCode::NO_CONTENT
}

async fn mock_create_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(gid): AxumPath<u64>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "POST".into(),
        path: format!("/guilds/{gid}/channels"),
        body: body.clone(),
        audit_reason: extract_audit_reason(&headers),
    });
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("created-ch");
    let kind_num = body.get("type").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
    let kind = ChannelType::Unknown(kind_num);
    let parent_id = body
        .get("parent_id")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<u64>().ok());
    let ch = make_channel(CH_NEW_CREATED, name, kind, parent_id, 99, vec![]);
    (
        StatusCode::OK,
        axum::Json(serde_json::to_value(&ch).unwrap()),
    )
}

async fn mock_patch_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(cid): AxumPath<u64>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PATCH".into(),
        path: format!("/channels/{cid}"),
        body,
        audit_reason: extract_audit_reason(&headers),
    });
    if let Some(ch) = guard.channels.iter().find(|c| c.id.get() == cid) {
        (
            StatusCode::OK,
            axum::Json(serde_json::to_value(ch).unwrap()),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": 10003, "message": "Unknown Channel"})),
        )
    }
}

async fn mock_patch_channel_positions(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(gid): AxumPath<u64>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> StatusCode {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PATCH".into(),
        path: format!("/guilds/{gid}/channels"),
        body,
        audit_reason: extract_audit_reason(&headers),
    });
    StatusCode::NO_CONTENT
}

async fn mock_delete_channel(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath(cid): AxumPath<u64>,
    headers: HeaderMap,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "DELETE".into(),
        path: format!("/channels/{cid}"),
        body: Value::Null,
        audit_reason: extract_audit_reason(&headers),
    });
    if let Some(ch) = guard.channels.iter().find(|c| c.id.get() == cid).cloned() {
        guard.channels.retain(|c| c.id.get() != cid);
        (
            StatusCode::OK,
            axum::Json(serde_json::to_value(&ch).unwrap()),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"code": 10003, "message": "Unknown Channel"})),
        )
    }
}

async fn mock_put_member_role(
    AxumState(mock): AxumState<SharedMock>,
    AxumPath((gid, uid, rid)): AxumPath<(u64, u64, u64)>,
    headers: HeaderMap,
) -> (StatusCode, axum::Json<Value>) {
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method: "PUT".into(),
        path: format!("/guilds/{gid}/members/{uid}/roles/{rid}"),
        body: Value::Null,
        audit_reason: extract_audit_reason(&headers),
    });
    if let Some(&status) = guard.add_role_error_status.get(&rid) {
        return (
            status,
            axum::Json(json!({"code": 50013, "message": "Simulated partial role failure"})),
        );
    }
    (StatusCode::NO_CONTENT, axum::Json(Value::Null))
}

async fn mock_fallback(
    AxumState(mock): AxumState<SharedMock>,
    req: Request<Body>,
) -> (StatusCode, axum::Json<Value>) {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let audit_reason = extract_audit_reason(req.headers());
    let mut guard = mock.lock().await;
    guard.requests.push(RecordedRequest {
        method,
        path,
        body: Value::Null,
        audit_reason,
    });
    (StatusCode::NO_CONTENT, axum::Json(Value::Null))
}

fn mock_discord_subrouter(mock: SharedMock) -> Router {
    Router::new()
        .route(
            "/guilds/{gid}/roles",
            get(mock_get_roles).post(mock_create_role),
        )
        .route("/guilds/{gid}/roles/{rid}", delete(mock_delete_role))
        .route(
            "/guilds/{gid}/channels",
            get(mock_get_channels)
                .post(mock_create_channel)
                .patch(mock_patch_channel_positions),
        )
        .route(
            "/channels/{cid}",
            get(mock_get_channel)
                .patch(mock_patch_channel)
                .delete(mock_delete_channel),
        )
        .route("/guilds/{gid}/members/{uid}", get(mock_get_member))
        .route(
            "/guilds/{gid}/members/{uid}/roles/{rid}",
            put(mock_put_member_role),
        )
        .fallback(any(mock_fallback))
        .with_state(mock)
}

async fn spawn_mock_discord_server(mock: SharedMock) -> String {
    let api_router = Router::new()
        .nest("/api/v10", mock_discord_subrouter(mock.clone()))
        .nest("/api/v9", mock_discord_subrouter(mock.clone()))
        .merge(mock_discord_subrouter(mock));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, api_router).await;
    });
    format!("http://{addr}")
}

struct Fixture {
    state: AppState,
    app: Router,
    mock: SharedMock,
}

async fn build_fixture(everyone_perms: Permissions, bot_has_admin: bool) -> Fixture {
    let pool = test_pool().await;
    let mut env = HashMap::new();
    env.insert("GUILD_ID".into(), GUILD_ID.to_string());
    env.insert("BOT_OWNER_IDS".into(), BOT_OWNER_UID.to_string());
    env.insert(
        "SESSION_SECRET".into(),
        "wave-c-studios-meds-test-secret-with-more-than-32-chars-xyz".into(),
    );
    env.insert(
        "DISCORD_BOT_TOKEN".into(),
        "Bot.test-token.placeholder".into(),
    );
    let state = AppState::new(
        pool.clone(),
        AppConfig::from_map(&env),
        vec![],
        CancellationToken::new(),
    );

    db::guilds::upsert_guild(&pool, GUILD_ID, "Wave C Test Guild", None, true)
        .await
        .unwrap();
    db::guilds::set_primary_guild(&pool, GUILD_ID)
        .await
        .unwrap();

    let bot_perms = if bot_has_admin {
        Permissions::ADMINISTRATOR
    } else {
        Permissions::VIEW_CHANNEL
            | Permissions::MANAGE_CHANNELS
            | Permissions::MANAGE_ROLES
            | Permissions::SEND_MESSAGES
    };

    let roles = vec![
        make_role(GUILD_ID, "@everyone", 0, everyone_perms, false),
        make_role(
            ROLE_TIED_HIGHER,
            "Tied Higher",
            1,
            Permissions::MANAGE_ROLES | Permissions::VIEW_CHANNEL,
            false,
        ),
        make_role(
            ROLE_TIED_LOWER,
            "Tied Lower",
            1,
            Permissions::empty(),
            false,
        ),
        make_role(
            ROLE_CLEANUP_TARGET,
            "Cleanup Role",
            5,
            Permissions::empty(),
            false,
        ),
        make_role(
            ROLE_SECOND_ADD,
            "Second Add Role",
            6,
            Permissions::empty(),
            false,
        ),
        make_role(
            ROLE_SCOPED_ADMIN,
            "Scoped Admin",
            20,
            Permissions::MANAGE_GUILD
                | Permissions::MANAGE_ROLES
                | Permissions::MANAGE_CHANNELS
                | Permissions::VIEW_CHANNEL
                | Permissions::SEND_MESSAGES,
            false,
        ),
        make_role(
            ROLE_ADMIN,
            "Server Admin",
            30,
            Permissions::ADMINISTRATOR,
            false,
        ),
        make_role(ROLE_BOT_TOP, "WLM Bot", 50, bot_perms, false),
    ];

    let members_vec = vec![
        make_member(BOT_UID, "wlm-test-bot", &[ROLE_BOT_TOP]),
        make_member(GUILD_OWNER_UID, "guild-owner", &[]),
        make_member(BOT_OWNER_UID, "bot-owner", &[]),
        make_member(LIVE_ADMIN_UID, "live-admin", &[ROLE_ADMIN]),
        make_member(SCOPED_ADMIN_UID, "scoped-admin", &[ROLE_SCOPED_ADMIN]),
        make_member(ROLELESS_ACTOR_UID, "roleless-actor", &[]),
        make_member(TIED_ACTOR_UID, "tied-actor", &[ROLE_TIED_HIGHER]),
        make_member(REGULAR_MEMBER_UID, "regular-member", &[]),
    ];

    let cat_a = make_channel(
        CAT_A,
        "Category A",
        ChannelType::Category,
        None,
        0,
        vec![role_ow(
            GUILD_ID,
            Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            Permissions::empty(),
        )],
    );
    let cat_b = make_channel(CAT_B, "Category B", ChannelType::Category, None, 1, vec![]);
    let ch_public = make_channel(CH_PUBLIC, "general", ChannelType::Text, None, 0, vec![]);
    let ch_custom_in_a = make_channel(
        CH_CUSTOM_IN_A,
        "custom-in-a",
        ChannelType::Text,
        Some(CAT_A),
        0,
        vec![role_ow(
            ROLE_CLEANUP_TARGET,
            Permissions::empty(),
            Permissions::SEND_MESSAGES,
        )],
    );
    let ch_text_in_b = make_channel(
        CH_TEXT_IN_B,
        "text-in-b",
        ChannelType::Text,
        Some(CAT_B),
        0,
        vec![],
    );
    let ch_voice_in_b = make_channel(
        CH_VOICE_IN_B,
        "voice-in-b",
        ChannelType::Voice,
        Some(CAT_B),
        0,
        vec![],
    );
    let ch_voice_legacy = with_bitrate(
        make_channel(
            CH_VOICE_LEGACY,
            "legacy-hq-voice",
            ChannelType::Voice,
            None,
            1,
            vec![],
        ),
        256_000,
    );
    let ch_bot_denied = make_channel(
        CH_BOT_DENIED,
        "bot-denied-ch",
        ChannelType::Text,
        None,
        2,
        vec![role_ow(
            ROLE_BOT_TOP,
            Permissions::empty(),
            Permissions::MANAGE_CHANNELS,
        )],
    );
    let ch_cleanup_target = make_channel(
        CH_CLEANUP_TARGET,
        "cleanup-channel",
        ChannelType::Text,
        None,
        3,
        vec![],
    );

    let channels = vec![
        cat_a,
        cat_b,
        ch_public,
        ch_custom_in_a,
        ch_text_in_b,
        ch_voice_in_b,
        ch_voice_legacy,
        ch_bot_denied,
        ch_cleanup_target,
    ];

    let mock = Arc::new(Mutex::new(MockDiscordState {
        roles: roles.clone(),
        channels: channels.clone(),
        members: members_vec
            .iter()
            .map(|m| (m.user.id.get(), m.clone()))
            .collect(),
        member_error_status: HashMap::new(),
        add_role_error_status: HashMap::new(),
        requests: Vec::new(),
    }));
    let proxy_url = spawn_mock_discord_server(mock.clone()).await;

    let token: serenity::Token = "Bot.test-token.placeholder".parse().unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let http = Arc::new(
        HttpBuilder::new(token)
            .client(client)
            .proxy(proxy_url)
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

    let mut guild = Guild::default();
    guild.id = GuildId::new(GUILD_ID);
    guild.name = "Wave C Test Guild".parse().unwrap();
    guild.owner_id = UserId::new(GUILD_OWNER_UID);
    for r in &roles {
        guild.roles.insert(r.clone());
    }
    for m in &members_vec {
        guild.members.insert(m.clone());
    }
    let mut guild_val = serde_json::to_value(&guild).unwrap();
    guild_val["channels"] = serde_json::to_value(&channels).unwrap();
    guild_val["features"] = json!(["COMMUNITY"]);
    guild_val["guild_scheduled_events"] = json!([]);
    let mut guild_ev: GuildCreateEvent = serde_json::from_value(guild_val).unwrap();
    cache.update(&mut guild_ev);

    state
        .mark_bot_ready(
            "wlm-test-bot".to_string(),
            BOT_UID,
            DiscordHandle { http, cache },
        )
        .await;

    let app = api::build_router(state.clone());
    Fixture { state, app, mock }
}

async fn send_req(
    app: &Router,
    method: Method,
    uri: &str,
    cookie: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-requested-with", "fetch")
        .header(header::COOKIE, cookie);
    let req = match body {
        Some(val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(val.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

// =============================================================================
// 1. Pure unit tests (STUDIO-06, STUDIO-07, STUDIO-10, STUDIO-12, STUDIO-13,
//    STUDIO-15, STUDIO-17)
// =============================================================================

#[test]
fn test_studio06_actor_ceiling_none_fails_closed() {
    let roles = vec![
        RoleOrderInfo {
            id: GUILD_ID,
            name: "@everyone".into(),
            position: 0,
            color: 0,
            permissions: Permissions::MANAGE_ROLES,
            managed: false,
            hoist: false,
            is_everyone: true,
            role_kind: "everyone".into(),
            max_reward_level: None,
        },
        RoleOrderInfo {
            id: ROLE_BOT_TOP,
            name: "Bot".into(),
            position: 20,
            color: 0,
            permissions: Permissions::ADMINISTRATOR,
            managed: false,
            hoist: false,
            is_everyone: false,
            role_kind: "bot".into(),
            max_reward_level: None,
        },
        RoleOrderInfo {
            id: ROLE_CLEANUP_TARGET,
            name: "Member".into(),
            position: 3,
            color: 0,
            permissions: Permissions::empty(),
            managed: false,
            hoist: false,
            is_everyone: false,
            role_kind: "cosmetic".into(),
            max_reward_level: None,
        },
    ];
    let cap = analyze_role_order_capacity_with_ceiling(
        GUILD_ID,
        &roles,
        Some(role_rank(20, ROLE_BOT_TOP)),
        ActorCeiling::None,
    );
    assert_eq!(cap.ceiling_pos, None);
    assert_eq!(cap.available_slot_count, 0);
    assert!(cap.manageable_role_ids.is_empty());
    assert!(!cap.can_reorder_any);
}

#[test]
fn test_studio07_and_studio10_timeout_allowlist_and_permission_prereq_parity() {
    let stripped = timeout_stripped_permissions();
    assert!(!stripped.contains(Permissions::VIEW_CHANNEL));
    assert!(!stripped.contains(Permissions::READ_MESSAGE_HISTORY));
    assert!(stripped.contains(Permissions::MANAGE_MESSAGES));
    assert!(stripped.contains(Permissions::MUTE_MEMBERS));
    assert!(stripped.contains(Permissions::SEND_POLLS));
    assert!(stripped.contains(Permissions::CREATE_PRIVATE_THREADS));
    assert!(stripped.contains(Permissions::USE_APPLICATION_COMMANDS));

    let rich_base = Permissions::VIEW_CHANNEL
        | Permissions::READ_MESSAGE_HISTORY
        | Permissions::MANAGE_MESSAGES
        | Permissions::MUTE_MEMBERS
        | Permissions::SEND_POLLS
        | Permissions::CREATE_PRIVATE_THREADS;
    let timed_out =
        compute_member_channel_cascade(false, true, rich_base, &[], None, &[], None, false);
    assert!(timed_out.timeout_applied);
    assert_eq!(timed_out.level, "timed_out");
    assert_eq!(
        timed_out.effective_permissions,
        Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY
    );
    assert!(!timed_out.can_manage);

    // [STUDIO-10] Missing VIEW_CHANNEL zeroes `effective_permissions` in compute_role_channel_access.
    let hidden = compute_role_channel_access(
        false,
        Permissions::SEND_MESSAGES | Permissions::MENTION_EVERYONE,
        Permissions::empty(),
        None,
        None,
        false,
    );
    assert!(!hidden.can_view);
    assert_eq!(hidden.effective_permissions, "0");

    // [STUDIO-10] Missing SEND_MESSAGES strips MENTION_EVERYONE, SEND_POLLS, SEND_VOICE_MESSAGES, etc.
    let no_send = compute_role_channel_access(
        false,
        Permissions::VIEW_CHANNEL
            | Permissions::ATTACH_FILES
            | Permissions::EMBED_LINKS
            | Permissions::MENTION_EVERYONE
            | Permissions::SEND_TTS_MESSAGES
            | Permissions::SEND_VOICE_MESSAGES
            | Permissions::SEND_POLLS,
        Permissions::empty(),
        None,
        None,
        false,
    );
    assert!(no_send.can_view);
    assert!(!no_send.can_send);
    let eff_bits: u64 = no_send.effective_permissions.parse().unwrap();
    let eff = Permissions::from_bits_truncate(eff_bits);
    assert!(!eff.contains(Permissions::MENTION_EVERYONE));
    assert!(!eff.contains(Permissions::SEND_POLLS));
    assert!(!eff.contains(Permissions::SEND_VOICE_MESSAGES));
    assert!(!eff.contains(Permissions::SEND_TTS_MESSAGES));
    assert!(!eff.contains(Permissions::ATTACH_FILES));
    assert!(!eff.contains(Permissions::EMBED_LINKS));

    // [STUDIO-10] Missing CONNECT strips all voice dependent bits.
    let no_connect = compute_role_channel_access(
        false,
        Permissions::VIEW_CHANNEL
            | Permissions::SPEAK
            | Permissions::STREAM
            | Permissions::USE_SOUNDBOARD
            | Permissions::MUTE_MEMBERS
            | Permissions::REQUEST_TO_SPEAK,
        Permissions::empty(),
        None,
        None,
        true,
    );
    let vc_bits: u64 = no_connect.effective_permissions.parse().unwrap();
    let vc_eff = Permissions::from_bits_truncate(vc_bits);
    assert!(!vc_eff.contains(Permissions::SPEAK));
    assert!(!vc_eff.contains(Permissions::USE_SOUNDBOARD));
    assert!(!vc_eff.contains(Permissions::MUTE_MEMBERS));
    assert!(!vc_eff.contains(Permissions::REQUEST_TO_SPEAK));
}

#[test]
fn test_studio12_role_positions_limit_250() {
    let mut roles_by_id = HashMap::new();
    let mut updates_250 = Vec::with_capacity(250);
    for i in 1..=250u64 {
        let rid = 10_000 + i;
        roles_by_id.insert(rid, i as i16);
        updates_250.push((rid, i as i16));
    }
    let bot_top = (300i16, Reverse(1u64));
    assert!(validate_role_position_updates(1, &updates_250, &roles_by_id, bot_top, None).is_ok());

    let rid_251 = 10_251u64;
    roles_by_id.insert(rid_251, 251);
    let mut updates_251 = updates_250;
    updates_251.push((rid_251, 251));
    assert!(validate_role_position_updates(1, &updates_251, &roles_by_id, bot_top, None).is_err());
}

#[test]
fn test_studio13_audit_reason_clamped_to_512_encoded_bytes() {
    let emoji_heavy = format!("Channel deleted by admin: {}", "🔥".repeat(80));
    let clamped = clamp_discord_audit_reason(&emoji_heavy, 512);
    let encoded_len: usize = clamped
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() { 1 } else { 3 })
        .sum();
    assert!(
        encoded_len <= 512,
        "encoded_len={encoded_len} exceeded 512 bytes"
    );
}

#[test]
fn test_studio15_forum_tag_duplicate_and_ascii_emoji_validation() {
    let base_forum = |tags: Vec<StudioForumTagDto>, default_emoji: Option<StudioForumEmojiDto>| {
        CreateChannelRequest {
            name: "help-forum".into(),
            kind: "forum".into(),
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
            available_tags: Some(tags),
            default_sort_order: None,
            default_forum_layout: None,
            default_reaction_emoji: default_emoji,
            require_tag: None,
            sync_with_category: false,
        }
    };

    // Case-insensitive duplicate tag names rejected
    let dup_req = base_forum(
        vec![
            StudioForumTagDto {
                id: None,
                name: "Bug".into(),
                moderated: false,
                emoji_id: None,
                emoji_name: Some("🐛".into()),
            },
            StudioForumTagDto {
                id: None,
                name: "bug".into(),
                moderated: false,
                emoji_id: None,
                emoji_name: None,
            },
        ],
        None,
    );
    assert!(validate_create_channel(&dup_req, None).is_err());

    // Plain ASCII text as emoji_name rejected
    let ascii_emoji_req = base_forum(
        vec![StudioForumTagDto {
            id: None,
            name: "Help".into(),
            moderated: false,
            emoji_id: None,
            emoji_name: Some("bug".into()),
        }],
        None,
    );
    assert!(validate_create_channel(&ascii_emoji_req, None).is_err());

    // Valid Unicode emoji & keycap emoji accepted
    let valid_req = base_forum(
        vec![StudioForumTagDto {
            id: None,
            name: "First".into(),
            moderated: false,
            emoji_id: None,
            emoji_name: Some("1️⃣".into()),
        }],
        Some(StudioForumEmojiDto {
            emoji_id: None,
            emoji_name: Some("🔥".into()),
        }),
    );
    assert!(validate_create_channel(&valid_req, None).is_ok());
}

#[test]
fn test_studio17_overwrite_bits_rejects_unknown_and_bit41() {
    // Unknown/unassigned high bit (bit 60) rejected
    let unknown_bit = (1u64 << 60).to_string();
    assert!(validate_channel_overwrite_bits(&unknown_bit, "0").is_err());
    assert!(validate_channel_overwrite_bits("0", &unknown_bit).is_err());

    // Bit 41 (VIEW_CREATOR_MONETIZATION_ANALYTICS) is guild-only and rejected in overwrites
    let bit41 = Permissions::VIEW_CREATOR_MONETIZATION_ANALYTICS
        .bits()
        .to_string();
    assert!(validate_channel_overwrite_bits(&bit41, "0").is_err());
    assert!(validate_channel_overwrite_bits("0", &bit41).is_err());
}

// =============================================================================
// 2. Online HTTP + Postgres integration tests
// =============================================================================

#[tokio::test]
async fn test_studio05_fail_closed_on_403_and_404_actor_member_fetches() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, true).await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-s05-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // Actor IS in Serenity cache with ROLE_ADMIN, but Discord REST returns 403 then 404.
    for status_code in [StatusCode::FORBIDDEN, StatusCode::NOT_FOUND] {
        fx.mock
            .lock()
            .await
            .member_error_status
            .insert(LIVE_ADMIN_UID, status_code);

        // Role Studio mutation must fail closed (403), never fall back to cached ROLE_ADMIN.
        let (st_role, _) = send_req(
            &fx.app,
            Method::POST,
            "/api/roles",
            &admin_cookie,
            Some(json!({ "name": "Should Fail" })),
        )
        .await;
        assert_eq!(
            st_role,
            StatusCode::FORBIDDEN,
            "POST /api/roles must fail closed on Discord {status_code}"
        );

        // Channels Studio mutation must fail closed (403), never fall back to cached ROLE_ADMIN.
        let (st_ch, _) = send_req(
            &fx.app,
            Method::POST,
            "/api/channels",
            &admin_cookie,
            Some(json!({ "name": "should-fail", "kind": "text" })),
        )
        .await;
        assert_eq!(
            st_ch,
            StatusCode::FORBIDDEN,
            "POST /api/channels must fail closed on Discord {status_code}"
        );

        // Matrix snapshot must also fail closed for actor capabilities.
        let (st_mat, mat_body) = send_req(
            &fx.app,
            Method::GET,
            "/api/roles/matrix",
            &admin_cookie,
            None,
        )
        .await;
        assert_eq!(st_mat, StatusCode::OK);
        assert_eq!(mat_body["actor_can_manage_roles"], json!(false));
        assert_eq!(mat_body["actor_is_unrestricted"], json!(false));
    }
}

#[tokio::test]
async fn test_studio06_and_studio20_roleless_non_owner_and_actor_ceiling_message() {
    // Give @everyone MANAGE_GUILD | MANAGE_ROLES so roleless non-owner passes AdminAuth and has
    // role-management permission bits without any assigned custom role or ADMINISTRATOR.
    let fx = build_fixture(
        Permissions::VIEW_CHANNEL | Permissions::MANAGE_GUILD | Permissions::MANAGE_ROLES,
        true,
    )
    .await;

    let roleless_cookie = create_signed_session_cookie(
        &fx.state,
        "wc-s06-roleless",
        ROLELESS_ACTOR_UID,
        true,
        false,
        false,
    )
    .await;

    let (st, mat) = send_req(
        &fx.app,
        Method::GET,
        "/api/roles/matrix",
        &roleless_cookie,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mat["actor_is_unrestricted"], json!(false));
    assert_eq!(mat["manageable_role_count"], json!(0));
    assert_eq!(mat["available_manageable_slots"], json!(0));

    // [STUDIO-20] Actor whose highest role is tied at position #1 while bot is at position #50.
    let tied_cookie =
        create_signed_session_cookie(&fx.state, "wc-s20-tied", TIED_ACTOR_UID, true, false, false)
            .await;

    let (st2, mat2) = send_req(
        &fx.app,
        Method::GET,
        "/api/roles/matrix",
        &tied_cookie,
        None,
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let tied_lower = mat2["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(ROLE_TIED_LOWER.to_string()))
        .expect("ROLE_TIED_LOWER present in matrix");
    let blocked_msg = tied_lower["reorder_blocked_reason"]
        .as_str()
        .expect("reorder_blocked_reason set for role below actor tied at #1");
    assert!(
        blocked_msg.contains("@Tied Higher"),
        "expected error to blame actor's top role @Tied Higher, got: {blocked_msg}"
    );
    assert!(
        !blocked_msg.contains("@WLM Bot"),
        "must not blame bot's top role when bot is at #50: {blocked_msg}"
    );

    // PUT /api/roles/positions also blames actor's highest role being tied at #1.
    let (st3, pos_err) = send_req(
        &fx.app,
        Method::PUT,
        "/api/roles/positions",
        &tied_cookie,
        Some(json!({ "positions": [{ "id": ROLE_TIED_LOWER.to_string(), "position": 1 }] })),
    )
    .await;
    assert_eq!(st3, StatusCode::BAD_REQUEST);
    assert!(
        pos_err["error"]
            .as_str()
            .unwrap_or("")
            .contains("Your highest role is currently tied at position #1"),
        "unexpected error body: {pos_err}"
    );
}

#[tokio::test]
async fn test_studio11_studio13_bulk_move_headers_separate_positions_and_zero_op() {
    // Non-admin bot so CH_BOT_DENIED fails cleanly while other channels succeed.
    let fx = build_fixture(
        Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
        false,
    )
    .await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-s11-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // 1. Bulk move_category into CAT_A with lock_permissions=true:
    //    - CH_CUSTOM_IN_A is already in CAT_A with custom overwrites -> synced via PATCH /channels/{id}
    //    - CH_TEXT_IN_B & CH_VOICE_IN_B move into CAT_A -> separate text/voice positions + X-Audit-Log-Reason
    //    - CH_BOT_DENIED fails bot check -> ok: false
    let (st, res) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels/bulk",
        &admin_cookie,
        Some(json!({
            "channel_ids": [
                CH_CUSTOM_IN_A.to_string(),
                CH_TEXT_IN_B.to_string(),
                CH_VOICE_IN_B.to_string(),
                CH_BOT_DENIED.to_string()
            ],
            "action": "move_category",
            "parent_id": CAT_A.to_string(),
            "lock_permissions": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "bulk response: {res}");
    assert_eq!(
        res["ok"],
        json!(false),
        "partial failure must return ok=false"
    );
    assert_eq!(res["failed"].as_array().unwrap().len(), 1);
    assert_eq!(res["updated"].as_array().unwrap().len(), 3);

    let reqs = fx.mock.lock().await.requests.clone();
    // CH_CUSTOM_IN_A was synced via PATCH /channels/{id}, NOT included in PATCH /guilds/{gid}/channels
    assert!(
        reqs.iter()
            .any(|r| { r.method == "PATCH" && r.path == format!("/channels/{CH_CUSTOM_IN_A}") }),
        "same-category unsynced channel must sync via PATCH /channels/{{id}}"
    );
    let pos_patch = reqs
        .iter()
        .find(|r| r.method == "PATCH" && r.path == format!("/guilds/{GUILD_ID}/channels"))
        .expect("PATCH /guilds/{gid}/channels sent for cross-category moves");
    assert!(
        pos_patch
            .audit_reason
            .as_deref()
            .is_some_and(|s| !s.is_empty()),
        "PATCH /guilds/{{gid}}/channels must carry X-Audit-Log-Reason header"
    );
    let patch_arr = pos_patch.body.as_array().unwrap();
    assert_eq!(
        patch_arr.len(),
        2,
        "only cross-category channels in position PATCH"
    );
    let text_entry = patch_arr
        .iter()
        .find(|p| p["id"] == json!(CH_TEXT_IN_B.to_string()))
        .unwrap();
    let voice_entry = patch_arr
        .iter()
        .find(|p| p["id"] == json!(CH_VOICE_IN_B.to_string()))
        .unwrap();
    // CAT_A already had CH_CUSTOM_IN_A (text, pos 0) and 0 voice channels -> text gets 1, voice gets 0!
    assert_eq!(text_entry["position"], json!(1));
    assert_eq!(voice_entry["position"], json!(0));

    // Verify moderation_logs parity for channel_bulk_updated
    let mod_log_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM moderation_logs WHERE guild_id = $1 AND action = 'channel_bulk_updated'",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&fx.state.pool)
    .await
    .unwrap();
    assert_eq!(mod_log_count, 1);

    // 2. Zero-op bulk run (already in CAT_A without lock_permissions -> 100% skipped) writes NO new audit row!
    let audit_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'channels.bulk_updated'",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&fx.state.pool)
    .await
    .unwrap();

    let (st_noop, noop_res) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels/bulk",
        &admin_cookie,
        Some(json!({
            "channel_ids": [CH_CUSTOM_IN_A.to_string()],
            "action": "move_category",
            "parent_id": CAT_A.to_string(),
            "lock_permissions": false
        })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK);
    assert_eq!(noop_res["ok"], json!(true));
    assert!(noop_res["updated"].as_array().unwrap().is_empty());

    let audit_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE guild_id = $1 AND action = 'channels.bulk_updated'",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&fx.state.pool)
    .await
    .unwrap();
    assert_eq!(
        audit_after, audit_before,
        "0-op bulk run must not write admin_audit row"
    );
}

#[tokio::test]
async fn test_studio14_and_studio15_patch_diff_clone_bitrate_clamp_and_emoji_ownership() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, true).await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-s14-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // 1. [STUDIO-14] Unchanged PATCH fields return 200 with changed_fields=[] and ZERO Discord PATCH calls.
    let (st_noop, noop_body) = send_req(
        &fx.app,
        Method::PATCH,
        &format!("/api/channels/{CH_PUBLIC}"),
        &admin_cookie,
        Some(json!({ "name": "general", "nsfw": false })),
    )
    .await;
    assert_eq!(st_noop, StatusCode::OK);
    assert_eq!(noop_body["changed_fields"], json!([]));
    assert!(
        !fx.mock
            .lock()
            .await
            .requests
            .iter()
            .any(|r| r.method == "PATCH" && r.path == format!("/channels/{CH_PUBLIC}")),
        "unchanged PATCH must not call Discord edit_channel"
    );

    // 2. [STUDIO-14] Cloning legacy 256 kbps voice channel in Tier 0 guild clamps bitrate to 96,000.
    let (st_clone, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/channels/{CH_VOICE_LEGACY}/clone"),
        &admin_cookie,
        Some(json!({ "name": "legacy-clone", "copy_permissions": false })),
    )
    .await;
    assert_eq!(st_clone, StatusCode::OK);
    let create_req = fx
        .mock
        .lock()
        .await
        .requests
        .iter()
        .find(|r| r.method == "POST" && r.path == format!("/guilds/{GUILD_ID}/channels"))
        .cloned()
        .expect("clone POST /guilds/{gid}/channels sent");
    assert_eq!(
        create_req.body["bitrate"],
        json!(96_000),
        "cloned voice bitrate must clamp to Tier 0 guild_max_bitrate (96000)"
    );

    // 3. [STUDIO-15] Foreign custom emoji_id not belonging to guild is rejected with 400.
    let (st_emoji, emoji_err) = send_req(
        &fx.app,
        Method::POST,
        "/api/channels",
        &admin_cookie,
        Some(json!({
            "name": "bad-emoji-forum",
            "kind": "forum",
            "available_tags": [{
                "name": "Foreign",
                "moderated": false,
                "emoji_id": "999888777666555444",
                "emoji_name": null
            }]
        })),
    )
    .await;
    assert_eq!(st_emoji, StatusCode::BAD_REQUEST, "body: {emoji_err}");
}

#[tokio::test]
async fn test_studio16_hidden_children_counted_in_positions_cap_and_category_delete() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, true).await;
    let scoped_cookie = create_signed_session_cookie(
        &fx.state,
        "wc-s16-scoped",
        SCOPED_ADMIN_UID,
        true,
        false,
        false,
    )
    .await;

    // Add 49 hidden channels into CAT_A (VIEW_CHANNEL denied for @everyone & ROLE_SCOPED_ADMIN).
    // Combined with CH_CUSTOM_IN_A (already in CAT_A), CAT_A has 50 children total (49 hidden + 1 visible).
    {
        let mut guard = fx.mock.lock().await;
        for i in 0..49u64 {
            let hidden_id = 1_610_000_000_000_005_000 + i;
            guard.channels.push(make_channel(
                hidden_id,
                &format!("hidden-{i}"),
                ChannelType::Text,
                Some(CAT_A),
                (i + 1) as u16,
                vec![
                    role_ow(GUILD_ID, Permissions::empty(), Permissions::VIEW_CHANNEL),
                    role_ow(
                        ROLE_SCOPED_ADMIN,
                        Permissions::empty(),
                        Permissions::VIEW_CHANNEL,
                    ),
                ],
            ));
        }
    }

    // 1. Moving CH_PUBLIC into CAT_A via PUT /api/channels/positions must fail with 400 (51 > 50).
    let (st_pos, pos_body) = send_req(
        &fx.app,
        Method::PUT,
        "/api/channels/positions",
        &scoped_cookie,
        Some(json!({
            "positions": [{
                "id": CH_PUBLIC.to_string(),
                "position": 1,
                "parent_id": CAT_A.to_string()
            }]
        })),
    )
    .await;
    assert_eq!(
        st_pos,
        StatusCode::BAD_REQUEST,
        "hidden children must enforce 50-channel cap: {pos_body}"
    );

    // 2. Deleting CAT_A must report orphaned_children_count == 50 (49 hidden + 1 visible).
    let cat_del_tok = common::request_test_step_up_token(
        &fx.app,
        None,
        &scoped_cookie,
        "channel_delete",
        &CAT_A.to_string(),
    )
    .await;
    let del_resp = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/channels/{CAT_A}?confirm=true&acknowledge_bot_usage=true"
                ))
                .header(header::COOKIE, &scoped_cookie)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &cat_del_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st_del = del_resp.status();
    let del_bytes = del_resp.into_body().collect().await.unwrap().to_bytes();
    let del_body: Value = serde_json::from_slice(&del_bytes).unwrap_or_else(|_| json!({}));
    assert_eq!(st_del, StatusCode::OK, "delete response: {del_body}");
    assert_eq!(del_body["orphaned_children_count"], json!(50));
}

#[tokio::test]
async fn test_studio19_matrix_and_member_permissions_reflect_live_discord_channels() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL, true).await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-s19-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // Serenity cache still has CH_PUBLIC with NO overwrites (so @everyone cannot SEND_MESSAGES).
    // Update ONLY the mock Discord HTTP live channel to ALLOW SEND_MESSAGES for @everyone.
    {
        let mut guard = fx.mock.lock().await;
        let ch = guard
            .channels
            .iter_mut()
            .find(|c| c.id.get() == CH_PUBLIC)
            .unwrap();
        ch.permission_overwrites = serde_json::from_value(
            serde_json::to_value(vec![role_ow(
                GUILD_ID,
                Permissions::SEND_MESSAGES,
                Permissions::empty(),
            )])
            .unwrap(),
        )
        .unwrap();
    }

    // 1. GET /api/roles/matrix immediately reflects live SEND_MESSAGES overwrite.
    let (st_mat, mat) = send_req(
        &fx.app,
        Method::GET,
        "/api/roles/matrix",
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);
    let ch_mat = mat["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(CH_PUBLIC.to_string()))
        .unwrap();
    assert_eq!(
        ch_mat["access"][GUILD_ID.to_string()]["can_send"],
        json!(true)
    );

    // 2. GET /api/roles/members/{uid}/permissions also immediately reflects live SEND_MESSAGES overwrite.
    let (st_mem, mem) = send_req(
        &fx.app,
        Method::GET,
        &format!("/api/roles/members/{REGULAR_MEMBER_UID}/permissions"),
        &admin_cookie,
        None,
    )
    .await;
    assert_eq!(st_mem, StatusCode::OK);
    let ch_mem = mem["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(CH_PUBLIC.to_string()))
        .unwrap();
    assert_eq!(ch_mem["can_send"], json!(true));
}

#[tokio::test]
async fn test_chaos07_delete_role_and_channel_cleans_dangling_config_refs_and_invalidates_cache() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, true).await;
    let pool = &fx.state.pool;
    let gid = GUILD_ID as i64;
    let rid = ROLE_CLEANUP_TARGET as i64;
    let cid = CH_CLEANUP_TARGET as i64;
    let rid_arr = json!([ROLE_CLEANUP_TARGET.to_string()]).to_string();
    let cid_arr = json!([CH_CLEANUP_TARGET.to_string()]).to_string();

    // Seed dangling references across guild_settings and feature tables for BOTH the role & channel.
    sqlx::query(
        r#"
        INSERT INTO guild_settings (
            guild_id,
            approval_unapproved_role_id,
            tomato_splatted_role_id,
            tomato_splatted_role_enabled,
            flag_moderator_role_ids,
            mod_log_channel_id,
            sam_excluded_channel_ids,
            busy_exempt_channel_ids
        )
        VALUES ($1, $2, $2, TRUE, $3, $4, $5, $5)
        ON CONFLICT (guild_id) DO UPDATE SET
            approval_unapproved_role_id = EXCLUDED.approval_unapproved_role_id,
            tomato_splatted_role_id = EXCLUDED.tomato_splatted_role_id,
            tomato_splatted_role_enabled = TRUE,
            flag_moderator_role_ids = EXCLUDED.flag_moderator_role_ids,
            mod_log_channel_id = EXCLUDED.mod_log_channel_id,
            sam_excluded_channel_ids = EXCLUDED.sam_excluded_channel_ids,
            busy_exempt_channel_ids = EXCLUDED.busy_exempt_channel_ids
        "#,
    )
    .bind(gid)
    .bind(rid)
    .bind(&rid_arr)
    .bind(cid)
    .bind(&cid_arr)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO donation_settings (guild_id, supporter_role_id, alert_channel_id) VALUES ($1, $2, $3)
         ON CONFLICT (guild_id) DO UPDATE SET supporter_role_id = $2, alert_channel_id = $3",
    )
    .bind(gid)
    .bind(rid)
    .bind(cid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO level_role_rewards (guild_id, level, role_id) VALUES ($1, 5, $2) ON CONFLICT DO NOTHING",
    )
    .bind(gid)
    .bind(rid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO xp_role_multipliers (guild_id, role_id, multiplier) VALUES ($1, $2, 1.5) ON CONFLICT DO NOTHING",
    )
    .bind(gid)
    .bind(rid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO xp_settings (guild_id, excluded_role_ids) VALUES ($1, $2)
         ON CONFLICT (guild_id) DO UPDATE SET excluded_role_ids = $2",
    )
    .bind(gid)
    .bind(&rid_arr)
    .execute(pool)
    .await
    .unwrap();

    let (sr_group_id,): (i64,) = sqlx::query_as(
        "INSERT INTO self_role_groups (guild_id, name) VALUES ($1, 'Chaos Group') RETURNING id",
    )
    .bind(gid)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO self_role_options (guild_id, group_id, role_id, label) VALUES ($1, $2, $3, 'Opt')",
    )
    .bind(gid)
    .bind(sr_group_id)
    .bind(rid)
    .execute(pool)
    .await
    .unwrap();

    let (census_cat_id,): (i64,) = sqlx::query_as(
        "INSERT INTO onboarding_census_categories (guild_id, name) VALUES ($1, 'Chaos Census') RETURNING id",
    )
    .bind(gid)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO onboarding_census_options (guild_id, category_id, label, role_id) VALUES ($1, $2, 'Choice', $3)",
    )
    .bind(gid)
    .bind(census_cat_id)
    .bind(rid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO qa_settings (guild_id, default_forum_channel_id, helper_role_id) VALUES ($1, $2, $3)
         ON CONFLICT (guild_id) DO UPDATE SET default_forum_channel_id = $2, helper_role_id = $3",
    )
    .bind(gid)
    .bind(cid)
    .bind(rid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO ask_mod_settings (guild_id, parent_channel_id, ping_role_ids) VALUES ($1, $2, $3)
         ON CONFLICT (guild_id) DO UPDATE SET parent_channel_id = $2, ping_role_ids = $3",
    )
    .bind(gid)
    .bind(cid)
    .bind(&rid_arr)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO goose_settings (guild_id, channel_id) VALUES ($1, $2)
         ON CONFLICT (guild_id) DO UPDATE SET channel_id = $2",
    )
    .bind(gid)
    .bind(cid)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO scheduled_messages (guild_id, channel_id, content, scheduled_at, created_by)
         VALUES ($1, $2, 'Pending post', '2099-01-01T00:00:00Z', $3)",
    )
    .bind(gid)
    .bind(cid)
    .bind(LIVE_ADMIN_UID as i64)
    .execute(pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO automod_rules (guild_id, name, rule_type, pattern, tier, action, track, exempt_channel_ids, exempt_role_ids, created_by)
         VALUES ($1, 'Chaos Rule', 'keyword', 'bad', 'shadow', 'warn', 'content', $2, $3, $4)",
    )
    .bind(gid)
    .bind(&cid_arr)
    .bind(&rid_arr)
    .bind(LIVE_ADMIN_UID as i64)
    .execute(pool)
    .await
    .unwrap();

    // Warm the guild config cache so we verify `invalidate_guild_config(gid)` runs on delete!
    fx.state.invalidate_guild_config(GUILD_ID);
    let warmed = fx.state.guild_config(GUILD_ID).await;
    assert_eq!(warmed.tomato_splatted_role_id, Some(ROLE_CLEANUP_TARGET));
    assert_eq!(warmed.mod_log_channel_id, Some(CH_CLEANUP_TARGET));

    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-c07-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // 1. Delete role with acknowledge_bot_usage=true -> cleans all role refs & invalidates cache.
    let role_del_tok = common::request_test_step_up_token(
        &fx.app,
        None,
        &admin_cookie,
        "role_delete",
        &ROLE_CLEANUP_TARGET.to_string(),
    )
    .await;
    let role_del_resp = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/roles/{ROLE_CLEANUP_TARGET}?confirm=true&acknowledge_bot_usage=true"
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &role_del_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st_role = role_del_resp.status();
    assert_eq!(st_role, StatusCode::OK);

    let after_role = fx.state.guild_config(GUILD_ID).await;
    assert_eq!(after_role.approval_unapproved_role_id, None);
    assert_eq!(after_role.tomato_splatted_role_id, None);
    assert!(!after_role.tomato_splatted_role_enabled);
    assert!(
        !after_role
            .flag_moderator_role_ids
            .contains(&ROLE_CLEANUP_TARGET)
    );

    let reward_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM level_role_rewards WHERE guild_id = $1 AND role_id = $2",
    )
    .bind(gid)
    .bind(rid)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(reward_cnt, 0);

    let sr_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM self_role_options WHERE guild_id = $1 AND role_id = $2",
    )
    .bind(gid)
    .bind(rid)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(sr_cnt, 0);

    let census_role: Option<i64> = sqlx::query_scalar(
        "SELECT role_id FROM onboarding_census_options WHERE guild_id = $1 AND category_id = $2",
    )
    .bind(gid)
    .bind(census_cat_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(census_role, None);

    let supporter_role: Option<i64> =
        sqlx::query_scalar("SELECT supporter_role_id FROM donation_settings WHERE guild_id = $1")
            .bind(gid)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(supporter_role, None);

    // 2. Delete channel with acknowledge_bot_usage=true -> cleans all channel refs & invalidates cache.
    let ch_del_tok = common::request_test_step_up_token(
        &fx.app,
        None,
        &admin_cookie,
        "channel_delete",
        &CH_CLEANUP_TARGET.to_string(),
    )
    .await;
    let ch_del_resp = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/channels/{CH_CLEANUP_TARGET}?confirm=true&acknowledge_bot_usage=true"
                ))
                .header(header::COOKIE, &admin_cookie)
                .header("x-requested-with", "fetch")
                .header(
                    wlm_discord_bot::api::routes::STEP_UP_TOKEN_HEADER,
                    &ch_del_tok,
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let st_ch = ch_del_resp.status();
    assert_eq!(st_ch, StatusCode::OK);

    let after_ch = fx.state.guild_config(GUILD_ID).await;
    assert_eq!(after_ch.mod_log_channel_id, None);
    assert!(
        !after_ch
            .sam_excluded_channel_ids
            .contains(&CH_CLEANUP_TARGET)
    );
    assert!(
        !after_ch
            .busy_exempt_channel_ids
            .contains(&CH_CLEANUP_TARGET)
    );

    let pending_sched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scheduled_messages WHERE guild_id = $1 AND channel_id = $2 AND posted_at IS NULL AND failed_at IS NULL",
    )
    .bind(gid)
    .bind(cid)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        pending_sched, 0,
        "pending scheduled messages for deleted channel must be failed"
    );

    let goose_ch: Option<i64> =
        sqlx::query_scalar("SELECT channel_id FROM goose_settings WHERE guild_id = $1")
            .bind(gid)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(goose_ch, None);

    let (exempt_chs, exempt_roles): (String, String) = sqlx::query_as(
        "SELECT exempt_channel_ids, exempt_role_ids FROM automod_rules WHERE guild_id = $1",
    )
    .bind(gid)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!exempt_chs.contains(&CH_CLEANUP_TARGET.to_string()));
    assert!(!exempt_roles.contains(&ROLE_CLEANUP_TARGET.to_string()));
}

#[tokio::test]
async fn test_hyg03_partial_member_role_failure_records_admin_audit() {
    let fx = build_fixture(Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES, true).await;
    let admin_cookie =
        create_signed_session_cookie(&fx.state, "wc-hyg03-adm", LIVE_ADMIN_UID, true, true, false)
            .await;

    // First role (ROLE_CLEANUP_TARGET) succeeds; second role (ROLE_SECOND_ADD) fails with 500.
    fx.mock
        .lock()
        .await
        .add_role_error_status
        .insert(ROLE_SECOND_ADD, StatusCode::INTERNAL_SERVER_ERROR);

    let (st, _) = send_req(
        &fx.app,
        Method::POST,
        &format!("/api/members/{REGULAR_MEMBER_UID}/roles"),
        &admin_cookie,
        Some(json!({
            "add_role_ids": [
                ROLE_CLEANUP_TARGET.to_string(),
                ROLE_SECOND_ADD.to_string()
            ],
            "remove_role_ids": [],
            "reason": "Partial failure audit test"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);

    let (action, details): (String, Value) = sqlx::query_as(
        "SELECT action, details FROM admin_audit_logs WHERE guild_id = $1 AND action = 'roles.member_roles_partially_updated' ORDER BY id DESC LIMIT 1",
    )
    .bind(GUILD_ID as i64)
    .fetch_one(&fx.state.pool)
    .await
    .expect("admin_audit_logs must record partial member role mutation");

    assert_eq!(action, "roles.member_roles_partially_updated");
    assert_eq!(details["partial"], json!(true));
    assert_eq!(
        details["added_role_ids"],
        json!([ROLE_CLEANUP_TARGET.to_string()])
    );
    assert_eq!(
        details["failed_role_id"],
        json!(ROLE_SECOND_ADD.to_string())
    );
    assert_eq!(details["failed_op"], json!("add"));
}
